package me.aquitano.health.application

import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonObject
import me.aquitano.health.api.dto.DataPoint
import me.aquitano.health.api.dto.Workout
import me.aquitano.health.api.dto.WorkoutDeletion
import me.aquitano.health.domain.DetailedRecord
import me.aquitano.health.domain.RecordTypes
import me.aquitano.health.domain.ScalarMetricRegistry
import me.aquitano.health.domain.ScalarMetricTypes
import me.aquitano.health.domain.ScalarSampleRecord
import me.aquitano.health.domain.ScalarValue
import me.aquitano.health.domain.ValidationIssue
import me.aquitano.health.domain.ValidationIssueCodes
import me.aquitano.health.shared.doubleOrNull
import me.aquitano.health.shared.longOrNull
import java.time.Instant

internal fun mapWorkout(
    field: String,
    dto: Workout,
    issues: MutableList<ValidationIssue>,
): DetailedRecord? {
    requiredNonBlank(dto.providerRecordId, "$field.providerRecordId", issues)
    requiredNonBlank(dto.title, "$field.title", issues)
    val start = parseInstant(dto.startAt, "$field.startAt", issues)
    val end = parseInstant(dto.endAt, "$field.endAt", issues)
    if (start != null && end != null && end < start) {
        issues.add(ValidationIssue("$field.startAt", ValidationIssueCodes.InvalidRange, "must be on or before endAt"))
    }
    dto.exercises.forEachIndexed { index, exercise ->
        val path = "$field.exercises[$index]"
        requiredNonBlank(exercise.title, "$path.title", issues)
        exercise.sets.forEachIndexed { setIndex, set ->
            val setPath = "$path.sets[$setIndex]"
            requiredNonBlank(set.type, "$setPath.type", issues)
            validateNonNegative(set.reps, "$setPath.reps", issues)
            validateNonNegative(set.distanceMeters, "$setPath.distanceMeters", issues)
            validateNonNegative(set.durationSeconds, "$setPath.durationSeconds", issues)
            if (set.rpe != null && set.rpe !in 0.0..10.0) {
                issues.add(ValidationIssue("$setPath.rpe", ValidationIssueCodes.OutOfRange, "must be between 0 and 10"))
            }
        }
    }
    if (start == null || end == null) return null
    return DetailedRecord(dto.providerRecordId, RecordTypes.WORKOUT, start, end, RecordTypes.WORKOUT)
}

internal fun mapWorkoutDeletion(
    field: String,
    dto: WorkoutDeletion,
    issues: MutableList<ValidationIssue>,
): DetailedRecord? {
    requiredNonBlank(dto.providerRecordId, "$field.providerRecordId", issues)
    val deletedAt = parseInstant(dto.deletedAt, "$field.deletedAt", issues) ?: return null
    // Sharing the workout's identity prevents replay of an old day from restoring a deleted workout.
    return DetailedRecord(dto.providerRecordId, RecordTypes.WORKOUT, deletedAt, null, RecordTypes.WORKOUT, deleted = true)
}

internal fun mapDataPoint(
    field: String,
    dto: DataPoint,
    issues: MutableList<ValidationIssue>,
): DetailedRecord? {
    requiredNonBlank(dto.providerRecordId, "$field.providerRecordId", issues)
    requiredNonBlank(dto.dataType, "$field.dataType", issues)
    val start = parseInstant(dto.startAt, "$field.startAt", issues) ?: return null
    val end = dto.endAt?.let { parseInstant(it, "$field.endAt", issues) }
    if (end != null && end < start) {
        issues.add(ValidationIssue("$field.endAt", ValidationIssueCodes.InvalidRange, "must be on or after startAt"))
    }
    return DetailedRecord(dto.providerRecordId, RecordTypes.DATA_POINT, start, end, dto.dataType, samples = dto.heartRateSamples())
}

private fun DataPoint.heartRateSamples(): List<ScalarSampleRecord> {
    if (dataType != "heart-rate") return emptyList()
    val series = data["heart_rate_record_series_table"] as? JsonArray ?: return emptyList()
    val heartRate = checkNotNull(ScalarMetricRegistry.find(ScalarMetricTypes.HEART_RATE))
    val readings = linkedMapOf<Long, Double>()
    for (sample in series) {
        if (sample !is JsonObject) continue
        val at = sample.longOrNull("epoch_millis") ?: continue
        val bpm = sample.doubleOrNull("beats_per_minute") ?: continue
        if (heartRate.valueIsValid(bpm)) readings[at] = bpm
    }
    return readings.map { (at, bpm) ->
        ScalarSampleRecord("$providerRecordId:$at", Instant.ofEpochMilli(at), ScalarValue(heartRate.metricType, bpm, "unknown"))
    }
}
