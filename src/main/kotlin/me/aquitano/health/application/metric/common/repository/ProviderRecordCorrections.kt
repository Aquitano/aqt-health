package me.aquitano.health.application.metric.common.repository

import me.aquitano.health.application.metric.common.MetricWrite
import me.aquitano.health.application.metric.details.deleteSeriesSamples
import me.aquitano.health.application.metric.scalar.CanonicalScalarFlags
import me.aquitano.health.application.metric.scalar.ScalarSampleTouch
import me.aquitano.health.application.metric.scalar.ScalarSampleWrite
import me.aquitano.health.domain.DetailedRecord
import me.aquitano.health.domain.RecordTypes
import me.aquitano.health.domain.StepIntervalRecord
import me.aquitano.health.infrastructure.database.tables.RecordDetails
import me.aquitano.health.infrastructure.repositories.sameRecordIdentity
import me.aquitano.health.infrastructure.repositories.scalarContext
import me.aquitano.health.shared.normalizeProviderCode
import org.jetbrains.exposed.v1.core.inList
import org.jetbrains.exposed.v1.core.statements.StatementType
import org.jetbrains.exposed.v1.jdbc.transactions.TransactionManager
import java.time.Instant

/** A previous projection's dates must be invalidated when a correction moves the record. */
data class ReplacedRecordSpan(
    val recordType: String,
    val startAt: Instant,
    val endAt: Instant?,
)

data class PreparedMetricWrites(
    val writes: List<MetricWrite>,
    val replacedSpans: List<ReplacedRecordSpan>,
    val acceptedGoogleStepIds: Set<Int> = emptySet(),
    val googleStepRecordIds: Set<Int> = emptySet(),
    val googleStepDecisions: Map<Int, Boolean> = emptyMap(),
    val googleStepPriorities: Map<Int, Int> = emptyMap(),
    val replacedScalars: List<ScalarSampleTouch> = emptyList(),
    val retainedSamples: List<ScalarSampleWrite> = emptyList(),
)

/**
 * Coordinates corrections for all projection writers inside their transaction. The append-only
 * log determines the newest version even when replay has deleted the projection being rebuilt.
 */
class ProviderRecordCorrections {
    fun prepare(
        provider: String,
        sourceInstanceId: Int,
        writes: List<MetricWrite>,
    ): PreparedMetricWrites {
        if (writes.isEmpty()) return PreparedMetricWrites(emptyList(), emptyList())
        val transaction = TransactionManager.current()
        // Acceptance metadata may be written even in a replay without a wipe. Acquire the raw-log
        // write lock and the canonical scalar lock before the source lock, matching ingestion and
        // wipe-replay lock order.
        CanonicalScalarFlags.lock()
        transaction.exec("SELECT pg_advisory_xact_lock(384730, $sourceInstanceId)")
        val identified = writes.filter { it.record.providerRecordId != null }
        if (identified.isEmpty()) return PreparedMetricWrites(writes, emptyList())

        val providerCode = normalizeProviderCode(provider)

        // A workout can move between days. A response without a Google edit time must not undo a dated edit.
        fun version(alias: String) =
            when (providerCode) {
                "hevy" -> "(COALESCE($alias.provider_changed_at, $alias.created_at), $alias.id)"
                "google_health" -> "(COALESCE($alias.provider_changed_at, '-infinity'::timestamptz), $alias.id)"
                else -> "$alias.id"
            }

        val googleStepIds =
            if (providerCode == "google_health") {
                identified
                    .filter { it.record is StepIntervalRecord }
                    .mapTo(hashSetOf()) { it.ingestionRecordId }
            } else {
                emptySet()
            }
        val eligibleIds = hashSetOf<Int>()
        val groupedIds = mutableListOf<Int>()
        val acceptedGoogleStepIds = hashSetOf<Int>()
        val googleStepDecisions = mutableMapOf<Int, Boolean>()
        val googleStepPriorities = mutableMapOf<Int, Int>()
        identified.chunked(CHUNK_SIZE).forEach { chunk ->
            val ids = chunk.joinToString(",") { it.ingestionRecordId.toString() }
            val priorStep =
                if (googleStepIds.isNotEmpty()) {
                    """LEFT JOIN LATERAL (
                    SELECT older.google_step_projection_accepted AS accepted,
                           older.google_step_allocation_priority_record_id AS priority,
                           older.normalized_record_json = incoming.normalized_record_json AS unchanged
                    FROM ingestion_records older
                    JOIN ingestion_batches batch ON batch.id = older.batch_id
                    WHERE older.provider_record_id = incoming.provider_record_id
                      AND older.record_type = 'step_interval'
                      AND older.id < incoming.id
                      AND batch.source_instance_id = $sourceInstanceId
                      AND batch.status = 'processed'
                    ORDER BY older.id DESC LIMIT 1
                ) previous_step ON TRUE"""
                } else {
                    "LEFT JOIN (SELECT NULL::boolean AS accepted, NULL::integer AS priority, FALSE AS unchanged) previous_step ON TRUE"
                }
            transaction.exec(
                """
                SELECT incoming.id, incoming.snapshot_group IS NOT NULL AS grouped, incoming.google_step_projection_accepted AS step_accepted,
                       previous_step.accepted AS previous_step_accepted,
                       COALESCE(incoming.google_step_allocation_priority_record_id,
                           CASE WHEN previous_step.accepted AND previous_step.unchanged THEN previous_step.priority END,
                           incoming.id) AS step_priority,
                       EXISTS (
                           SELECT 1 FROM ingestion_records newer
                           JOIN ingestion_batches batch ON batch.id = newer.batch_id
                           WHERE newer.provider_record_id = incoming.provider_record_id
                             AND newer.record_type = incoming.record_type
                             AND ${version("newer")} > ${version("incoming")}
                             AND batch.source_instance_id = $sourceInstanceId
                             AND batch.status = 'processed'
                             AND ${sameRecordIdentity("newer", "incoming")}
                       ) AS superseded
                FROM ingestion_records incoming
                $priorStep
                WHERE incoming.id IN ($ids)
                """.trimIndent(),
            ) { rows ->
                while (rows.next()) {
                    val id = rows.getInt("id")
                    // A later partial refresh can supersede each value without replacing the complete group.
                    if (rows.getBoolean("grouped")) groupedIds += id
                    if (rows.getBoolean("superseded")) continue
                    if (id in googleStepIds) {
                        val decision = rows.getObject("step_accepted") as Boolean?
                        if (decision == false) continue
                        googleStepPriorities[id] = rows.getInt("step_priority")
                        if (decision == true || rows.getBoolean("previous_step_accepted")) {
                            acceptedGoogleStepIds += id
                        }
                    }
                    eligibleIds += id
                }
            }
        }

        val replacedSpans = mutableListOf<ReplacedRecordSpan>()
        val replacedScalars = mutableListOf<ScalarSampleTouch>()
        val obsolete = obsoleteReadingIds(sourceInstanceId, groupedIds)
        eligibleIds.removeAll(obsolete)
        obsolete.chunked(CHUNK_SIZE).forEach { chunk ->
            val filter = "ingestion_record_id IN (${chunk.joinToString(",")})"
            transaction.exec("DELETE FROM record_details WHERE $filter")
            replacedScalars += deleteScalarSamples(filter)
        }
        val retainedSamples = mutableListOf<ScalarSampleWrite>()
        val series =
            buildMap {
                for ((id, record) in identified) {
                    if (record is DetailedRecord && record.samples.isNotEmpty()) put(id, record.samples)
                }
            }
        identified
            .filter { it.ingestionRecordId in eligibleIds }
            .groupBy { it.record.recordType }
            .forEach { (recordType, records) ->
                val projection = projectionFor(recordType)
                records.chunked(CHUNK_SIZE).forEach { chunk ->
                    val ids = chunk.joinToString(",") { it.ingestionRecordId.toString() }
                    val deleteIds = mutableListOf<Long>()
                    val metricIdentity =
                        when (recordType) {
                            RecordTypes.SCALAR -> {
                                """AND projection.metric_type = incoming.normalized_record_json->>'metricType'
                           AND COALESCE(projection.context, '') = ${scalarContext("incoming")}
                           AND COALESCE(projection.segment, '') = COALESCE(incoming.normalized_record_json->>'segment', '')"""
                            }

                            RecordTypes.DAILY_METRIC -> {
                                "AND projection.metric_type = incoming.normalized_record_json->>'metricType'"
                            }

                            RecordTypes.WORKOUT -> {
                                "AND projection.record_type = 'workout'"
                            }

                            RecordTypes.DATA_POINT -> {
                                "AND projection.record_type = 'data_point' AND projection.data_type = incoming.normalized_record_json->>'dataType'"
                            }

                            else -> {
                                ""
                            }
                        }
                    val unchanged =
                        if (recordType == RecordTypes.SCALAR) {
                            "previous.normalized_record_json - 'unit' - 'context' - 'segment' = " +
                                "incoming.normalized_record_json - 'unit' - 'context' - 'segment'"
                        } else {
                            "previous.normalized_record_json = incoming.normalized_record_json"
                        }
                    transaction.exec(
                        """
                        SELECT projection.id, incoming.id AS incoming_id,
                               projection.ingestion_record_id,
                               ${version("previous")} >= ${version("incoming")} AS current_or_newer,
                               projection.${projection.startColumn} AS previous_start,
                               ${projection.endColumn?.let { "projection.$it" } ?: "NULL::timestamptz"} AS previous_end,
                               ($unchanged) AND previous.snapshot_group IS NOT DISTINCT FROM incoming.snapshot_group AS unchanged
                        FROM ${projection.table} projection
                        JOIN ingestion_records incoming
                          ON incoming.provider_record_id = projection.provider_record_id
                         AND incoming.id IN ($ids)
                         $metricIdentity
                        LEFT JOIN ingestion_records previous ON previous.id = projection.ingestion_record_id
                        WHERE projection.source_instance_id = $sourceInstanceId
                        """.trimIndent(),
                    ) { rows ->
                        while (rows.next()) {
                            val incomingId = rows.getInt("incoming_id")
                            if (incomingId in googleStepIds) {
                                acceptedGoogleStepIds += incomingId
                                googleStepDecisions[incomingId] = true
                            }
                            val owner = rows.getInt("ingestion_record_id")
                            if (rows.getBoolean("current_or_newer") || rows.getBoolean("unchanged")) {
                                // Replay can repair missing samples without replacing their still-current parent.
                                if (owner <= incomingId) series[incomingId]?.mapTo(retainedSamples) { ScalarSampleWrite(owner, it) }
                                eligibleIds -= incomingId
                            } else {
                                deleteIds += rows.getLong("id")
                                replacedSpans +=
                                    ReplacedRecordSpan(
                                        recordType,
                                        rows.getTimestamp("previous_start").toInstant(),
                                        rows.getTimestamp("previous_end")?.toInstant(),
                                    )
                            }
                        }
                    }
                    if (deleteIds.isNotEmpty()) {
                        // Reinsert through the normal writer. Child sleep stages and canonical step
                        // rows cascade, and a changed step ID invalidates prepared derived output.
                        val filter = "id IN (${deleteIds.joinToString(",")})"
                        if (recordType == RecordTypes.SCALAR) {
                            replacedScalars += deleteScalarSamples(filter)
                        } else {
                            if (recordType == RecordTypes.DATA_POINT) {
                                replacedScalars += deleteSeriesSamples(RecordDetails.id inList deleteIds.map(Long::toInt))
                            }
                            transaction.exec("DELETE FROM ${projection.table} WHERE $filter")
                        }
                    }
                }
            }
        return PreparedMetricWrites(
            writes.filter { it.record.providerRecordId == null || it.ingestionRecordId in eligibleIds },
            replacedSpans,
            acceptedGoogleStepIds,
            googleStepIds,
            googleStepDecisions,
            googleStepPriorities,
            replacedScalars,
            retainedSamples,
        )
    }

    private fun deleteScalarSamples(filter: String): List<ScalarSampleTouch> =
        buildList {
            TransactionManager.current().exec("DELETE FROM scalar_samples WHERE $filter RETURNING metric_type, measured_at", explicitStatementType = StatementType.SELECT) { rows ->
                while (rows.next()) add(ScalarSampleTouch(rows.getString("metric_type"), rows.getTimestamp("measured_at").toInstant()))
            }
        }

    // Unnamed readings can split or coalesce after a correction. Only the latest complete
    // snapshot defines the IDs and contexts at that instant, including during replay.
    private fun obsoleteReadingIds(
        sourceInstanceId: Int,
        groupedIds: List<Int>,
    ): Set<Int> {
        if (groupedIds.isEmpty()) return emptySet()
        val obsolete = hashSetOf<Int>()
        TransactionManager.current().exec(
            """
            WITH touched AS (
                SELECT DISTINCT snapshot_group, record_type FROM ingestion_records
                WHERE id IN (${groupedIds.joinToString(",")})
            ), versions AS (
                SELECT r.id, r.batch_id, r.provider_record_id,
                       CASE WHEN r.record_type = 'scalar' THEN ${scalarContext("r")} END AS context,
                       max(r.id) FILTER (WHERE r.snapshot_group_complete) OVER (
                           PARTITION BY r.snapshot_group, r.record_type
                       ) AS latest_complete_id
                FROM touched JOIN ingestion_records r USING (snapshot_group, record_type)
                JOIN ingestion_batches b ON b.id = r.batch_id
                WHERE b.source_instance_id = $sourceInstanceId AND b.status IN ('processed', 'received')
            ), membership AS (
                SELECT v.id, bool_or(v.batch_id = latest.batch_id OR v.id > v.latest_complete_id) OVER (
                    PARTITION BY v.latest_complete_id, v.provider_record_id, v.context
                ) AS present
                FROM versions v
                JOIN ingestion_records latest ON latest.id = v.latest_complete_id
            )
            SELECT id FROM membership WHERE NOT present
            """.trimIndent(),
            explicitStatementType = StatementType.SELECT,
        ) { rows ->
            while (rows.next()) obsolete += rows.getInt("id")
        }
        return obsolete
    }

    fun recordGoogleStepDecisions(
        decisions: Map<Int, Boolean>,
        priorities: Map<Int, Int>,
    ) {
        decisions.entries.chunked(CHUNK_SIZE).forEach { chunk ->
            val values = chunk.joinToString(",") { (id, accepted) -> "($id, $accepted, ${priorities.getValue(id)})" }
            TransactionManager.current().exec(
                """UPDATE ingestion_records record
                   SET google_step_projection_accepted = decision.accepted,
                       google_step_allocation_priority_record_id = decision.priority
                   FROM (VALUES $values) AS decision(id, accepted, priority)
                   WHERE record.id = decision.id AND record.google_step_projection_accepted IS NULL""",
            )
        }
    }
}

private data class Projection(
    val table: String,
    val startColumn: String,
    val endColumn: String? = null,
)

private fun projectionFor(recordType: String): Projection =
    when (recordType) {
        RecordTypes.STEP_INTERVAL -> Projection("step_samples", "start_at", "end_at")
        RecordTypes.SLEEP_SESSION -> Projection("sleep_sessions", "start_at", "end_at")
        RecordTypes.SLEEP_SUMMARY -> Projection("sleep_summaries", "start_at", "end_at")
        RecordTypes.ACTIVITY_SUMMARY -> Projection("activity_summaries", "date::timestamp AT TIME ZONE 'UTC'")
        RecordTypes.BLOOD_PRESSURE -> Projection("blood_pressure_measurements", "measured_at")
        RecordTypes.DAILY_METRIC -> Projection("daily_metric_values", "date::timestamp AT TIME ZONE 'UTC'")
        RecordTypes.SCALAR -> Projection("scalar_samples", "measured_at")
        RecordTypes.WORKOUT, RecordTypes.DATA_POINT -> Projection("record_details", "start_at", "end_at")
        else -> error("Unsupported correction record type: $recordType")
    }

private const val CHUNK_SIZE = 1_000
