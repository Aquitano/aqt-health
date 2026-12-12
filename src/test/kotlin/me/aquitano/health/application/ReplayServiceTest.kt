package me.aquitano.health.application

import kotlinx.coroutines.async
import kotlinx.coroutines.delay
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import kotlinx.serialization.json.addJsonObject
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.put
import kotlinx.serialization.json.putJsonArray
import me.aquitano.health.api.dto.ActivitySummary
import me.aquitano.health.api.dto.DataPoint
import me.aquitano.health.api.dto.IngestionBatchRequest
import me.aquitano.health.api.dto.IngestionRecord
import me.aquitano.health.api.dto.ReplayJobStatusResponse
import me.aquitano.health.api.dto.ReplayRequest
import me.aquitano.health.api.dto.ScalarSample
import me.aquitano.health.api.dto.SleepSession
import me.aquitano.health.api.dto.StepInterval
import me.aquitano.health.api.dto.StepIntervalDeletion
import me.aquitano.health.api.dto.Workout
import me.aquitano.health.api.dto.WorkoutDeletion
import me.aquitano.health.domain.IngestionSnapshot
import me.aquitano.health.domain.RecordTypes
import me.aquitano.health.domain.ReplayJobStatus
import me.aquitano.health.domain.ReplayScope
import me.aquitano.health.domain.RequestValidationException
import me.aquitano.health.domain.SnapshotGroup
import me.aquitano.health.infrastructure.config.DatabaseConfig
import me.aquitano.health.infrastructure.repositories.IngestionRepository
import me.aquitano.health.infrastructure.repositories.PendingDerivedRebuildRepository
import me.aquitano.health.infrastructure.repositories.ProjectionWipeRepository
import me.aquitano.health.infrastructure.repositories.ReplayJobRepository
import me.aquitano.health.test.PostgresIntegrationTest
import me.aquitano.health.test.PostgresTestDatabase
import me.aquitano.health.test.countRows
import me.aquitano.health.test.execute
import me.aquitano.health.test.ingestionService
import me.aquitano.health.test.metricWriteService
import me.aquitano.health.test.queryInt
import me.aquitano.health.test.queryString
import me.aquitano.health.test.realDerivedRebuildExecutor
import org.jetbrains.exposed.v1.jdbc.Database
import java.time.Clock
import java.time.Instant
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFailsWith
import kotlin.test.assertTrue

class ReplayServiceTest : PostgresIntegrationTest() {
    @Test
    fun lateGoogleResponsesCannotMoveAnEditedWorkoutAndTrackBackAcrossMidnight() = checkGoogleWorkoutMove(GoogleHistory.Live)

    @Test
    fun upgradingAfterATitleEditKeepsTheTrackOnTheNewDay() = checkGoogleWorkoutMove(GoogleHistory.CorrectedBeforeUpgrade)

    @Test
    fun upgradingWithAStaleGoogleProjectionRecoversTheMovedWorkoutAndTrack() = checkGoogleWorkoutMove(GoogleHistory.StaleBeforeUpgrade)

    @Test
    fun aNewerWorkoutCanMoveBackBeforeTheLegacyTrackRepair() = checkGoogleWorkoutMove(GoogleHistory.MovedBackOnV53)

    @Test
    fun upgradingRecoversAnEditedGoogleWorkoutWithoutGps() = checkGoogleWorkoutMove(GoogleHistory.NoGps)

    @Test
    fun upgradingRecoversAnEditedGoogleWorkoutWhenItsTrackIsCurrent() = checkGoogleWorkoutMove(GoogleHistory.CurrentGps)

    @Test
    fun upgradingRestoresAGoogleWorkoutMissingAfterAnOldDayReplay() = checkGoogleWorkoutMove(GoogleHistory.ReplayedOldDay)

    private enum class GoogleHistory { Live, CorrectedBeforeUpgrade, StaleBeforeUpgrade, MovedBackOnV53, NoGps, CurrentGps, ReplayedOldDay }

    private fun checkGoogleWorkoutMove(history: GoogleHistory) =
        runBlocking {
            val fixture = Fixture()
            val id = "users/me/dataTypes/exercise/dataPoints/7"
            val edited = "2026-04-20T00:10:00Z"
            val original = "2026-04-19T23:50:00Z"
            val expected = if (history == GoogleHistory.MovedBackOnV53) original else edited
            val hasTrack = history != GoogleHistory.NoGps && history != GoogleHistory.ReplayedOldDay
            val expectedRows = if (hasTrack) 2 else 1
            val query = "SELECT COUNT(*) FROM record_details WHERE start_at = '$expected'"

            suspend fun ingest(
                start: String,
                updated: String,
                title: String = "Run",
                legacy: Boolean = false,
                withTrack: Boolean = hasTrack,
            ) {
                val end = Instant.parse(start).plusSeconds(1200).toString()
                val workout = Workout(id, start, end, title, details = buildJsonObject { put("updateTime", updated) })
                val track = DataPoint(id, "exercise-tcx", start, end, buildJsonObject { put("tcx", start) })
                val changes = if (legacy) emptyMap() else mapOf(id to Instant.parse(updated))
                for (record in if (withTrack) listOf(workout, track) else listOf(workout)) {
                    val type = if (record is Workout) "exercise" else "exercise-tcx"
                    val key = if (legacy) type else "$type:v2"
                    fixture.ingestionService.ingestBatch(
                        IngestionBatchRequest("google_health", "watch", ingestedAt = end, sourcePayload = buildJsonObject {}, records = listOf(record)),
                        fixture.clock.instant(),
                        IngestionSnapshot("google_health:watch:$key:$start", updated, changesByRecordId = changes),
                    )
                }
            }

            fun migrate(name: String) {
                val sql = ReplayServiceTest::class.java.getResource("/db/migration/$name.sql")
                fixture.config.execute(checkNotNull(sql).readText())
            }

            suspend fun checkReplay() {
                assertEquals(expectedRows, fixture.config.queryInt(query))
                assertEquals(ReplayJobStatus.Completed, fixture.runReplay(ReplayRequest(scope = ReplayScope.Projections, wipe = true)).status)
                assertEquals(expectedRows, fixture.config.countRows("record_details"))
                assertEquals(expectedRows, fixture.config.queryInt(query))
            }

            val upgrade = history != GoogleHistory.Live
            if (history == GoogleHistory.CorrectedBeforeUpgrade) ingest(original, "2026-04-20T01:00:00Z", legacy = true)
            ingest(edited, "2026-04-20T02:00:00Z", legacy = upgrade)
            if (upgrade) {
                ingest(edited, "2026-04-20T03:00:00Z", "Night run", legacy = true)
                if (history != GoogleHistory.CorrectedBeforeUpgrade) {
                    val staleTrack = hasTrack && history != GoogleHistory.CurrentGps
                    ingest(original, "2026-04-20T01:00:00Z", legacy = true, withTrack = staleTrack)
                    val staleRows = fixture.config.queryInt("SELECT COUNT(*) FROM record_details WHERE start_at = '$original'")
                    assertEquals(if (staleTrack) 2 else 1, staleRows)
                }
                migrate("V53__google_exercise_change_times")
                if (history == GoogleHistory.MovedBackOnV53) {
                    ingest(original, "2026-04-20T04:00:00Z", withTrack = false)
                }
                migrate("V54__recover_google_exercise_tracks")
                if (history == GoogleHistory.ReplayedOldDay) {
                    val oldDay = ReplayRequest(scope = ReplayScope.Projections, fromDate = "2026-04-19", toDate = "2026-04-19", wipe = true)
                    assertEquals(ReplayJobStatus.Completed, fixture.runReplay(oldDay).status)
                    assertEquals(0, fixture.config.countRows("record_details"))
                }
                migrate("V55__recover_google_workout_edits")
                checkReplay()
            }
            ingest(original, "2026-04-20T01:00:00Z")
            checkReplay()
        }

    @Test
    fun anIdenticalDirectUploadSurvivesGoogleGroupCorrectionsAndReplay() =
        runBlocking {
            val fixture = Fixture()
            val at = "2026-04-19T10:00:00Z"
            val group = SnapshotGroup("blood-glucose:$at:none", complete = true)
            val first = DataPoint("${group.key}:detail", "blood-glucose", at, data = buildJsonObject {})
            val second = first.copy(providerRecordId = "${first.providerRecordId}:1")

            suspend fun ingest(
                records: List<DataPoint>,
                sync: Boolean,
            ) {
                val snapshot = if (sync) IngestionSnapshot("window", "hash", records.associate { it.providerRecordId to group }) else null
                fixture.ingestionService.ingestBatch(
                    IngestionBatchRequest("google_health", "watch", ingestedAt = at, sourcePayload = buildJsonObject {}, records = records),
                    Instant.parse(at),
                    snapshot,
                )
            }

            ingest(listOf(first, second), sync = true)
            ingest(listOf(second), sync = false)
            ingest(listOf(first), sync = true)
            val query = "SELECT string_agg(provider_record_id, ',' ORDER BY provider_record_id) FROM record_details"
            val before = fixture.config.queryString(query)
            assertEquals(ReplayJobStatus.Completed, fixture.runReplay(ReplayRequest(scope = ReplayScope.Projections, wipe = true)).status)
            assertEquals(before, fixture.config.queryString(query))
            assertEquals("${first.providerRecordId},${second.providerRecordId}", before)
        }

    @Test
    fun anAndroidBackupCanClearStepsAndThenRestoreTheOriginalCount() =
        runBlocking {
            val fixture = Fixture()
            val start = "2026-04-19T10:00:00Z"
            val end = "2026-04-19T10:20:00Z"
            val id = "steps:abc:metric"
            val steps = StepInterval(id, start, end, 100)

            suspend fun importRecord(
                batch: String,
                record: IngestionRecord,
            ) = fixture.ingestionService.ingestBatch(
                IngestionBatchRequest(
                    "health_connect",
                    "watch",
                    batch,
                    end,
                    buildJsonObject { put("format", "health_connect_export.db") },
                    listOf(record),
                ),
                Instant.parse(end),
            )

            val first = importRecord("first", steps)
            assertEquals(1, first.ingestionRecordsStored)
            assertTrue(importRecord("unchanged", steps).duplicateBatch)
            assertEquals(listOf("2026-04-19"), importRecord("zero", StepIntervalDeletion(id, start)).affectedStepSummaryDates)
            assertEquals(0, fixture.config.countRows("canonical_step_day_bucket_contributions"))
            assertTrue(importRecord("first", steps).duplicateBatch)
            val retry = importRecord("unchanged", steps)
            assertTrue(retry.duplicateBatch)
            assertEquals(first.batchId, retry.batchId)
            assertEquals(0, fixture.config.countRows("step_samples"))
            assertEquals(ReplayJobStatus.Completed, fixture.runReplay(ReplayRequest(scope = ReplayScope.Projections, wipe = true)).status)
            assertEquals(0, fixture.config.countRows("step_samples"))
            assertEquals(1, importRecord("restored", steps).ingestionRecordsStored)
            assertEquals(100, fixture.config.queryInt("SELECT SUM(value)::int FROM canonical_step_day_bucket_contributions"))
        }

    @Test
    fun correctingAnAndroidSeriesReplacesAllSamplesEvenAcrossReplayDays() =
        runBlocking {
            val fixture = Fixture()
            val start = Instant.parse("2026-04-19T23:59:50Z")
            val end = start.plusSeconds(60).toString()

            suspend fun ingest(vararg seconds: Long) {
                val data =
                    buildJsonObject {
                        putJsonArray("heart_rate_record_series_table") {
                            seconds.forEach {
                                addJsonObject {
                                    put("epoch_millis", start.plusSeconds(it).toEpochMilli())
                                    put("beats_per_minute", 80 + it)
                                }
                            }
                        }
                    }
                fixture.ingestDetails(end, DataPoint("series", "heart-rate", start.toString(), end, data))
            }
            ingest(0, 10)
            assertEquals(2, fixture.config.countRows("scalar_samples"))
            ingest(20)
            assertEquals(1, fixture.config.countRows("scalar_samples"))
            val parent = fixture.config.queryInt("SELECT ingestion_record_id FROM record_details")
            fixture.config.execute("DELETE FROM scalar_samples")
            assertEquals(ReplayJobStatus.Completed, fixture.runReplay(ReplayRequest(scope = ReplayScope.Projections)).status)
            assertEquals(parent, fixture.config.queryInt("SELECT ingestion_record_id FROM record_details"))
            assertEquals(parent, fixture.config.queryInt("SELECT ingestion_record_id FROM scalar_samples"))
            assertEquals(100, fixture.config.queryInt("SELECT value FROM canonical_scalar_samples"))
            for ((day, type) in listOf("2026-04-20" to RecordTypes.SCALAR, "2026-04-19" to RecordTypes.DATA_POINT)) {
                val request = ReplayRequest(scope = ReplayScope.Projections, fromDate = day, toDate = day, metricTypes = listOf(type), wipe = true)
                assertEquals(ReplayJobStatus.Completed, fixture.runReplay(request).status)
                assertEquals(1, fixture.config.countRows("scalar_samples"))
                assertEquals(100, fixture.config.queryInt("SELECT value FROM canonical_scalar_samples"))
            }
        }

    @Test
    fun replayOfAnOlderDayRestoresTheDetailsAndHonorsLaterWorkoutDeletions() =
        runBlocking {
            val fixture = Fixture()
            val start = "2026-04-19T10:00:00Z"
            val end = "2026-04-19T11:00:00Z"
            val deleted = "2026-04-23T09:00:00Z"
            fixture.ingestDetails(end, Workout("w1", start, end, "Run"), DataPoint("p1", "speed", start, data = buildJsonObject {}))
            fixture.ingestDetails(deleted, WorkoutDeletion("w1", deleted))
            val result =
                fixture.runReplay(
                    ReplayRequest(scope = ReplayScope.Projections, fromDate = "2026-04-19", toDate = "2026-04-19", wipe = true),
                )
            assertEquals(ReplayJobStatus.Completed, result.status)
            assertEquals(1, fixture.config.countRows("record_details"))
            assertEquals("p1", fixture.config.queryString("SELECT provider_record_id FROM record_details"))
        }

    @Test
    fun wipeRepreparesWhenIngestionCommitsAfterTheSnapshotWasRead() =
        runBlocking {
            val fixture = Fixture(poolSize = 3)
            fixture.ingestMixedBatch()
            val jobId =
                PostgresTestDatabase.connection(fixture.config).use { blocker ->
                    blocker.autoCommit = false
                    blocker.createStatement().use { it.execute("LOCK TABLE scalar_samples IN SHARE MODE") }
                    val ingestion = async { fixture.ingestScalar("hr-late", "2026-04-19T08:31:00Z") }
                    try {
                        withTimeout(10_000) {
                            while (fixture.waitingLocks("scalar_samples", "RowExclusiveLock") == 0) delay(10)
                        }
                        val start =
                            fixture.replayService.create(
                                ReplayRequest(scope = ReplayScope.Projections, metricTypes = listOf(RecordTypes.SCALAR), wipe = true),
                                fixture.clock.instant(),
                            )
                        withTimeout(10_000) {
                            while (fixture.waitingLocks("ingestion_records", "ShareRowExclusiveLock") == 0) delay(10)
                        }
                        // Ingestion owns its raw-log write lock but has not committed. Replay has
                        // prepared the old committed records and is waiting for that ingestion.
                        blocker.rollback()
                        ingestion.await()
                        start.jobId
                    } finally {
                        blocker.rollback()
                    }
                }
            val job = fixture.awaitReplay(jobId)
            assertEquals(ReplayJobStatus.Completed, job.status)
            assertEquals(2, job.recordsReplayed)
            assertEquals(2, fixture.config.countRows("scalar_samples"))
            assertEquals(1, fixture.config.queryInt("SELECT COUNT(*) FROM scalar_samples WHERE provider_record_id = 'hr-late'"))
        }

    @Test
    fun replayRestoresWipedProjectionsAndDerivedTables() =
        runBlocking {
            val fixture = Fixture()
            fixture.ingestMixedBatch()

            assertEquals(1, fixture.config.countRows("scalar_samples"))
            assertEquals(1, fixture.config.countRows("canonical_scalar_samples"))
            fixture.config.execute("DELETE FROM scalar_samples")
            assertEquals(0, fixture.config.countRows("scalar_samples"))
            assertEquals(0, fixture.config.countRows("canonical_scalar_samples"))

            val job = fixture.runReplay(ReplayRequest())

            assertEquals(ReplayJobStatus.Completed, job.status)
            assertTrue(job.metricsWritten >= 1, "expected restored metrics, got ${job.metricsWritten}")
            assertEquals(0, job.mappingFailures)
            assertEquals(1, fixture.config.countRows("scalar_samples"))
            assertEquals(1, fixture.config.countRows("canonical_scalar_samples"))
            assertEquals(1, fixture.config.countRows("step_samples"))
            assertEquals(1, fixture.config.countRows("canonical_activity_summaries"))
        }

    @Test
    fun verifyModeReportsNoMissingWritesOnIntactData() =
        runBlocking {
            val fixture = Fixture()
            fixture.ingestMixedBatch()

            val job = fixture.runReplay(ReplayRequest(scope = ReplayScope.Projections))

            assertEquals(ReplayJobStatus.Completed, job.status)
            assertEquals(0, job.metricsWritten)
            assertTrue(job.duplicatesSkipped >= 4, "expected duplicates, got ${job.duplicatesSkipped}")
            assertEquals(0, job.mappingFailures)
        }

    @Test
    fun derivedOnlyReplayRebuildsDerivedTablesWithoutTouchingProjections() =
        runBlocking {
            val fixture = Fixture()
            fixture.ingestMixedBatch()

            fixture.config.execute("DELETE FROM canonical_step_samples")

            val job = fixture.runReplay(ReplayRequest(scope = ReplayScope.Derived))

            assertEquals(ReplayJobStatus.Completed, job.status)
            assertEquals(0, job.recordsReplayed)
            assertEquals(1, fixture.config.countRows("canonical_step_samples"))
            assertEquals(1, fixture.config.countRows("canonical_activity_summaries"))
        }

    @Test
    fun wipeReplayRewritesProjectionRowsInRange() =
        runBlocking {
            val fixture = Fixture()
            fixture.ingestMixedBatch()
            val originalId = fixture.config.queryInt("SELECT id FROM scalar_samples")

            val job =
                fixture.runReplay(
                    ReplayRequest(
                        metricTypes = listOf(RecordTypes.SCALAR),
                        fromDate = "2026-04-19",
                        toDate = "2026-04-19",
                        wipe = true,
                    ),
                )

            assertEquals(ReplayJobStatus.Completed, job.status)
            assertEquals(1, job.recordsReplayed)
            assertEquals(1, job.metricsWritten)
            assertEquals(1, fixture.config.countRows("scalar_samples"))
            assertEquals(1, fixture.config.countRows("canonical_scalar_samples"))
            assertTrue(
                fixture.config.queryInt("SELECT id FROM scalar_samples") != originalId,
                "wipe should rewrite the row under a new id",
            )
            // Untouched record types survive a scoped wipe.
            assertEquals(1, fixture.config.countRows("step_samples"))
        }

    @Test
    fun dateRangeLimitsReplayToRecordsInsideIt() =
        runBlocking {
            val fixture = Fixture()
            fixture.ingestMixedBatch()
            fixture.ingestScalar("hr-in-range", "2026-04-21T08:00:00Z")
            fixture.config.execute("DELETE FROM scalar_samples")

            val job = fixture.runReplay(ReplayRequest(scope = ReplayScope.Projections, fromDate = "2026-04-21", toDate = "2026-04-21"))

            assertEquals(ReplayJobStatus.Completed, job.status)
            assertEquals(1, job.recordsReplayed)
            assertEquals("hr-in-range", fixture.config.queryString("SELECT string_agg(provider_record_id, ',') FROM scalar_samples"))
        }

    @Test
    fun replayRejectsUnknownRecordTypesAndDerivedWipe(): Unit =
        runBlocking {
            val fixture = Fixture()
            assertFailsWith<RequestValidationException> {
                fixture.replayService.create(
                    ReplayRequest(metricTypes = listOf("not_a_record_type")),
                    fixture.clock.instant(),
                )
            }
            assertFailsWith<RequestValidationException> {
                fixture.replayService.create(
                    ReplayRequest(scope = ReplayScope.Derived, wipe = true),
                    fixture.clock.instant(),
                )
            }
        }

    private inner class Fixture(
        poolSize: Int = 1,
    ) {
        val config: DatabaseConfig = PostgresTestDatabase.config().copy(maxPoolSize = poolSize)
        val database: Database = openDatabase(config)
        val clock = Clock.systemUTC()
        private val derivedRebuildExecutor = realDerivedRebuildExecutor(database)
        val ingestionService = ingestionService(database, derivedRebuildExecutor)
        val replayService =
            ReplayService(
                database = database,
                ingestionRepository = IngestionRepository(),
                mappingService = IngestionMappingService(),
                metricWriteService = metricWriteService(),
                derivedRebuildExecutor = derivedRebuildExecutor,
                pendingDerivedRebuildRepository = PendingDerivedRebuildRepository(database),
                replayJobRepository = ReplayJobRepository(database),
                projectionWipeRepository = ProjectionWipeRepository(),
                clock = clock,
            )

        suspend fun ingestDetails(
            at: String,
            vararg records: IngestionRecord,
        ) {
            ingestionService.ingestBatch(
                IngestionBatchRequest("health_connect", "watch", ingestedAt = at, sourcePayload = buildJsonObject {}, records = records.toList()),
                Instant.parse(at),
            )
        }

        suspend fun ingestMixedBatch() {
            ingestionService.ingestBatch(
                IngestionBatchRequest(
                    provider = "withings",
                    providerInstanceId = "scale-1",
                    batchExternalId = "replay-fixture-1",
                    ingestedAt = "2026-04-19T10:00:00Z",
                    sourcePayload = buildJsonObject {},
                    records =
                        listOf(
                            StepInterval(
                                providerRecordId = "steps-1",
                                startAt = "2026-04-19T08:00:00Z",
                                endAt = "2026-04-19T09:00:00Z",
                                steps = 1200,
                            ),
                            ScalarSample(
                                providerRecordId = "hr-1",
                                measuredAt = "2026-04-19T08:30:00Z",
                                metricType = "heart_rate",
                                value = 64.0,
                                context = "resting",
                            ),
                            SleepSession(
                                providerRecordId = "sleep-1",
                                startAt = "2026-04-18T22:00:00Z",
                                endAt = "2026-04-19T06:00:00Z",
                            ),
                            ActivitySummary(
                                providerRecordId = "activity-1",
                                date = "2026-04-19",
                                distanceMeters = 4200.0,
                                activeMinutes = 55,
                            ),
                        ),
                ),
                Instant.parse("2026-04-19T10:01:00Z"),
            )
        }

        suspend fun ingestScalar(
            providerRecordId: String,
            measuredAt: String,
        ) {
            ingestionService.ingestBatch(
                IngestionBatchRequest(
                    provider = "withings",
                    providerInstanceId = "scale-1",
                    ingestedAt = "2026-04-19T10:02:00Z",
                    sourcePayload = buildJsonObject {},
                    records =
                        listOf(
                            ScalarSample(
                                providerRecordId = providerRecordId,
                                measuredAt = measuredAt,
                                metricType = "heart_rate",
                                value = 65.0,
                                context = "resting",
                            ),
                        ),
                ),
                Instant.parse("2026-04-19T10:02:00Z"),
            )
        }

        suspend fun runReplay(request: ReplayRequest): ReplayJobStatusResponse {
            val start = replayService.create(request, clock.instant())
            return awaitReplay(start.jobId)
        }

        suspend fun awaitReplay(jobId: String): ReplayJobStatusResponse =
            withTimeout(60_000) {
                var job = replayService.get(jobId)
                while (!job.status.terminal) {
                    delay(100)
                    job = replayService.get(jobId)
                }
                job
            }

        fun waitingLocks(
            table: String,
            mode: String,
        ): Int = config.queryInt("SELECT COUNT(*) FROM pg_locks WHERE relation = '$table'::regclass AND mode = '$mode' AND NOT granted")
    }
}
