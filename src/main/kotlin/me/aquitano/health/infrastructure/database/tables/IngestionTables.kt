package me.aquitano.health.infrastructure.database.tables

import me.aquitano.health.domain.BatchStatus
import me.aquitano.health.infrastructure.database.jsonb
import org.jetbrains.exposed.v1.core.Table
import org.jetbrains.exposed.v1.core.dao.id.IntIdTable
import org.jetbrains.exposed.v1.javatime.date
import org.jetbrains.exposed.v1.javatime.timestampWithTimeZone

object IngestionBatchesTable : IntIdTable("ingestion_batches") {
    val sourceInstanceId =
        integer("source_instance_id").references(SourceInstancesTable.id)
    val batchExternalId = text("batch_external_id").nullable()
    val syncWindowKey = text("sync_window_key").nullable()
    val syncContentHash = text("sync_content_hash").nullable()
    val sourcePayloadJson = jsonb("source_payload_json")
    val status = customEnumeration("status", "TEXT", { BatchStatus.fromStored(it as String) }, BatchStatus::stored)
    val ingestedAt = timestampWithTimeZone("ingested_at")
    val receivedAt = timestampWithTimeZone("received_at")
    val processedAt = timestampWithTimeZone("processed_at").nullable()
    val errorMessage = text("error_message").nullable()
    val createdAt = timestampWithTimeZone("created_at")
    val updatedAt = timestampWithTimeZone("updated_at")
}

object IngestionBatchAliasesTable : Table("ingestion_batch_aliases") {
    val sourceInstanceId = integer("source_instance_id").references(SourceInstancesTable.id)
    val batchExternalId = text("batch_external_id")
    val batchId = integer("batch_id").references(IngestionBatchesTable.id)
    override val primaryKey = PrimaryKey(sourceInstanceId, batchExternalId)
}

object IngestionRecordsTable : IntIdTable("ingestion_records") {
    val batchId = integer("batch_id").references(IngestionBatchesTable.id)
    val recordType = text("record_type")
    val providerRecordId = text("provider_record_id").nullable()
    val normalizedRecordJson = jsonb("normalized_record_json")
    val snapshotGroup = text("snapshot_group").nullable()
    val snapshotGroupComplete = bool("snapshot_group_complete").nullable()
    val providerChangedAt = timestampWithTimeZone("provider_changed_at").nullable()
    val googleStepAllocationPriority = integer("google_step_allocation_priority_record_id").nullable()
    val recordStartAt = timestampWithTimeZone("record_start_at").nullable()
    val recordEndAt = timestampWithTimeZone("record_end_at").nullable()
    val createdAt = timestampWithTimeZone("created_at")
}

object PendingDerivedRebuildsTable : IntIdTable("pending_derived_rebuilds") {
    val revision = text("revision")
    val sourceInstanceId =
        integer("source_instance_id").references(SourceInstancesTable.id)
    val affectedDate = date("affected_date")
    val attempts = integer("attempts")
    val nextAttemptAt = timestampWithTimeZone("next_attempt_at")
    val lastErrorMessage = text("last_error_message").nullable()
    val createdAt = timestampWithTimeZone("created_at")
    val updatedAt = timestampWithTimeZone("updated_at")

    init {
        uniqueIndex(sourceInstanceId, affectedDate)
    }
}
