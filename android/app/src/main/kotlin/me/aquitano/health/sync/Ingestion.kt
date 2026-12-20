package me.aquitano.health.sync

import kotlinx.serialization.SerialName
import kotlinx.serialization.Serializable
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonObject

// Mirrors the records of POST /api/v2/ingestion/batches in the server's IngestionDtos.kt that the app sends.

internal val ingestionJson =
    Json {
        encodeDefaults = true
        explicitNulls = false
    }

@Serializable
data class BatchHeader(
    val providerInstanceId: String,
    val batchExternalId: String,
    val ingestedAt: String,
    val sourcePayload: JsonObject,
    val provider: String = "health_connect",
)

/** A batch whose records are already JSON, so the sync encodes each record once to both size and send it. */
class IngestionBatch(val header: BatchHeader, val records: List<String>) {
    fun body(): String =
        buildString {
            append(ingestionJson.encodeToString(BatchHeader.serializer(), header).dropLast(1))
            append(",\"records\":[")
            records.joinTo(this, ",")
            append("]}")
        }
}

internal fun IngestionRecord.encode(): String = ingestionJson.encodeToString(IngestionRecord.serializer(), this)

@Serializable
sealed interface IngestionRecord {
    val providerRecordId: String
}

@Serializable
@SerialName("workout")
data class Workout(
    override val providerRecordId: String,
    val startAt: String,
    val endAt: String,
    val title: String,
    val activityType: String,
    val notes: String?,
    val exercises: List<WorkoutExercise>,
    val details: JsonObject,
) : IngestionRecord

@Serializable
data class WorkoutExercise(
    val title: String,
    val sets: List<WorkoutSet>,
)

@Serializable
data class WorkoutSet(
    val type: String,
    val reps: Int,
    val durationSeconds: Double,
    val weightKg: Double? = null,
    val rpe: Double? = null,
)

@Serializable
@SerialName("workout_deletion")
data class WorkoutDeletion(
    override val providerRecordId: String,
    val deletedAt: String,
) : IngestionRecord

@Serializable
@SerialName("sleep_session_deletion")
data class SleepSessionDeletion(
    override val providerRecordId: String,
    val deletedAt: String,
) : IngestionRecord

@Serializable
@SerialName("blood_pressure_deletion")
data class BloodPressureDeletion(
    override val providerRecordId: String,
    val deletedAt: String,
) : IngestionRecord

@Serializable
@SerialName("data_point_deletion")
data class DataPointDeletion(
    override val providerRecordId: String,
    val dataType: String,
    val deletedAt: String,
) : IngestionRecord

@Serializable
@SerialName("scalar_deletion")
data class ScalarDeletion(
    override val providerRecordId: String,
    val metricType: String,
    val context: String? = null,
    val deletedAt: String,
) : IngestionRecord

@Serializable
@SerialName("step_interval")
data class StepInterval(
    override val providerRecordId: String,
    val startAt: String,
    val endAt: String,
    val steps: Long,
) : IngestionRecord

@Serializable
@SerialName("step_interval_deletion")
data class StepIntervalDeletion(
    override val providerRecordId: String,
    val deletedAt: String,
) : IngestionRecord

@Serializable
@SerialName("sleep_session")
data class SleepSession(
    override val providerRecordId: String,
    val startAt: String,
    val endAt: String,
    val stages: List<SleepStage>,
) : IngestionRecord

@Serializable
data class SleepStage(
    val stage: String,
    val startAt: String,
    val endAt: String,
)

@Serializable
@SerialName("data_point")
data class DataPoint(
    override val providerRecordId: String,
    val dataType: String,
    val startAt: String,
    val endAt: String?,
    val data: JsonObject,
) : IngestionRecord

@Serializable
@SerialName("scalar")
data class Scalar(
    override val providerRecordId: String,
    val measuredAt: String,
    val metricType: String,
    val value: Double,
    val context: String? = null,
) : IngestionRecord

@Serializable
@SerialName("blood_pressure")
data class BloodPressure(
    override val providerRecordId: String,
    val measuredAt: String,
    val systolicMmhg: Int,
    val diastolicMmhg: Int,
) : IngestionRecord
