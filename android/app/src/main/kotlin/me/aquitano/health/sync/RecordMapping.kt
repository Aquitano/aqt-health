package me.aquitano.health.sync

import androidx.health.connect.client.permission.HealthPermission
import androidx.health.connect.client.records.BloodPressureRecord
import androidx.health.connect.client.records.BodyFatRecord
import androidx.health.connect.client.records.BoneMassRecord
import androidx.health.connect.client.records.ExerciseSessionRecord
import androidx.health.connect.client.records.HeartRateRecord
import androidx.health.connect.client.records.HeightRecord
import androidx.health.connect.client.records.OxygenSaturationRecord
import androidx.health.connect.client.records.Record
import androidx.health.connect.client.records.RespiratoryRateRecord
import androidx.health.connect.client.records.RestingHeartRateRecord
import androidx.health.connect.client.records.SleepSessionRecord
import androidx.health.connect.client.records.StepsRecord
import androidx.health.connect.client.records.Vo2MaxRecord
import androidx.health.connect.client.records.WeightRecord
import java.time.Instant
import java.time.ZoneOffset
import java.time.format.DateTimeFormatter
import kotlin.reflect.KClass
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.addJsonObject
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.put
import kotlinx.serialization.json.putJsonArray
import kotlinx.serialization.json.putJsonObject

/** The Health Connect record types the app syncs. */
enum class SyncedType(val recordType: KClass<out Record>, val label: String) {
    EXERCISE(ExerciseSessionRecord::class, "exercise session"),
    STEPS(StepsRecord::class, "steps"),
    SLEEP(SleepSessionRecord::class, "sleep session"),
    HEART_RATE(HeartRateRecord::class, "heart rate"),
    RESTING_HEART_RATE(RestingHeartRateRecord::class, "resting heart rate"),
    WEIGHT(WeightRecord::class, "weight"),
    HEIGHT(HeightRecord::class, "height"),
    BODY_FAT(BodyFatRecord::class, "body fat"),
    BONE_MASS(BoneMassRecord::class, "bone mass"),
    OXYGEN_SATURATION(OxygenSaturationRecord::class, "oxygen saturation"),
    VO2_MAX(Vo2MaxRecord::class, "vo2 max"),
    RESPIRATORY_RATE(RespiratoryRateRecord::class, "respiratory rate"),
    BLOOD_PRESSURE(BloodPressureRecord::class, "blood pressure"),
    ;

    val code: String get() = label.replace(' ', '-')

    /** The name on the screen. [label] is also part of the stored keys, so it stays as it is. */
    val title: String
        get() =
            when (this) {
                EXERCISE -> "Workouts"
                SLEEP -> "Sleep"
                VO2_MAX -> "VO2 max"
                else -> label.replaceFirstChar(Char::uppercase)
            }

    val readPermission: String get() = HealthPermission.getReadPermission(recordType)

    fun key(recordId: String) = "$code:$recordId"
}

private val isoMillis = DateTimeFormatter.ofPattern("yyyy-MM-dd'T'HH:mm:ss.SSS'Z'").withZone(ZoneOffset.UTC)

internal fun Instant.iso(): String = isoMillis.format(this)

/** The account of records that [packageName] wrote. The server ranks each writing app on its own. */
internal fun account(packageName: String) = packageName.ifBlank { "unknown" }

/** Indexed by platform ExerciseSegmentType. */
private val segmentNames =
    listOf(
        "Unknown", "Barbell shoulder press", "Bench sit up", "Biking", "Stationary biking", "Dumbbell curl left arm",
        "Dumbbell curl right arm", "Dumbbell front raise", "Dumbbell lateral raise", "Dumbbell triceps extension left arm",
        "Dumbbell triceps extension right arm", "Dumbbell triceps extension two arm", "Elliptical", "Forward twist",
        "Pilates", "Rowing machine", "Running", "Treadmill running", "Stair climbing", "Stair climbing machine",
        "Stretching", "Open water swimming", "Pool swimming", "Upper twist", "Walking", "Wheelchair", "Arm curl",
        "Back extension", "Ball slam", "Bench press", "Burpee", "Crunch", "Deadlift", "Double arm triceps extension",
        "Dumbbell row", "Front raise", "Hip thrust", "Hula hoop", "Jumping jack", "Jump rope", "Kettlebell swing",
        "Lateral raise", "Lat pull down", "Leg curl", "Leg extension", "Leg press", "Leg raise", "Lunge",
        "Mountain climber", "Plank", "Pull up", "Punch", "Shoulder press", "Single arm triceps extension", "Sit up",
        "Squat", "Freestyle swimming", "Backstroke", "Breaststroke", "Butterfly", "Mixed swimming", "Other swimming",
        "High intensity interval training", "Weightlifting", "Other workout", "Yoga", "Rest", "Pause",
    )
private const val PLATFORM_SEGMENT_REST = 66
private const val PLATFORM_SEGMENT_PAUSE = 67

private val sleepStageNames =
    mapOf(
        SleepSessionRecord.STAGE_TYPE_AWAKE to "awake",
        SleepSessionRecord.STAGE_TYPE_SLEEPING to "asleep",
        SleepSessionRecord.STAGE_TYPE_OUT_OF_BED to "awake",
        SleepSessionRecord.STAGE_TYPE_LIGHT to "light",
        SleepSessionRecord.STAGE_TYPE_DEEP to "deep",
        SleepSessionRecord.STAGE_TYPE_REM to "rem",
        SleepSessionRecord.STAGE_TYPE_AWAKE_IN_BED to "awake",
    )

/** What a record says. One without a usable value has no facts, so it also clears what the server had of it. */
internal fun Record.toPushed(type: SyncedType, packageName: String) = PushedRecord(type.key(metadata.id), facts(packageName))

private fun Record.facts(packageName: String): List<Fact> =
    when (this) {
        is ExerciseSessionRecord -> listOf(workout(packageName))
        is SleepSessionRecord -> listOf(Sleep(startTime.iso(), endTime.iso(), SleepData(stages())))
        // Phones do store zero steps, although a StepsRecord cannot be made with them in a unit test. As a fact it would
        // hide the steps that another app counted at the same time.
        is StepsRecord -> if (count == 0L) emptyList() else listOf(Interval("steps", startTime.iso(), endTime.iso(), count.toDouble()))
        // The server refuses a record with an impossible value, and one bad reading should not cost the others.
        is HeartRateRecord -> samples.filter { it.beatsPerMinute in HEART_RATES }.map { Sample("heart_rate", it.time.iso(), it.beatsPerMinute.toDouble()) }
        is RestingHeartRateRecord -> measured("resting_heart_rate", time, beatsPerMinute.toDouble())
        is WeightRecord -> measured("weight", time, weight.inKilograms)
        is HeightRecord -> measured("height", time, height.inMeters * 100)
        is BoneMassRecord -> measured("bone_mass", time, mass.inKilograms)
        is BodyFatRecord -> measured("body_fat", time, percentage.value)
        is OxygenSaturationRecord -> measured("oxygen_saturation", time, percentage.value)
        is Vo2MaxRecord -> measured("vo2_max", time, vo2MillilitersPerMinuteKilogram)
        is RespiratoryRateRecord -> measured("respiratory_rate", time, rate)
        is BloodPressureRecord ->
            measured("blood_pressure_systolic", time, systolic.inMillimetersOfMercury) +
                measured("blood_pressure_diastolic", time, diastolic.inMillimetersOfMercury)
        else -> error("${this::class.simpleName} is not a synced record type")
    }

// A measurement of zero did not happen.
private fun measured(metric: String, at: Instant, value: Double) = if (value == 0.0) emptyList() else listOf(Sample(metric, at.iso(), value))

private val HEART_RATES = 25L..250L

/**
 * Whether the record lasts, at the millisecond precision it is sent with. Health Connect allows steps and sleep
 * to end when they start, which the server refuses.
 */
internal fun Record.rangeAccepted(): Boolean =
    when (this) {
        is StepsRecord -> lasts(startTime, endTime)
        is SleepSessionRecord -> lasts(startTime, endTime)
        else -> true
    }

private fun lasts(start: Instant, end: Instant) = start.toEpochMilli() < end.toEpochMilli()

/** Names a record that [rangeAccepted] leaves out. */
internal fun Record.rangeText(): String =
    when (this) {
        is StepsRecord -> "${startTime.iso()} to ${endTime.iso()}"
        is SleepSessionRecord -> "${startTime.iso()} to ${endTime.iso()}"
        else -> ""
    }

private fun SleepSessionRecord.stages(): List<SleepStage> {
    // A single impossible stage would cost the whole night.
    val usable = stages.filter { lasts(it.startTime, it.endTime) && it.startTime >= startTime && it.endTime <= endTime }
    // Some apps record only that someone slept.
    if (usable.isEmpty()) return listOf(SleepStage("asleep", startTime.iso(), endTime.iso()))
    return usable.map { SleepStage(sleepStageNames[it.stage] ?: "unknown", it.startTime.iso(), it.endTime.iso()) }
}

private fun ExerciseSessionRecord.workout(packageName: String) =
    Workout(
        start = startTime.iso(),
        end = endTime.iso(),
        data =
            WorkoutData(
                title = title?.takeIf { it.isNotBlank() } ?: "Exercise session",
                activity = "health-connect:${platformExerciseSessionTypes[exerciseType] ?: 0}",
                notes = notes,
                exercises = exercises(),
                details = details(packageName),
            ),
    )

private fun ExerciseSessionRecord.exercises() =
    segments.mapNotNull { segment ->
        val platformType = platformExerciseSegmentTypes[segment.segmentType] ?: 0
        if (platformType == PLATFORM_SEGMENT_REST || platformType == PLATFORM_SEGMENT_PAUSE) return@mapNotNull null
        WorkoutExercise(
            title = segmentNames.getOrNull(platformType) ?: "Segment $platformType",
            sets =
                listOf(
                    WorkoutSet(
                        type = "segment",
                        reps = segment.repetitions,
                        durationSeconds = (segment.endTime.toEpochMilli() - segment.startTime.toEpochMilli()) / 1000.0,
                        weightKg = segment.weight?.inKilograms,
                        rpe = segment.rateOfPerceivedExertion?.toDouble(),
                    ),
                ),
        )
    }

/** What the server has no field for: who recorded the workout, and its segments and laps with their times. */
private fun ExerciseSessionRecord.details(packageName: String): JsonObject =
    buildJsonObject {
        put("packageName", packageName)
        put("recordingMethod", metadata.recordingMethod)
        metadata.device?.let {
            putJsonObject("device") {
                put("manufacturer", it.manufacturer)
                put("model", it.model)
            }
        }
        startZoneOffset?.let { put("startOffsetSeconds", it.totalSeconds) }
        if (segments.isNotEmpty()) {
            putJsonArray("segments") {
                segments.forEach {
                    addJsonObject {
                        put("start", it.startTime.iso())
                        put("end", it.endTime.iso())
                        put("type", platformExerciseSegmentTypes[it.segmentType] ?: 0)
                        put("setIndex", it.setIndex)
                    }
                }
            }
        }
        if (laps.isNotEmpty()) {
            putJsonArray("laps") {
                laps.forEach {
                    addJsonObject {
                        put("start", it.startTime.iso())
                        put("end", it.endTime.iso())
                        put("meters", it.length?.inMeters)
                    }
                }
            }
        }
    }
