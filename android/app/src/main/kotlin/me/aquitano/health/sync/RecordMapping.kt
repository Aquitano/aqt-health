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
import kotlin.math.roundToInt
import kotlin.reflect.KClass
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonObjectBuilder
import kotlinx.serialization.json.addJsonObject
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.put
import kotlinx.serialization.json.putJsonArray
import kotlinx.serialization.json.putJsonObject

/**
 * The Health Connect record types the app syncs. [dataType] matches the table names the CLI derives
 * from a Health Connect backup, so a backup import and a live sync write the same provider record IDs.
 */
enum class SyncedType(val recordType: KClass<out Record>, val dataType: String, private val metric: ScalarMetric? = null) {
    EXERCISE(ExerciseSessionRecord::class, "exercise-session"),
    STEPS(StepsRecord::class, "steps"),
    SLEEP(SleepSessionRecord::class, "sleep-session"),
    HEART_RATE(HeartRateRecord::class, "heart-rate"),
    RESTING_HEART_RATE(RestingHeartRateRecord::class, "resting-heart-rate", ScalarMetric("heart_rate", context = "resting")),
    WEIGHT(WeightRecord::class, "weight", ScalarMetric("weight")),
    HEIGHT(HeightRecord::class, "height", ScalarMetric("height")),
    BODY_FAT(BodyFatRecord::class, "body-fat", ScalarMetric("body_fat")),
    BONE_MASS(BoneMassRecord::class, "bone-mass", ScalarMetric("bone_mass")),
    OXYGEN_SATURATION(OxygenSaturationRecord::class, "oxygen-saturation", ScalarMetric("oxygen_saturation")),
    VO2_MAX(Vo2MaxRecord::class, "vo2-max", ScalarMetric("vo2_max")),
    RESPIRATORY_RATE(RespiratoryRateRecord::class, "respiratory-rate", ScalarMetric("respiratory_rate")),
    BLOOD_PRESSURE(BloodPressureRecord::class, "blood-pressure"),
    ;

    val readPermission: String get() = HealthPermission.getReadPermission(recordType)

    val label: String get() = dataType.replace('-', ' ')

    fun providerRecordId(recordId: String) = "$dataType:${backupUuid(recordId)}"

    internal fun scalar(metricId: String, measuredAt: String, value: Double) =
        Scalar(metricId, measuredAt, checkNotNull(metric).type, value, metric.context)

    /** Deletes what [toIngestion] sent for a record: a workout, or the data point and the record derived from it. */
    fun deletions(recordId: String, deletedAt: Instant): List<IngestionRecord> {
        val id = providerRecordId(recordId)
        val at = deletedAt.iso()
        if (this == EXERCISE) return listOf(WorkoutDeletion(id, at))
        val metricId = "$id:metric"
        val derived =
            when (this) {
                STEPS -> StepIntervalDeletion(metricId, at)
                SLEEP -> SleepSessionDeletion(metricId, at)
                BLOOD_PRESSURE -> BloodPressureDeletion(metricId, at)
                else -> metric?.let { ScalarDeletion(metricId, it.type, it.context, at) }
            }
        return listOfNotNull(DataPointDeletion(id, dataType, at), derived)
    }
}

/** The server metric a reading becomes. A deletion has to name it the same way. */
data class ScalarMetric(val type: String, val context: String? = null)

/** A backup stores the UUID as 16 big-endian bytes, which the CLI writes as lowercase hex. */
internal fun backupUuid(recordId: String) = recordId.replace("-", "").lowercase()

private val isoMillis = DateTimeFormatter.ofPattern("yyyy-MM-dd'T'HH:mm:ss.SSS'Z'").withZone(ZoneOffset.UTC)

/** Formats like JavaScript's toISOString, as the CLI does, so both importers send identical timestamps. */
internal fun Instant.iso(): String = isoMillis.format(this)

/** Provider account for records written by [packageName], as the backup importer names it. */
internal fun providerInstanceId(packageName: String) =
    if (packageName.isBlank()) "health-connect-export" else "health-connect:$packageName"

/** Indexed by platform ExerciseSegmentType, matching the CLI's backup importer. */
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

/**
 * Maps one Health Connect record to its source record and the derived records the server projects,
 * with the same IDs, units and range checks as the CLI's backup importer.
 */
internal fun Record.toIngestion(type: SyncedType, packageName: String): List<IngestionRecord> {
    val id = type.providerRecordId(metadata.id)
    val metricId = "$id:metric"
    val span = span()
    val data = details(packageName, span)
    if (this is ExerciseSessionRecord) {
        return listOf(
            Workout(
                providerRecordId = id,
                startAt = startTime.iso(),
                endAt = endTime.iso(),
                title = title?.takeIf { it.isNotBlank() } ?: "Exercise session",
                activityType = "health-connect:${platformExerciseSessionTypes[exerciseType] ?: 0}",
                notes = notes,
                exercises = exercises(),
                details = data,
            ),
        )
    }
    val startAt = span.start.iso()
    val endAt = span.end?.iso()
    val scalar = { value: Double -> type.scalar(metricId, startAt, value) }
    val derived: IngestionRecord? =
        when (this) {
            is WeightRecord -> weight.inGrams.takeIf { it > 0 }?.let { scalar(it / 1000) }
            is HeightRecord -> height.inMeters.takeIf { it > 0 }?.let { scalar(it * 100) }
            is BoneMassRecord -> mass.inGrams.takeIf { it > 0 }?.let { scalar(it / 1000) }
            is BodyFatRecord -> percentage.value.takeIf { it in 0.0..100.0 }?.let { scalar(it) }
            is OxygenSaturationRecord -> percentage.value.takeIf { it in 0.0..100.0 }?.let { scalar(it) }
            is Vo2MaxRecord -> vo2MillilitersPerMinuteKilogram.takeIf { it > 0 }?.let { scalar(it) }
            is RespiratoryRateRecord -> rate.takeIf { it in 5.0..80.0 }?.let { scalar(it) }
            is RestingHeartRateRecord -> beatsPerMinute.takeIf { it in 25L..250L }?.let { scalar(it.toDouble()) }
            is BloodPressureRecord -> bloodPressure(metricId, startAt)
            is StepsRecord -> if (count == 0L) StepIntervalDeletion(metricId, startAt) else StepInterval(metricId, startAt, endTime.iso(), count)
            is SleepSessionRecord -> sleepSession(metricId)
            else -> null
        }
    return listOfNotNull(DataPoint(id, type.dataType, startAt, endAt, data), derived)
}

/** When a record happened. [end] is null for a reading at one instant. */
/**
 * Whether the server takes this record's time range, compared at the millisecond precision it is sent with.
 * Health Connect allows a record to end when it starts, which the server refuses for a step interval,
 * and a sleep session shorter than the whole second the server needs.
 */
internal fun Record.rangeAccepted(): Boolean =
    when (this) {
        is StepsRecord -> startTime.toEpochMilli() < endTime.toEpochMilli()
        is SleepSessionRecord -> lastsASecond(startTime, endTime)
        else -> true
    }

// The server stores sleep durations in whole seconds and refuses zero.
private fun lastsASecond(start: Instant, end: Instant) = end.toEpochMilli() - start.toEpochMilli() >= 1000

internal fun Record.rangeText(): String = span().let { "${it.start.iso()} to ${it.end?.iso()}" }

private class Span(val start: Instant, val end: Instant?, val startOffset: ZoneOffset?, val endOffset: ZoneOffset?)

// The client's IntervalRecord and InstantaneousRecord interfaces are internal, so each type is listed.
private fun Record.span(): Span =
    when (this) {
        is ExerciseSessionRecord -> Span(startTime, endTime, startZoneOffset, endZoneOffset)
        is StepsRecord -> Span(startTime, endTime, startZoneOffset, endZoneOffset)
        is SleepSessionRecord -> Span(startTime, endTime, startZoneOffset, endZoneOffset)
        is HeartRateRecord -> Span(startTime, endTime, startZoneOffset, endZoneOffset)
        is RestingHeartRateRecord -> Span(time, null, zoneOffset, null)
        is WeightRecord -> Span(time, null, zoneOffset, null)
        is HeightRecord -> Span(time, null, zoneOffset, null)
        is BodyFatRecord -> Span(time, null, zoneOffset, null)
        is BoneMassRecord -> Span(time, null, zoneOffset, null)
        is OxygenSaturationRecord -> Span(time, null, zoneOffset, null)
        is Vo2MaxRecord -> Span(time, null, zoneOffset, null)
        is RespiratoryRateRecord -> Span(time, null, zoneOffset, null)
        is BloodPressureRecord -> Span(time, null, zoneOffset, null)
        else -> error("${this::class.simpleName} is not a synced record type")
    }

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

private fun BloodPressureRecord.bloodPressure(metricId: String, measuredAt: String): BloodPressure? {
    val systolic = systolic.inMillimetersOfMercury.roundToInt()
    val diastolic = diastolic.inMillimetersOfMercury.roundToInt()
    val plausible = systolic in 60..300 && diastolic in 30..200 && systolic > diastolic
    return if (plausible) BloodPressure(metricId, measuredAt, systolic, diastolic) else null
}

// The server refuses the whole session for one stage shorter than a second, so keep the session without it.
private fun SleepSessionRecord.sleepSession(metricId: String) =
    SleepSession(
        providerRecordId = metricId,
        startAt = startTime.iso(),
        endAt = endTime.iso(),
        stages =
            stages
                .filter { lastsASecond(it.startTime, it.endTime) }
                .map { SleepStage(sleepStageNames[it.stage] ?: "unknown", it.startTime.iso(), it.endTime.iso()) },
    )

/** The record's fields under the column names of a Health Connect backup, for the server's raw data point. */
private fun Record.details(packageName: String, span: Span): JsonObject =
    buildJsonObject {
        put("uuid", backupUuid(metadata.id))
        put("package_name", packageName)
        put("last_modified_time", metadata.lastModifiedTime.toEpochMilli())
        put("client_record_id", metadata.clientRecordId)
        put("client_record_version", metadata.clientRecordVersion)
        put("recording_method", metadata.recordingMethod)
        metadata.device?.let {
            putJsonObject("device") {
                put("manufacturer", it.manufacturer)
                put("model", it.model)
                put("device_type", it.type)
            }
        }
        if (span.end == null) {
            put("time", span.start.toEpochMilli())
            put("zone_offset", span.startOffset?.totalSeconds)
        } else {
            put("start_time", span.start.toEpochMilli())
            put("end_time", span.end.toEpochMilli())
            put("start_zone_offset", span.startOffset?.totalSeconds)
            put("end_zone_offset", span.endOffset?.totalSeconds)
        }
        values(this@details)
    }

private fun JsonObjectBuilder.values(record: Record) {
    when (record) {
        is ExerciseSessionRecord -> {
            put("exercise_type", platformExerciseSessionTypes[record.exerciseType] ?: 0)
            put("title", record.title)
            put("notes", record.notes)
            putJsonArray("exercise_segments_table") {
                record.segments.forEach {
                    addJsonObject {
                        put("segment_start_time", it.startTime.toEpochMilli())
                        put("segment_end_time", it.endTime.toEpochMilli())
                        put("segment_type", platformExerciseSegmentTypes[it.segmentType] ?: 0)
                        put("repetitions_count", it.repetitions)
                        put("weight_grams", it.weight?.inGrams)
                        put("set_index", it.setIndex)
                        put("rate_of_perceived_exertion", it.rateOfPerceivedExertion)
                    }
                }
            }
            putJsonArray("exercise_laps_table") {
                record.laps.forEach {
                    addJsonObject {
                        put("lap_start_time", it.startTime.toEpochMilli())
                        put("lap_end_time", it.endTime.toEpochMilli())
                        put("length", it.length?.inMeters)
                    }
                }
            }
        }
        is StepsRecord -> put("count", record.count)
        is SleepSessionRecord -> {
            put("title", record.title)
            put("notes", record.notes)
            putJsonArray("sleep_stages_table") {
                record.stages.forEach {
                    addJsonObject {
                        put("stage_start_time", it.startTime.toEpochMilli())
                        put("stage_end_time", it.endTime.toEpochMilli())
                        put("stage_type", it.stage)
                    }
                }
            }
        }
        is HeartRateRecord ->
            putJsonArray("heart_rate_record_series_table") {
                record.samples.forEach {
                    addJsonObject {
                        put("beats_per_minute", it.beatsPerMinute)
                        put("epoch_millis", it.time.toEpochMilli())
                    }
                }
            }
        is RestingHeartRateRecord -> put("beats_per_minute", record.beatsPerMinute)
        is WeightRecord -> put("weight", record.weight.inGrams)
        is HeightRecord -> put("height", record.height.inMeters)
        is BodyFatRecord -> put("percentage", record.percentage.value)
        is BoneMassRecord -> put("mass", record.mass.inGrams)
        is OxygenSaturationRecord -> put("percentage", record.percentage.value)
        is Vo2MaxRecord -> {
            put("vo2_milliliters_per_minute_kilogram", record.vo2MillilitersPerMinuteKilogram)
            put("measurement_method", record.measurementMethod)
        }
        is RespiratoryRateRecord -> put("rate", record.rate)
        is BloodPressureRecord -> {
            put("systolic", record.systolic.inMillimetersOfMercury)
            put("diastolic", record.diastolic.inMillimetersOfMercury)
            put("body_position", record.bodyPosition)
            put("measurement_location", record.measurementLocation)
        }
    }
}
