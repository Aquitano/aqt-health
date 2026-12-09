package me.aquitano.health.application.metric.steps.repository

import me.aquitano.health.domain.StepIntervalRecord
import me.aquitano.health.infrastructure.database.tables.StepSamplesTable
import me.aquitano.health.infrastructure.database.toDbTimestamp
import me.aquitano.health.shared.normalizeProviderCode
import org.jetbrains.exposed.v1.core.Op
import org.jetbrains.exposed.v1.core.QueryBuilder
import org.jetbrains.exposed.v1.core.and
import org.jetbrains.exposed.v1.core.eq
import org.jetbrains.exposed.v1.core.inList
import org.jetbrains.exposed.v1.jdbc.batchInsert
import org.jetbrains.exposed.v1.jdbc.insertIgnoreAndGetId
import org.jetbrains.exposed.v1.jdbc.select
import java.time.Instant
import java.time.OffsetDateTime

private const val GOOGLE_HEALTH_PROVIDER_CODE = "google_health"
private const val INSERT_CHUNK_SIZE = 1_000

data class StepSampleWrite(
    val ingestionRecordId: Int,
    val record: StepIntervalRecord,
)

class StepWriteRepository {
    /**
     * Returns the ingestion record ids whose sample was inserted; the rest were duplicates.
     * Google Health samples go one at a time because each one is checked for overlap against the
     * samples inserted before it. Other providers are deduplicated on provider record id up front,
     * which is authoritative under the per-source advisory lock the writer holds, and then
     * inserted in multi-row statements.
     */
    fun insertStepSamples(
        provider: String,
        sourceInstanceId: Int,
        writes: List<StepSampleWrite>,
        now: Instant,
        acceptedGoogleStepIds: Set<Int>,
    ): Set<Int> {
        if (normalizeProviderCode(provider) == GOOGLE_HEALTH_PROVIDER_CODE) {
            return writes
                .filter { (ingestionRecordId, record) ->
                    insertGoogleStepSample(
                        sourceInstanceId,
                        ingestionRecordId,
                        record,
                        now,
                        preserveAcceptance = ingestionRecordId in acceptedGoogleStepIds,
                    )
                }.mapTo(hashSetOf()) { it.ingestionRecordId }
        }
        val seenProviderRecordIds = existingProviderRecordIds(sourceInstanceId, writes)
        val toInsert = writes.filter { write -> write.record.providerRecordId?.let(seenProviderRecordIds::add) ?: true }
        toInsert.chunked(INSERT_CHUNK_SIZE).forEach { chunk ->
            StepSamplesTable.batchInsert(chunk, useMultiRowValues = true, ignore = true, shouldReturnGeneratedValues = false) { (ingestionRecordId, record) ->
                this[StepSamplesTable.sourceInstanceId] = sourceInstanceId
                this[StepSamplesTable.ingestionRecordId] = ingestionRecordId
                this[StepSamplesTable.providerRecordId] = record.providerRecordId
                this[StepSamplesTable.startAt] = record.startAt.toDbTimestamp()
                this[StepSamplesTable.endAt] = record.endAt.toDbTimestamp()
                this[StepSamplesTable.steps] = record.steps
                this[StepSamplesTable.createdAt] = now.toDbTimestamp()
            }
        }
        return toInsert.mapTo(hashSetOf()) { it.ingestionRecordId }
    }

    private fun existingProviderRecordIds(
        sourceInstanceId: Int,
        writes: List<StepSampleWrite>,
    ): MutableSet<String> =
        writes
            .mapNotNull { it.record.providerRecordId }
            .distinct()
            .chunked(INSERT_CHUNK_SIZE)
            .flatMapTo(hashSetOf()) { chunk ->
                StepSamplesTable
                    .select(StepSamplesTable.providerRecordId)
                    .where { (StepSamplesTable.sourceInstanceId eq sourceInstanceId) and (StepSamplesTable.providerRecordId inList chunk) }
                    .mapNotNull { it[StepSamplesTable.providerRecordId] }
            }

    private fun insertGoogleStepSample(
        sourceInstanceId: Int,
        ingestionRecordId: Int,
        record: StepIntervalRecord,
        now: Instant,
        preserveAcceptance: Boolean,
    ): Boolean {
        if (!preserveAcceptance && stepSampleOverlaps(sourceInstanceId, record)) return false

        return StepSamplesTable.insertIgnoreAndGetId {
            it[this.sourceInstanceId] = sourceInstanceId
            it[this.ingestionRecordId] = ingestionRecordId
            it[providerRecordId] = record.providerRecordId
            it[startAt] = record.startAt.toDbTimestamp()
            it[endAt] = record.endAt.toDbTimestamp()
            it[steps] = record.steps
            it[createdAt] = now.toDbTimestamp()
        } != null
    }

    /** True when the instance already holds a step sample whose `[start, end)` meets the record's. */
    private fun stepSampleOverlaps(
        sourceInstanceId: Int,
        record: StepIntervalRecord,
    ): Boolean =
        StepSamplesTable
            .select(StepSamplesTable.id)
            .where {
                (StepSamplesTable.sourceInstanceId eq sourceInstanceId) and
                    StepTimeRangeOverlaps(
                        record.startAt.toDbTimestamp(),
                        record.endAt.toDbTimestamp(),
                    )
            }.limit(1)
            .any()
}

/**
 * `step_samples.time_range && tstzrange(start, end, '[)')`. `time_range` is a stored generated
 * column that Exposed does not model, so the predicate renders by hand; using the range operator is
 * what lets the query take `step_samples_source_instance_time_range_gist_idx`. The equivalent
 * `start_at < end AND end_at > start` can bound only one side through a btree and scans the rest.
 */
internal class StepTimeRangeOverlaps(
    private val startAt: OffsetDateTime,
    private val endAt: OffsetDateTime,
) : Op<Boolean>() {
    override fun toQueryBuilder(queryBuilder: QueryBuilder) =
        queryBuilder {
            append("${StepSamplesTable.tableName}.time_range && tstzrange(")
            registerArgument(StepSamplesTable.startAt, startAt)
            append(", ")
            registerArgument(StepSamplesTable.endAt, endAt)
            append(", '[)')")
        }
}
