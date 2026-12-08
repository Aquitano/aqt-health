package me.aquitano.health.application

import kotlinx.coroutines.delay
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import kotlinx.serialization.json.buildJsonObject
import me.aquitano.health.api.dto.IngestionBatchRequest
import me.aquitano.health.api.dto.ReplayRequest
import me.aquitano.health.api.dto.ScalarSample
import me.aquitano.health.application.metric.scalar.CanonicalScalarFlags
import me.aquitano.health.domain.RecordTypes
import me.aquitano.health.domain.ReplayJobStatus
import me.aquitano.health.infrastructure.config.DatabaseConfig
import me.aquitano.health.infrastructure.repositories.IngestionRepository
import me.aquitano.health.infrastructure.repositories.PendingDerivedRebuildRepository
import me.aquitano.health.infrastructure.repositories.ProjectionWipeRepository
import me.aquitano.health.infrastructure.repositories.ReplayJobRepository
import me.aquitano.health.test.NoOpDerivedRebuildExecutor
import me.aquitano.health.test.PostgresIntegrationTest
import me.aquitano.health.test.PostgresTestDatabase
import me.aquitano.health.test.execute
import me.aquitano.health.test.ingestionService
import me.aquitano.health.test.metricWriteService
import me.aquitano.health.test.queryInt
import me.aquitano.health.test.queryString
import org.jetbrains.exposed.v1.jdbc.Database
import org.jetbrains.exposed.v1.jdbc.transactions.transaction
import java.time.Clock
import java.time.Instant
import kotlin.test.Test
import kotlin.test.assertEquals

/**
 * scalar_samples.canonical must equal scalar_canonical_rule after every kind of change. The
 * fixture hides one sample through each branch of the rule: the 30-second bin, the sleep-context
 * heart-rate override, and the time-zone-shifted body measurement echo. Google Health is ingested
 * first, so the later Withings batch has to hide rows that were canonical when written.
 */
class CanonicalScalarFlagsTest : PostgresIntegrationTest() {
    @Test
    fun ingestionAndCorrectionKeepFlagsEqualToTheRule() =
        runBlocking {
            val fixture = Fixture()
            fixture.ingestCollisions()
            fixture.assertFlags(hidden = "gh-sleep-hr,gh-weight,hc-hr")

            // The weigh-in moves two days away, so only the deleted row's range can reach the
            // Google Health copy it used to hide.
            fixture.ingest("withings", weight("wi-weight", "2026-04-21T05:36:37Z", 70.1))
            fixture.assertFlags(hidden = "gh-sleep-hr,hc-hr")
        }

    @Test
    fun wipeReplayKeepsFlagsEqualToTheRule() =
        runBlocking {
            val fixture = Fixture()
            fixture.ingestCollisions()

            val job =
                fixture.replayService.create(
                    ReplayRequest(metricTypes = listOf(RecordTypes.SCALAR), fromDate = "2026-04-19", toDate = "2026-04-19", wipe = true),
                    fixture.clock.instant(),
                )
            val status =
                withTimeout(60_000) {
                    var current = fixture.replayService.get(job.jobId)
                    while (!current.status.terminal) {
                        delay(100)
                        current = fixture.replayService.get(job.jobId)
                    }
                    current
                }
            assertEquals(ReplayJobStatus.Completed, status.status)
            assertEquals(6, status.metricsWritten)
            fixture.assertFlags(hidden = "gh-sleep-hr,gh-weight,hc-hr")
        }

    @Test
    fun startupRefreshesFlagsWhenAProviderRankChanged() =
        runBlocking {
            val fixture = Fixture()
            fixture.ingestCollisions()
            // Flags written under an earlier ranking that put Health Connect first for heart rate.
            fixture.config.execute(
                "UPDATE provider_ranks SET rank = 1 - rank WHERE family = 'heart_rate' AND provider_code IN ('google_health', 'health_connect')",
            )
            transaction(fixture.database) { CanonicalScalarFlags.refreshAll() }
            fixture.assertFlags(hidden = "gh-hr,gh-sleep-hr,gh-weight")

            MetricCatalogBootstrap(fixture.database).run()

            fixture.assertFlags(hidden = "gh-sleep-hr,gh-weight,hc-hr")
        }

    private inner class Fixture {
        val config: DatabaseConfig = PostgresTestDatabase.config()
        val database: Database = openDatabase(config)
        val clock: Clock = Clock.systemUTC()
        private val ingestionService = ingestionService(database)
        val replayService =
            ReplayService(
                database = database,
                ingestionRepository = IngestionRepository(),
                mappingService = IngestionMappingService(),
                metricWriteService = metricWriteService(),
                derivedRebuildExecutor = NoOpDerivedRebuildExecutor,
                pendingDerivedRebuildRepository = PendingDerivedRebuildRepository(database),
                replayJobRepository = ReplayJobRepository(database),
                projectionWipeRepository = ProjectionWipeRepository(),
                clock = clock,
            )

        suspend fun ingestCollisions() {
            ingest(
                "google_health",
                heartRate("gh-hr", "2026-04-19T08:00:05Z", 60.0, "resting"),
                heartRate("gh-sleep-hr", "2026-04-19T03:00:15Z", 58.0, "sleep"),
                // A writer stored the scale's local time (UTC+2) as UTC.
                weight("gh-weight", "2026-04-19T07:36:37Z", 70.1),
            )
            ingest("health_connect", heartRate("hc-hr", "2026-04-19T08:00:20Z", 61.0, "resting"))
            ingest(
                "withings",
                heartRate("wi-sleep-hr", "2026-04-19T03:00:10Z", 52.0, "sleep"),
                weight("wi-weight", "2026-04-19T05:36:37Z", 70.1),
            )
        }

        suspend fun ingest(
            provider: String,
            vararg samples: ScalarSample,
        ) {
            ingestionService.ingestBatch(
                IngestionBatchRequest(
                    provider = provider,
                    providerInstanceId = "$provider-1",
                    ingestedAt = "2026-04-19T10:00:00Z",
                    sourcePayload = buildJsonObject {},
                    records = samples.toList(),
                ),
                clock.instant(),
            )
        }

        fun assertFlags(hidden: String) {
            val mismatches =
                config.queryInt(
                    """
                    SELECT COUNT(*) FROM (
                        (SELECT id FROM scalar_samples WHERE canonical EXCEPT SELECT id FROM scalar_canonical_rule)
                        UNION ALL
                        (SELECT id FROM scalar_canonical_rule EXCEPT SELECT id FROM scalar_samples WHERE canonical)
                    ) mismatch
                    """.trimIndent(),
                )
            assertEquals(0, mismatches)
            assertEquals(
                hidden,
                config.queryString("SELECT string_agg(provider_record_id, ',' ORDER BY provider_record_id) FROM scalar_samples WHERE NOT canonical"),
            )
        }
    }

    private fun heartRate(
        providerRecordId: String,
        measuredAt: String,
        value: Double,
        context: String,
    ) = ScalarSample(providerRecordId = providerRecordId, measuredAt = measuredAt, metricType = "heart_rate", value = value, context = context)

    private fun weight(
        providerRecordId: String,
        measuredAt: String,
        value: Double,
    ) = ScalarSample(providerRecordId = providerRecordId, measuredAt = measuredAt, metricType = "weight", value = value)
}
