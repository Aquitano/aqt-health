package me.aquitano.health.api.dto

import io.ktor.openapi.*
import kotlinx.serialization.SerialName
import kotlinx.serialization.Serializable
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject
import me.aquitano.health.api.ErrorDetail
import me.aquitano.health.domain.BatchStatus

@Serializable
data class IngestionBatchRequest(
    val provider: String? = null,
    val providerInstanceId: String? = null,
    val batchExternalId: String? = null,
    @JsonSchema.Format("date-time")
    val ingestedAt: String? = null,
    val sourcePayload: JsonElement? = null,
    val records: List<IngestionRecord>? = null,
)

@Serializable
sealed class IngestionRecord {
    abstract val providerRecordId: String?
}

@Serializable
@SerialName("workout")
data class Workout(
    override val providerRecordId: String,
    @JsonSchema.Format("date-time")
    val startAt: String,
    @JsonSchema.Format("date-time")
    val endAt: String,
    val title: String,
    val activityType: String? = null,
    val notes: String? = null,
    val routineId: String? = null,
    val exercises: List<WorkoutExercise> = emptyList(),
    val details: JsonObject? = null,
) : IngestionRecord()

@Serializable
data class WorkoutExercise(
    val title: String,
    val exerciseTemplateId: String? = null,
    val supersetId: Int? = null,
    val notes: String? = null,
    val sets: List<WorkoutSet> = emptyList(),
)

internal const val MAX_WORKOUT_WEIGHT_KG = 1_000_000.0

@Serializable
data class WorkoutSet(
    val type: String,
    @JsonSchema.Minimum(-MAX_WORKOUT_WEIGHT_KG)
    @JsonSchema.Maximum(MAX_WORKOUT_WEIGHT_KG)
    val weightKg: Double? = null,
    val reps: Int? = null,
    val distanceMeters: Double? = null,
    val durationSeconds: Double? = null,
    val rpe: Double? = null,
    val customMetric: Double? = null,
)

@Serializable
@SerialName("workout_deletion")
data class WorkoutDeletion(
    override val providerRecordId: String,
    @JsonSchema.Format("date-time")
    val deletedAt: String,
) : IngestionRecord()

@Serializable
@SerialName("step_interval_deletion")
data class StepIntervalDeletion(
    override val providerRecordId: String,
    @JsonSchema.Format("date-time")
    val deletedAt: String,
) : IngestionRecord()

@Serializable
@SerialName("sleep_session_deletion")
data class SleepSessionDeletion(
    override val providerRecordId: String,
    @JsonSchema.Format("date-time")
    val deletedAt: String,
) : IngestionRecord()

@Serializable
@SerialName("blood_pressure_deletion")
data class BloodPressureDeletion(
    override val providerRecordId: String,
    @JsonSchema.Format("date-time")
    val deletedAt: String,
) : IngestionRecord()

/** Data points are matched on their ID and [dataType], so a deletion names both. */
@Serializable
@SerialName("data_point_deletion")
data class DataPointDeletion(
    override val providerRecordId: String,
    val dataType: String,
    @JsonSchema.Format("date-time")
    val deletedAt: String,
) : IngestionRecord()

/** Scalars are matched on their ID, [metricType], [context] and [segment], so a deletion names them as the sample did. */
@Serializable
@SerialName("scalar_deletion")
data class ScalarDeletion(
    override val providerRecordId: String,
    val metricType: String,
    val context: String? = null,
    val segment: String? = null,
    @JsonSchema.Format("date-time")
    val deletedAt: String,
) : IngestionRecord()

@Serializable
@SerialName("data_point")
data class DataPoint(
    override val providerRecordId: String,
    val dataType: String,
    @JsonSchema.Format("date-time")
    val startAt: String,
    @JsonSchema.Format("date-time")
    val endAt: String? = null,
    val data: JsonObject,
) : IngestionRecord()

@Serializable
@SerialName("step_interval")
data class StepInterval(
    override val providerRecordId: String? = null,
    @JsonSchema.Format("date-time")
    val startAt: String,
    @JsonSchema.Format("date-time")
    val endAt: String,
    val steps: Int,
) : IngestionRecord()

@Serializable
@SerialName("sleep_session")
data class SleepSession(
    override val providerRecordId: String? = null,
    @JsonSchema.Format("date-time")
    val startAt: String,
    @JsonSchema.Format("date-time")
    val endAt: String,
    val stages: List<SleepStage> = emptyList(),
) : IngestionRecord()

@Serializable
data class SleepStage(
    val stage: String,
    @JsonSchema.Format("date-time")
    val startAt: String,
    @JsonSchema.Format("date-time")
    val endAt: String,
)

@Serializable
@SerialName("activity_summary")
data class ActivitySummary(
    override val providerRecordId: String? = null,
    @JsonSchema.Format("date")
    val date: String,
    val distanceMeters: Double? = null,
    val activeEnergyKcal: Double? = null,
    val totalEnergyKcal: Double? = null,
    val elevationMeters: Double? = null,
    val softMinutes: Int? = null,
    val moderateMinutes: Int? = null,
    val intenseMinutes: Int? = null,
    val activeMinutes: Int? = null,
    val averageHeartRateBpm: Int? = null,
    val minHeartRateBpm: Int? = null,
    val maxHeartRateBpm: Int? = null,
) : IngestionRecord() {
    /** Every metric defaults to null, so a summary with none set equals its identity-only form. */
    fun hasAnyMetric(): Boolean = this != ActivitySummary(providerRecordId, date)
}

@Serializable
@SerialName("daily_metric")
data class DailyMetric(
    override val providerRecordId: String? = null,
    @JsonSchema.Format("date")
    val date: String,
    val metricType: String,
    val value: Double,
) : IngestionRecord()

@Serializable
@SerialName("sleep_summary")
data class SleepSummary(
    override val providerRecordId: String? = null,
    @JsonSchema.Format("date-time")
    val startAt: String,
    @JsonSchema.Format("date-time")
    val endAt: String,
    val timeInBedSeconds: Long? = null,
    val totalSleepSeconds: Long? = null,
    val lightSleepSeconds: Long? = null,
    val deepSleepSeconds: Long? = null,
    val remSleepSeconds: Long? = null,
    val sleepEfficiencyPercent: Double? = null,
    val sleepLatencySeconds: Long? = null,
    val wakeupLatencySeconds: Long? = null,
    val wakeupDurationSeconds: Long? = null,
    val wakeupCount: Int? = null,
    val wasoSeconds: Long? = null,
    val sleepScore: Int? = null,
    val remEpisodesCount: Int? = null,
    val outOfBedCount: Int? = null,
    val awakeDurationSeconds: Long? = null,
    val overnightHrvRmssd: Double? = null,
    val respiratoryRhythm: Double? = null,
    val breathingQuality: Int? = null,
    val snoringDurationSeconds: Long? = null,
    val apneaHypopneaIndex: Double? = null,
    val movementScore: Double? = null,
    val snoringEpisodeCount: Int? = null,
    val hrAverageBpm: Int? = null,
    val hrMinBpm: Int? = null,
    val hrMaxBpm: Int? = null,
    val rrAverage: Double? = null,
    val rrMin: Double? = null,
    val rrMax: Double? = null,
) : IngestionRecord() {
    /** Every metric defaults to null, so a summary with none set equals its identity-only form. */
    fun hasAnyMetric(): Boolean = this != SleepSummary(providerRecordId, startAt, endAt)
}

@Serializable
@SerialName("blood_pressure")
data class BloodPressure(
    override val providerRecordId: String? = null,
    @JsonSchema.Format("date-time")
    val measuredAt: String,
    val systolicMmhg: Int,
    val diastolicMmhg: Int,
    val heartRateBpm: Int? = null,
) : IngestionRecord()

/**
 * Every point-in-time scalar metric on the wire. [unit] is optional: when omitted it is
 * filled from the ScalarMetricRegistry descriptor, when present it must match it.
 */
@Serializable
@SerialName("scalar")
data class ScalarSample(
    override val providerRecordId: String? = null,
    @JsonSchema.Format("date-time")
    val measuredAt: String,
    val metricType: String,
    val value: Double,
    val unit: String? = null,
    val context: String? = null,
    val segment: String? = null,
) : IngestionRecord()

@Serializable
data class IngestionSummaryResponse(
    val batchId: Int,
    val status: BatchStatus,
    val duplicateBatch: Boolean,
    val recordsReceived: Int,
    val ingestionRecordsStored: Int,
    /** Created-row counts keyed by structural table kind or scalar metric_type. */
    val metricsCreated: Map<String, Int>,
    val metricsSkipped: MetricSkippedCountsResponse,
    @JsonSchema.ItemsRef(String::class)
    val affectedStepSummaryDates: List<String>,
    @JsonSchema.Description("Records left out because they failed validation. Only filled when the request sets skipInvalidRecords.")
    val rejectedRecords: List<RejectedRecordResponse> = emptyList(),
)

@Serializable
data class RejectedRecordResponse(
    @JsonSchema.Description("Position of the record in the request's records array.")
    val index: Int,
    val providerRecordId: String?,
    val details: List<ErrorDetail>,
)

@Serializable
data class MetricSkippedCountsResponse(
    val duplicates: Int,
)
