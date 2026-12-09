package me.aquitano.health.infrastructure.database

import me.aquitano.health.application.metric.scalar.CanonicalScalarFlags
import me.aquitano.health.application.metric.scalar.ScalarSampleTouch
import me.aquitano.health.infrastructure.config.DatabaseConfig
import me.aquitano.health.test.PostgresIntegrationTest
import me.aquitano.health.test.PostgresTestDatabase
import me.aquitano.health.test.execute
import org.jetbrains.exposed.v1.jdbc.transactions.transaction
import java.time.Instant
import kotlin.test.Test
import kotlin.test.assertEquals

/**
 * Semantics of the canonical_scalar_samples view: cross-provider collisions within a 30s
 * date_bin keep only the top-ranked provider's rows, single-provider bins pass through
 * untouched, and context/segment values partition independently. Heart-rate samples with
 * context='sleep' rank by the sleep family (withings first) instead of heart_rate
 * (google_health first). A lower-ranked body measurement that repeats a better-ranked value a
 * whole number of quarter hours away is a time-zone-shifted echo and is hidden.
 */
class CanonicalScalarSamplesViewTest : PostgresIntegrationTest() {
    @Test
    fun singleProviderBinPassesAllSamplesThrough() {
        val fixture = Fixture()
        fixture.insertSample(WITHINGS, "2026-04-19T08:00:01Z", "heart_rate", 70.0, context = "resting")
        fixture.insertSample(WITHINGS, "2026-04-19T08:00:11Z", "heart_rate", 71.0, context = "resting")
        fixture.insertSample(WITHINGS, "2026-04-19T08:00:21Z", "heart_rate", 72.0, context = "resting")

        assertEquals(listOf(70.0, 71.0, 72.0), fixture.canonicalValues("heart_rate"))
    }

    @Test
    fun crossProviderCollisionKeepsOnlyTopRankedProviderWithinItsBin() {
        val fixture = Fixture()
        fixture.insertSample(GOOGLE, "2026-04-19T08:00:01Z", "heart_rate", 60.0, context = "resting")
        fixture.insertSample(WITHINGS, "2026-04-19T08:00:11Z", "heart_rate", 70.0, context = "resting")
        // next 30s bin holds only withings, so it passes through
        fixture.insertSample(WITHINGS, "2026-04-19T08:00:41Z", "heart_rate", 71.0, context = "resting")

        assertEquals(listOf(60.0, 71.0), fixture.canonicalValues("heart_rate"))
    }

    @Test
    fun contextPartitionsIndependently() {
        val fixture = Fixture()
        // same bin, different contexts: both survive even across providers
        fixture.insertSample(GOOGLE, "2026-04-19T08:00:01Z", "heart_rate", 60.0, context = "active")
        fixture.insertSample(WITHINGS, "2026-04-19T08:00:11Z", "heart_rate", 55.0, context = "resting")

        assertEquals(listOf(60.0, 55.0), fixture.canonicalValues("heart_rate"))
    }

    @Test
    fun sleepContextHeartRateRanksByTheSleepFamily() {
        val fixture = Fixture()
        // sleep family: withings(0) beats google_health(1)
        fixture.insertSample(GOOGLE, "2026-04-19T03:00:01Z", "heart_rate", 58.0, context = "sleep")
        fixture.insertSample(WITHINGS, "2026-04-19T03:00:11Z", "heart_rate", 52.0, context = "sleep")

        assertEquals(listOf(52.0), fixture.canonicalValues("heart_rate"))
    }

    @Test
    fun segmentPartitionsIndependently() {
        val fixture = Fixture()
        fixture.insertSample(
            WITHINGS,
            "2026-04-19T07:00:01Z",
            "segmental_muscle_mass",
            3.2,
            segment = "left_arm",
        )
        fixture.insertSample(
            WITHINGS,
            "2026-04-19T07:00:02Z",
            "segmental_muscle_mass",
            3.4,
            segment = "right_arm",
        )

        assertEquals(listOf(3.2, 3.4), fixture.canonicalValues("segmental_muscle_mass"))
    }

    @Test
    fun bodyMeasurementEchoShiftedByAWholeUtcOffsetIsHidden() {
        val fixture = Fixture()
        fixture.insertSample(WITHINGS, "2026-04-19T05:36:37Z", "weight", 70.123000000000005)
        // a Google Health writer stored the scale's local time (UTC+2) as UTC
        fixture.insertSample(GOOGLE, "2026-04-19T07:36:37Z", "weight", 70.123)

        assertEquals(listOf(70.123000000000005), fixture.canonicalValues("weight"))
    }

    @Test
    fun lowerRankedBodyMeasurementsThatAreNotShiftedEchoesSurvive() {
        val fixture = Fixture()
        fixture.insertSample(WITHINGS, "2026-04-19T05:36:37Z", "weight", 70.1)
        fixture.insertSample(GOOGLE, "2026-04-19T07:36:52Z", "weight", 70.1)
        fixture.insertSample(GOOGLE, "2026-04-19T09:36:37Z", "weight", 70.6)

        assertEquals(listOf(70.1, 70.1, 70.6), fixture.canonicalValues("weight"))
    }

    private inner class Fixture {
        val config: DatabaseConfig = PostgresTestDatabase.config()

        val database = openDatabase(config)

        init {
            config.execute(
                """
                INSERT INTO sources (id, code, created_at)
                VALUES (1, 'withings', '2026-04-19T00:00:00Z'),
                       (2, 'google_health', '2026-04-19T00:00:00Z')
                """.trimIndent(),
            )
            config.execute(
                """
                INSERT INTO source_instances (id, source_id, provider_instance_id, created_at, updated_at)
                VALUES (1, 1, 'withings-1', '2026-04-19T00:00:00Z', '2026-04-19T00:00:00Z'),
                       (2, 2, 'google-1', '2026-04-19T00:00:00Z', '2026-04-19T00:00:00Z')
                """.trimIndent(),
            )
        }

        fun insertSample(
            sourceInstanceId: Int,
            measuredAt: String,
            metricType: String,
            value: Double,
            context: String? = null,
            segment: String? = null,
        ) {
            config.execute(
                """
                INSERT INTO scalar_samples (source_instance_id, measured_at, metric_type, value, context, segment, created_at)
                VALUES ($sourceInstanceId, '$measuredAt', '$metricType', $value,
                        ${context?.let { "'$it'" } ?: "NULL"}, ${segment?.let { "'$it'" } ?: "NULL"},
                        '2026-04-19T10:00:00Z')
                """.trimIndent(),
            )
            transaction(database) { CanonicalScalarFlags.refreshAround(listOf(ScalarSampleTouch(metricType, Instant.parse(measuredAt)))) }
        }

        fun canonicalValues(metricType: String): List<Double> {
            val values = mutableListOf<Double>()
            PostgresTestDatabase.connection(config).use { connection ->
                connection.createStatement().use { statement ->
                    statement
                        .executeQuery(
                            "SELECT value FROM canonical_scalar_samples WHERE metric_type = '$metricType' ORDER BY measured_at",
                        ).use { resultSet ->
                            while (resultSet.next()) values.add(resultSet.getDouble(1))
                        }
                }
            }
            return values
        }
    }

    private companion object {
        const val WITHINGS = 1
        const val GOOGLE = 2
    }
}
