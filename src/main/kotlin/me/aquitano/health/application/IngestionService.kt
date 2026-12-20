package me.aquitano.health.application

import io.github.oshai.kotlinlogging.KotlinLogging
import kotlinx.serialization.json.JsonObject
import me.aquitano.health.api.dto.IngestionBatchRequest
import me.aquitano.health.api.dto.IngestionSummaryResponse
import me.aquitano.health.api.dto.MetricSkippedCountsResponse
import me.aquitano.health.api.dto.RejectedRecordResponse
import me.aquitano.health.api.toErrorDetail
import me.aquitano.health.application.metric.common.MetricWrite
import me.aquitano.health.application.metric.common.MetricWriteService
import me.aquitano.health.domain.*
import me.aquitano.health.infrastructure.database.suspendDbTransaction
import me.aquitano.health.infrastructure.database.withSavepoint
import me.aquitano.health.infrastructure.logging.*
import me.aquitano.health.infrastructure.repositories.IngestionRepository
import me.aquitano.health.infrastructure.repositories.PendingDerivedRebuildRecord
import me.aquitano.health.infrastructure.repositories.PendingDerivedRebuildRepository
import me.aquitano.health.infrastructure.repositories.SupportRepository
import me.aquitano.health.shared.AppJson
import me.aquitano.health.shared.stringOrNull
import org.jetbrains.exposed.v1.jdbc.Database
import java.time.Instant
import java.time.LocalDate
import java.util.concurrent.CancellationException

private val logger = KotlinLogging.logger {}

// Request IDs protect retries. The same content in a later backup can be a correction.
private fun ValidatedIngestionBatch.healthConnectSnapshot(): IngestionSnapshot? {
    if (provider != "health_connect" || (sourcePayload as? JsonObject)?.stringOrNull("format") != "health_connect_export.db") return null
    val hash = idempotencyRequestHash(*records.map { it.normalizedJson }.toTypedArray())
    return IngestionSnapshot("health-connect:$hash", hash)
}

class IngestionService(
    private val database: Database,
    private val mappingService: IngestionMappingService,
    private val supportRepository: SupportRepository,
    private val ingestionRepository: IngestionRepository,
    private val metricWriteService: MetricWriteService,
    private val derivedRebuildExecutor: DerivedRebuildExecutor,
    private val pendingDerivedRebuildRepository: PendingDerivedRebuildRepository,
) {
    suspend fun sourceInstanceId(
        provider: String,
        providerInstanceId: String,
        now: Instant,
    ): Int =
        suspendDbTransaction(db = database) {
            supportRepository.resolveOrCreateSourceInstanceInTransaction(provider, providerInstanceId, now).id
        }

    suspend fun findExistingBatch(
        sourceInstanceId: Int,
        batchExternalId: String,
    ) = suspendDbTransaction(db = database) {
        ingestionRepository.findBatchByExternalId(sourceInstanceId, batchExternalId)
    }

    suspend fun invalidateManualWindow(
        sourceInstanceId: Int,
        windowKey: String,
    ) = suspendDbTransaction(db = database) {
        ingestionRepository.invalidateManualWindow(sourceInstanceId, windowKey)
    }

    suspend fun reusableSyncBatchId(
        sourceInstanceId: Int,
        windowKey: String,
        contentHash: String,
    ): Int? =
        suspendDbTransaction(db = database) {
            ingestionRepository.reusableSyncBatchId(sourceInstanceId, windowKey, contentHash)
        }

    /**
     * [allowEmptyRecords] lets provider sync persist empty windows while direct ingestion stays strict.
     * [skipInvalidRecords] stores the valid records and reports the rest; see [IngestionMappingService.validateAndMap].
     */
    suspend fun ingestBatch(
        request: IngestionBatchRequest,
        now: Instant,
        snapshot: IngestionSnapshot? = null,
        allowEmptyRecords: Boolean = false,
        skipInvalidRecords: Boolean = false,
    ): IngestionSummaryResponse {
        val validated = mappingService.validateAndMap(request, allowEmptyRecords, skipInvalidRecords)
        val importSnapshot = validated.healthConnectSnapshot()
        val recordsReceived = validated.records.size + validated.rejectedRecords.size
        val rejectedRecords =
            validated.rejectedRecords.map { rejected ->
                RejectedRecordResponse(rejected.index, rejected.providerRecordId, rejected.issues.map(ValidationIssue::toErrorDetail))
            }
        logger.infoWithContext(
            "ingestion_batch_received",
            "provider" to validated.provider,
            "providerInstanceId" to validated.providerInstanceId,
            "recordCount" to validated.records.size,
            "hasExternalId" to (validated.batchExternalId != null),
        )
        if (rejectedRecords.isNotEmpty()) {
            logger.warnWithContext(
                "ingestion_records_rejected",
                "providerInstanceId" to validated.providerInstanceId,
                "fields" to validated.rejectedRecords.flatMap { rejected -> rejected.issues.map { it.field } },
                "providerRecordIds" to validated.rejectedRecords.map { it.providerRecordId },
            )
        }
        val transactionResult =
            suspendDbTransaction(db = database) {
                val sourceInstance =
                    supportRepository.resolveOrCreateSourceInstanceInTransaction(
                        provider = validated.provider,
                        providerInstanceId = validated.providerInstanceId,
                        now = now,
                    )

                val existingBatch =
                    validated.batchExternalId?.let { externalId ->
                        if (importSnapshot != null) ingestionRepository.lockImportRequest(sourceInstance.id, externalId)
                        ingestionRepository.findBatchByExternalId(sourceInstance.id, externalId)
                    }
                val duplicateId =
                    when {
                        existingBatch?.status == BatchStatus.Processed -> existingBatch.id
                        existingBatch != null || importSnapshot == null -> null
                        else -> ingestionRepository.reusableImportBatchId(sourceInstance.id, validated.batchExternalId, importSnapshot)
                    }
                if (duplicateId != null) {
                    logger.infoWithContext(
                        "ingestion_batch_duplicate",
                        "batchId" to duplicateId,
                        "recordCount" to validated.records.size,
                    )
                    return@suspendDbTransaction IngestionTransactionResult.Success(
                        IngestionSummaryResponse(
                            batchId = duplicateId,
                            status = BatchStatus.Processed,
                            duplicateBatch = true,
                            recordsReceived = recordsReceived,
                            ingestionRecordsStored = 0,
                            metricsCreated = emptyMap(),
                            metricsSkipped =
                                MetricSkippedCountsResponse(
                                    duplicates = 0,
                                ),
                            affectedStepSummaryDates = emptyList(),
                            rejectedRecords = rejectedRecords,
                        ),
                        DerivedRebuildRequest(sourceInstanceId = sourceInstance.id),
                        MetricCreatedCounts(),
                    )
                }
                if (existingBatch?.status == BatchStatus.Failed) {
                    val existingBatchExternalId =
                        existingBatch.batchExternalId
                            ?: throw ConflictException(
                                "ingestion_batch_invalid_state",
                                "Failed batch '${existingBatch.id}' does not have an external ID",
                            )
                    ingestionRepository.releaseFailedBatchExternalId(
                        batchId = existingBatch.id,
                        batchExternalId = existingBatchExternalId,
                        releasedAt = now,
                    )
                    logger.infoWithContext(
                        "ingestion_batch_failed_external_id_released",
                        "batchId" to existingBatch.id,
                        "batchExternalId" to existingBatchExternalId,
                    )
                } else if (existingBatch != null) {
                    throw ConflictException(
                        "ingestion_batch_in_progress",
                        "Batch '${validated.batchExternalId}' already exists with status '${existingBatch.status.stored}'",
                        retryable = true,
                    )
                }

                val batchId =
                    ingestionRepository.insertBatch(
                        sourceInstanceId = sourceInstance.id,
                        batchExternalId = validated.batchExternalId,
                        sourcePayloadJson = AppJson.encodeToString(validated.sourcePayload),
                        ingestedAt = validated.ingestedAt,
                        receivedAt = now,
                        snapshot = snapshot ?: importSnapshot,
                    )
                val ingestionRecords =
                    ingestionRepository.insertRecords(
                        batchId,
                        validated.records,
                        now,
                        snapshot,
                    )

                var created = MetricCreatedCounts()
                var duplicateSkipped = 0
                var affectedStepDates = emptySet<LocalDate>()

                try {
                    // The metric writes run in a savepoint: a SQL-level failure would otherwise
                    // abort the whole transaction, so markFailed below would throw too and the
                    // batch row would vanish. Rolling back to the savepoint also drops the metric
                    // rows written before the failure, so a retry cannot double-record them.
                    val writeResult =
                        withSavepoint("ingestion_metric_writes") {
                            metricWriteService.writeAll(
                                provider = validated.provider,
                                sourceInstanceId = sourceInstance.id,
                                writes = ingestionRecords.map { MetricWrite(it.id, it.record) },
                                now = now,
                            )
                        }
                    created = writeResult.created
                    duplicateSkipped = writeResult.duplicateSkipped
                    affectedStepDates = writeResult.affectedStepDates
                    ingestionRepository.markProcessed(batchId, now)
                } catch (exception: Exception) {
                    if (exception is CancellationException) throw exception
                    ingestionRepository.markFailed(
                        batchId,
                        now,
                        exception.message ?: "Unknown ingestion error",
                    )
                    logger.errorWithContext(
                        "ingestion_batch_failed",
                        "batchId" to batchId,
                        throwable = exception,
                    )
                    return@suspendDbTransaction IngestionTransactionResult.Failure(
                        exception,
                    )
                }

                val response =
                    IngestionSummaryResponse(
                        batchId = batchId,
                        status = BatchStatus.Processed,
                        duplicateBatch = false,
                        recordsReceived = recordsReceived,
                        ingestionRecordsStored = ingestionRecords.size,
                        metricsCreated = created.counts,
                        metricsSkipped =
                            MetricSkippedCountsResponse(
                                duplicates = duplicateSkipped,
                            ),
                        affectedStepSummaryDates =
                            affectedStepDates.map { it.toString() },
                        rejectedRecords = rejectedRecords,
                    )
                val rebuildRequest =
                    DerivedRebuildRequest(
                        sourceInstanceId = sourceInstance.id,
                        affectedStepDates = affectedStepDates,
                    )
                IngestionTransactionResult.Success(
                    response,
                    rebuildRequest,
                    created,
                    pendingDerivedRebuildRepository.enqueueInTransaction(rebuildRequest, now = now),
                )
            }

        return when (transactionResult) {
            is IngestionTransactionResult.Success -> {
                val response = transactionResult.response
                if (!response.duplicateBatch) {
                    try {
                        derivedRebuildExecutor.rebuild(listOf(transactionResult.derivedRebuildRequest), now)
                        pendingDerivedRebuildRepository.deleteCompleted(transactionResult.pendingRebuilds)
                    } catch (exception: Exception) {
                        if (exception is CancellationException) throw exception
                        val rebuildError = exception.message ?: "Unknown derived rebuild error"
                        suspendDbTransaction(db = database) {
                            ingestionRepository.markDerivedRebuildFailed(
                                response.batchId,
                                now,
                                rebuildError,
                            )
                        }
                        logger.errorWithContext(
                            "ingestion_derived_rebuild_failed",
                            "batchId" to response.batchId,
                            throwable = exception,
                        )
                    }
                    logger.infoWithContext(
                        "ingestion_batch_processed",
                        "batchId" to response.batchId,
                        "recordsStored" to response.ingestionRecordsStored,
                        "metricsCreated" to transactionResult.createdCounts.counts,
                        "duplicateSkips" to response.metricsSkipped.duplicates,
                    )
                }
                response
            }

            is IngestionTransactionResult.Failure -> {
                throw transactionResult.throwable
            }
        }
    }
}

private sealed interface IngestionTransactionResult {
    data class Success(
        val response: IngestionSummaryResponse,
        val derivedRebuildRequest: DerivedRebuildRequest,
        val createdCounts: MetricCreatedCounts,
        val pendingRebuilds: List<PendingDerivedRebuildRecord> = emptyList(),
    ) : IngestionTransactionResult

    data class Failure(
        val throwable: Throwable,
    ) : IngestionTransactionResult
}
