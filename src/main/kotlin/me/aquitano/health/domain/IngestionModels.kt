package me.aquitano.health.domain

import kotlinx.serialization.json.JsonElement
import java.time.Instant

data class IngestionSnapshot(
    val windowKey: String,
    val contentHash: String,
    val groupsByRecordId: Map<String, SnapshotGroup> = emptyMap(),
    val changesByRecordId: Map<String, Instant> = emptyMap(),
)

/** Only complete groups can retire IDs missing from a subsequent fetch. */
data class SnapshotGroup(
    val key: String,
    val complete: Boolean,
)

data class ValidatedIngestionBatch(
    val provider: String,
    val providerInstanceId: String,
    val batchExternalId: String?,
    val ingestedAt: Instant,
    val sourcePayload: JsonElement,
    val records: List<NewIngestionRecord>,
    val rejectedRecords: List<RejectedRecord> = emptyList(),
)

/** A record left out of a batch ingested with skipInvalidRecords, at its index in the request. */
data class RejectedRecord(
    val index: Int,
    val providerRecordId: String?,
    val issues: List<ValidationIssue>,
)

/** A validated record and the normalized JSON stored for it in ingestion_records. */
data class NewIngestionRecord(
    val record: HealthRecord,
    val normalizedJson: String,
)

/**
 * Created-row counts keyed by [StructuralMetricKinds] constants for structural tables and
 * by metric_type for scalar samples; the map is the wire shape of metricsCreated.
 */
data class MetricCreatedCounts(
    val counts: Map<String, Int> = emptyMap(),
) {
    operator fun get(kind: String): Int = counts[kind] ?: 0

    operator fun plus(other: MetricCreatedCounts): MetricCreatedCounts {
        if (other.counts.isEmpty()) return this
        if (counts.isEmpty()) return other
        val merged = counts.toMutableMap()
        other.counts.forEach { (kind, count) -> merged.merge(kind, count, Int::plus) }
        return MetricCreatedCounts(merged)
    }

    companion object {
        fun of(vararg entries: Pair<String, Int>): MetricCreatedCounts = MetricCreatedCounts(entries.toMap())
    }
}
