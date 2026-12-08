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

/** A stored scalar sample's metric type and time, which bound the canonical flags its write or delete can change. */
data class ScalarSampleTouch(
    val metricType: String,
    val measuredAt: Instant,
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

    /** Refreshes the flags around [touched] samples, one time range per metric type. */
    fun refreshAround(touched: Collection<ScalarSampleTouch>) {
        touched.groupBy({ it.metricType }, { it.measuredAt }).forEach { (metricType, times) ->
            refresh(setOf(metricType), times.min(), times.max())
        }
    }

    /**
     * Refreshes every flag a change to [metricTypes] samples between [lo] and [hi] can affect:
     * whole 30-second bins, widened by [ECHO_REACH] for body measurements. Idempotent, so the
     * order of refreshes does not matter.
     */
    fun refresh(
        metricTypes: Set<String>,
        lo: Instant,
        hi: Instant,
    ) {
        lock()
        metricTypes.groupBy(::reachOf).forEach { (reach, types) ->
            flip(
                "s.metric_type IN (${types.joinToString(",") { "?" }}) AND s.measured_at >= ? AND s.measured_at < ?",
                types.map { TextColumnType() to it } +
                    listOf(
                        timestampType to (binStart(lo) - reach).toDbTimestamp(),
                        timestampType to (binStart(hi) + BIN + reach).toDbTimestamp(),
                    ),
            )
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

    private fun reachOf(metricType: String): Duration = if (ScalarMetricRegistry.find(metricType)?.family == MetricFamilies.BODY_MEASUREMENT) ECHO_REACH else Duration.ZERO

    private fun binStart(instant: Instant): Instant = Instant.ofEpochSecond(Math.floorDiv(instant.epochSecond, BIN.seconds) * BIN.seconds)

    private val timestampType = JavaOffsetDateTimeColumnType()

    private val BIN = Duration.ofSeconds(30)

    /** How far scalar_canonical_rule looks for a time-zone-shifted body measurement echo. */
    private val ECHO_REACH = Duration.ofHours(14)

    private const val LOCK_CLASS = 384731
}
