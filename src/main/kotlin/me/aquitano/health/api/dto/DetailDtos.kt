package me.aquitano.health.api.dto

import io.ktor.openapi.*
import kotlinx.serialization.Serializable
import kotlinx.serialization.json.JsonObject

@Serializable
data class WorkoutsResponse(
    val items: List<WorkoutResponse>,
    val meta: ReadResponseMeta,
)

@Serializable
data class WorkoutResponse(
    val id: Int,
    val providerRecordId: String,
    @JsonSchema.Format("date-time")
    val startAt: String,
    @JsonSchema.Format("date-time")
    val endAt: String,
    val durationSeconds: Long,
    val title: String,
    val activityType: String?,
    val notes: String?,
    val routineId: String?,
    val setCount: Int,
    val repCount: Long,
    val volumeKg: Double?,
    val exercises: List<WorkoutExercise>,
    val details: JsonObject?,
    val source: SourceMetadataResponse?,
    val alsoRecordedBy: List<SourceMetadataResponse>? = null,
    val possibleDuplicate: Boolean? = null,
)

@Serializable
data class ExerciseSummariesResponse(
    val items: List<ExerciseSummary>,
)

@Serializable
data class ExerciseSummary(
    val title: String,
    val exerciseTemplateId: String?,
    val workoutCount: Long,
    val setCount: Long,
    val repCount: Long,
    val maxWeightKg: Double?,
    val volumeKg: Double?,
    @JsonSchema.Format("date-time")
    val lastAt: String,
    val source: SourceMetadataResponse?,
)

@Serializable
data class DataPointsResponse(
    val items: List<DataPointResponse>,
    val meta: ReadResponseMeta,
)

@Serializable
data class DataPointResponse(
    val id: Int,
    val providerRecordId: String,
    val dataType: String,
    @JsonSchema.Format("date-time")
    val startAt: String,
    @JsonSchema.Format("date-time")
    val endAt: String?,
    val data: JsonObject,
    val source: SourceMetadataResponse?,
)

@Serializable
data class DataPointCatalogResponse(
    val items: List<DataPointCoverage>,
)

@Serializable
data class DataPointCoverage(
    val dataType: String,
    val source: SourceMetadataResponse,
    val count: Long,
    @JsonSchema.Format("date-time")
    val firstAt: String,
    @JsonSchema.Format("date-time")
    val lastAt: String,
)
