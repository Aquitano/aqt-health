package me.aquitano.health.application.metric.scalar

import me.aquitano.health.domain.MetricFamilies
import me.aquitano.health.domain.ScalarMetricRegistry
import me.aquitano.health.infrastructure.database.toDbTimestamp
import org.jetbrains.exposed.v1.core.IColumnType
import org.jetbrains.exposed.v1.core.TextColumnType
import org.jetbrains.exposed.v1.javatime.JavaOffsetDateTimeColumnType
import org.jetbrains.exposed.v1.jdbc.transactions.TransactionManager
import java.time.Duration
import java.time.Instant

/** Scalar samples of one metric type written or deleted between [from] and [to], which bound the canonical flags the change can affect. */
data class ScalarSampleTouch(
    val metricType: String,
    val from: Instant,
    val to: Instant = from,
)

/**
 * Keeps scalar_samples.canonical equal to the scalar_canonical_rule view (V44). Every insert or
 * delete of scalar samples, and every change to provider_ranks or metric_catalog.family, must
 * refresh the flags it can change inside the same transaction.
 */
object CanonicalScalarFlags {
    /**
     * Serializes every transaction that changes scalar samples. The per-source ingest lock is not
     * enough: two sources writing into the same 30-second bin would each refresh against a
     * snapshot without the other's rows. ProviderRecordCorrections.prepare takes it for every
     * batch, not only batches with scalar samples, because a replay day writes several sources in
     * one transaction: taking it between two source locks could deadlock with an ingestion. The
     * order is always the ingestion_records table lock, this lock, then per-source locks.
     */
    fun lock() {
        val transaction = TransactionManager.current()
        transaction.exec("LOCK TABLE ingestion_records IN ROW EXCLUSIVE MODE")
        transaction.exec("SELECT pg_advisory_xact_lock($LOCK_CLASS, 0)")
    }

    /**
     * Refreshes every flag the [touched] changes can affect: their whole 30-second bins, widened by
     * [ECHO_REACH] for body measurements. Windows of one metric type merge only when they lie
     * within [MERGE_GAP], so a batch that also corrects a months-old sample does not re-evaluate
     * every sample in between. Idempotent, so the order of refreshes does not matter.
     */
    fun refreshAround(touched: Collection<ScalarSampleTouch>) {
        if (touched.isEmpty()) return
        lock()
        touched.groupBy { it.metricType }.forEach { (metricType, touches) ->
            val reach = reachOf(metricType)
            val windows = touches.map { Window(binStart(it.from) - reach, binStart(it.to) + BIN + reach) }
            merged(windows).forEach { window ->
                flip(
                    "s.metric_type = ? AND s.measured_at >= ? AND s.measured_at < ?",
                    listOf(
                        TextColumnType() to metricType,
                        timestampType to window.start.toDbTimestamp(),
                        timestampType to window.end.toDbTimestamp(),
                    ),
                )
            }
        }
    }

    /** Recomputes every flag, for a change to provider ranks or metric families. */
    fun refreshAll() {
        lock()
        flip("TRUE", emptyList())
    }

    private fun flip(
        rangeFilter: String,
        args: List<Pair<IColumnType<*>, Any?>>,
    ) {
        // The correlated EXISTS keeps the rule's probes to the rows in range; a join against the
        // whole view would evaluate it for every stored sample.
        TransactionManager.current().exec(
            """
            UPDATE scalar_samples s
            SET canonical = NOT s.canonical
            WHERE $rangeFilter
              AND s.canonical <> EXISTS (SELECT 1 FROM scalar_canonical_rule r WHERE r.id = s.id)
            """.trimIndent(),
            args,
        )
    }

    /** Samples measured from [start] up to, not including, [end]. */
    private data class Window(
        val start: Instant,
        val end: Instant,
    )

    private fun merged(windows: List<Window>): List<Window> {
        val result = mutableListOf<Window>()
        windows.sortedBy { it.start }.forEach { window ->
            val last = result.lastOrNull()
            if (last != null && window.start <= last.end + MERGE_GAP) {
                result[result.lastIndex] = last.copy(end = maxOf(last.end, window.end))
            } else {
                result += window
            }
        }
        return result
    }

    private fun reachOf(metricType: String): Duration = if (ScalarMetricRegistry.find(metricType)?.family == MetricFamilies.BODY_MEASUREMENT) ECHO_REACH else Duration.ZERO

    private fun binStart(instant: Instant): Instant = Instant.ofEpochSecond(Math.floorDiv(instant.epochSecond, BIN.seconds) * BIN.seconds)

    private val timestampType = JavaOffsetDateTimeColumnType()

    private val BIN = Duration.ofSeconds(30)

    /** How far scalar_canonical_rule looks for a time-zone-shifted body measurement echo. */
    private val ECHO_REACH = Duration.ofHours(14)

    /** Re-evaluating an hour of samples costs less than another UPDATE round trip. */
    private val MERGE_GAP = Duration.ofHours(1)

    private const val LOCK_CLASS = 384731
}
