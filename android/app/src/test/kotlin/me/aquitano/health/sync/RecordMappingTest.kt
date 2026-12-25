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

    @Test
    fun `workouts keep platform codes, set weight and effort and leave out rests`() {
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

        val record = session.toPushed(SyncedType.EXERCISE, "com.hevy")
        val workout = record.facts.single() as Workout

        assertEquals("exercise-session:a1b2c3d4-0000-4000-8000-00000000abcd", record.key)
        assertEquals("2026-12-19T17:00:00.000Z", workout.start)
        assertEquals("health-connect:45", workout.data.activity)
        assertEquals(
            listOf(WorkoutExercise("Bench press", listOf(WorkoutSet("segment", reps = 8, durationSeconds = 60.0, weightKg = 75.0, rpe = 8.0)))),
            workout.data.exercises,
        )
    }

    @Test
    fun `readings become facts in the units of the server`() {
        val at = "2026-12-19T17:00:00.000Z"
        val weight = WeightRecord(start, ZoneOffset.UTC, Mass.kilograms(80.5), metadata)
        assertEquals(listOf(Sample("weight", at, 80.5)), weight.toPushed(SyncedType.WEIGHT, "").facts)
        val resting = RestingHeartRateRecord(start, ZoneOffset.UTC, 52, metadata)
        assertEquals(listOf(Sample("resting_heart_rate", at, 52.0)), resting.toPushed(SyncedType.RESTING_HEART_RATE, "").facts)
        val pressure = BloodPressureRecord(start, ZoneOffset.UTC, metadata, systolic = 121.0.millimetersOfMercury, diastolic = 79.0.millimetersOfMercury)
        assertEquals(
            listOf(Sample("blood_pressure_systolic", at, 121.0), Sample("blood_pressure_diastolic", at, 79.0)),
            pressure.toPushed(SyncedType.BLOOD_PRESSURE, "").facts,
        )
        // Google's step records can be shorter than a second.
        val steps = StepsRecord(start.plusMillis(200), ZoneOffset.UTC, start.plusMillis(580), ZoneOffset.UTC, 3, metadata)
        assertEquals(listOf(Interval("steps", "2026-12-19T17:00:00.200Z", "2026-12-19T17:00:00.580Z", 3.0)), steps.toPushed(SyncedType.STEPS, "").facts)
    }

    @Test
    fun `a night keeps the stages the server takes, and one without any counts as asleep`() {
        val end = start.plusSeconds(8 * 3600)
        fun night(vararg stages: SleepSessionRecord.Stage) =
            (SleepSessionRecord(start, ZoneOffset.UTC, end, ZoneOffset.UTC, metadata, stages = stages.toList()).toPushed(SyncedType.SLEEP, "").facts.single() as Sleep).data.stages
        val deep = SleepSessionRecord.Stage(start, start.plusSeconds(3600), SleepSessionRecord.STAGE_TYPE_DEEP)
        val instant = SleepSessionRecord.Stage(start.plusSeconds(3600), start.plusSeconds(3600).plusNanos(1000), SleepSessionRecord.STAGE_TYPE_REM)

        assertEquals(listOf(SleepStage("deep", "2026-12-19T17:00:00.000Z", "2026-12-19T18:00:00.000Z")), night(deep, instant))
        assertEquals(listOf(SleepStage("asleep", "2026-12-19T17:00:00.000Z", "2026-12-20T01:00:00.000Z")), night())
    }
}
