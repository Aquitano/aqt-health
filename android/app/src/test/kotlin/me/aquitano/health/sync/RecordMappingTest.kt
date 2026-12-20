package me.aquitano.health.sync

import androidx.health.connect.client.records.BloodPressureRecord
import androidx.health.connect.client.records.ExerciseSegment
import androidx.health.connect.client.records.ExerciseSessionRecord
import androidx.health.connect.client.records.RestingHeartRateRecord
import androidx.health.connect.client.records.SleepSessionRecord
import androidx.health.connect.client.records.StepsRecord
import androidx.health.connect.client.records.WeightRecord
import androidx.health.connect.client.records.metadata.Metadata
import androidx.health.connect.client.units.Mass
import androidx.health.connect.client.units.millimetersOfMercury
import java.time.Instant
import java.time.ZoneOffset
import org.junit.Assert.assertEquals
import org.junit.Test

class RecordMappingTest {
    private val start = Instant.parse("2026-12-19T17:00:00Z")
    private val metadata = Metadata.manualEntryWithId("a1b2c3d4-0000-4000-8000-00000000abcd")
    private val id = "a1b2c3d4000040008000" + "00000000abcd"

    @Test
    fun `workouts use the backup importer's ids and platform codes and keep set weight`() {
        val session =
            ExerciseSessionRecord(
                startTime = start,
                startZoneOffset = ZoneOffset.UTC,
                endTime = start.plusSeconds(3600),
                endZoneOffset = ZoneOffset.UTC,
                metadata = metadata,
                exerciseType = ExerciseSessionRecord.EXERCISE_TYPE_STRENGTH_TRAINING,
                title = "Push day",
                segments =
                    listOf(
                        ExerciseSegment(
                            startTime = start,
                            endTime = start.plusSeconds(60),
                            segmentType = ExerciseSegment.EXERCISE_SEGMENT_TYPE_BENCH_PRESS,
                            repetitions = 8,
                            weight = Mass.kilograms(75.0),
                            setIndex = 0,
                            rateOfPerceivedExertion = 8f,
                        ),
                        ExerciseSegment(start.plusSeconds(60), start.plusSeconds(180), ExerciseSegment.EXERCISE_SEGMENT_TYPE_REST),
                    ),
            )

        val workout = session.toIngestion(SyncedType.EXERCISE, "com.hevy").single() as Workout

        assertEquals("exercise-session:$id", workout.providerRecordId)
        assertEquals("2026-12-19T17:00:00.000Z", workout.startAt)
        assertEquals("health-connect:45", workout.activityType)
        assertEquals(
            listOf(WorkoutExercise("Bench press", listOf(WorkoutSet("segment", reps = 8, durationSeconds = 60.0, weightKg = 75.0, rpe = 8.0)))),
            workout.exercises,
        )
        assertEquals("health-connect:com.hevy", providerInstanceId("com.hevy"))
    }

    @Test
    fun `readings derive the same metrics with the importer's units and range checks`() {
        val weight = WeightRecord(start, ZoneOffset.UTC, Mass.kilograms(80.5), metadata)
        val resting = RestingHeartRateRecord(start, ZoneOffset.UTC, 52, metadata)
        val pressure =
            BloodPressureRecord(start, ZoneOffset.UTC, metadata, systolic = 121.6.millimetersOfMercury, diastolic = 79.4.millimetersOfMercury)
        val implausibleResting = RestingHeartRateRecord(start, ZoneOffset.UTC, 20, metadata)
        // Google's step records can be shorter than a second.
        val steps = StepsRecord(start.plusMillis(200), ZoneOffset.UTC, start.plusMillis(580), ZoneOffset.UTC, 3, metadata)
        val at = "2026-12-19T17:00:00.000Z"

        assertEquals(
            listOf("weight:$id" to "data_point", "weight:$id:metric" to "scalar"),
            weight.toIngestion(SyncedType.WEIGHT, "com.withings.wiscale2").map { it.providerRecordId to it::class.simpleName!!.snake() },
        )
        assertEquals(Scalar("weight:$id:metric", at, "weight", 80.5), weight.toIngestion(SyncedType.WEIGHT, "").last())
        assertEquals(
            Scalar("resting-heart-rate:$id:metric", at, "heart_rate", 52.0, context = "resting"),
            resting.toIngestion(SyncedType.RESTING_HEART_RATE, "").last(),
        )
        assertEquals(BloodPressure("blood-pressure:$id:metric", at, 122, 79), pressure.toIngestion(SyncedType.BLOOD_PRESSURE, "").last())
        assertEquals(1, implausibleResting.toIngestion(SyncedType.RESTING_HEART_RATE, "").size)
        assertEquals(
            StepInterval("steps:$id:metric", "2026-12-19T17:00:00.200Z", "2026-12-19T17:00:00.580Z", 3),
            steps.toIngestion(SyncedType.STEPS, "").last(),
        )
    }

    @Test
    fun `a deletion names every record the reading sent`() {
        val resting = RestingHeartRateRecord(start, ZoneOffset.UTC, 52, metadata)
        val sent = resting.toIngestion(SyncedType.RESTING_HEART_RATE, "")
        val deleted = SyncedType.RESTING_HEART_RATE.deletions(metadata.id, start)

        assertEquals(sent.map { it.providerRecordId }, deleted.map { it.providerRecordId })
        val scalar = sent.last() as Scalar
        assertEquals(ScalarDeletion(scalar.providerRecordId, scalar.metricType, scalar.context, "2026-12-19T17:00:00.000Z"), deleted.last())
        // Heart rate samples ride in the data point, so deleting it removes them.
        assertEquals(listOf("heart-rate:$id"), SyncedType.HEART_RATE.deletions(metadata.id, start).map { it.providerRecordId })
    }

    @Test
    fun `sleep stages use the backup importer's names`() {
        val sleep =
            SleepSessionRecord(
                startTime = start,
                startZoneOffset = ZoneOffset.UTC,
                endTime = start.plusSeconds(8 * 3600),
                endZoneOffset = ZoneOffset.UTC,
                metadata = metadata,
                stages =
                    listOf(
                        SleepSessionRecord.Stage(start, start.plusSeconds(1800), SleepSessionRecord.STAGE_TYPE_LIGHT),
                        SleepSessionRecord.Stage(start.plusSeconds(1800), start.plusSeconds(3600), SleepSessionRecord.STAGE_TYPE_OUT_OF_BED),
                        SleepSessionRecord.Stage(start.plusSeconds(3600), start.plusSeconds(5400), SleepSessionRecord.STAGE_TYPE_SLEEPING),
                    ),
            )

        val session = sleep.toIngestion(SyncedType.SLEEP, "").last() as SleepSession

        assertEquals("sleep-session:$id:metric", session.providerRecordId)
        assertEquals(listOf("light", "awake", "asleep"), session.stages.map { it.stage })
    }

    @Test
    fun `sleep shorter than a second is left out because the server stores whole seconds`() {
        val stages =
            listOf(
                SleepSessionRecord.Stage(start, start.plusMillis(999), SleepSessionRecord.STAGE_TYPE_AWAKE),
                SleepSessionRecord.Stage(start.plusMillis(999), start.plusSeconds(1800), SleepSessionRecord.STAGE_TYPE_DEEP),
            )
        val night = SleepSessionRecord(start, ZoneOffset.UTC, start.plusSeconds(1800), ZoneOffset.UTC, metadata = metadata, stages = stages)
        val blink = SleepSessionRecord(start, ZoneOffset.UTC, start.plusMillis(999), ZoneOffset.UTC, metadata = metadata)

        assertEquals(listOf("deep"), (night.toIngestion(SyncedType.SLEEP, "").last() as SleepSession).stages.map { it.stage })
        assertEquals(listOf(true, false), listOf(night, blink).map { it.rangeAccepted() })
    }

    private fun String.snake() = replace(Regex("([a-z])([A-Z])"), "$1_$2").lowercase()
}
