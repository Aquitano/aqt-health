package me.aquitano.health.sync

import kotlinx.serialization.SerialName
import kotlinx.serialization.Serializable
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonObject

// Mirrors the parts of POST /records that the app sends. The server's openapi.json has all of it.

internal val pushJson =
    Json {
        encodeDefaults = true
        explicitNulls = false
    }

/** Records of one app. They are already JSON, so the sync encodes each record once to both size and send it. */
class Push(val account: String, val records: List<String>) {
    fun body(): String =
        records.joinToString(
            ",",
            prefix = """{"source":"health_connect","account":${Json.encodeToString(account)},"records":[""",
            postfix = "]}",
        )
}

/** Replaces what the server has under [key]. Without [facts] it deletes that. */
@Serializable
data class PushedRecord(val key: String, val facts: List<Fact>) {
    fun encode(): String = pushJson.encodeToString(serializer(), this)
}

@Serializable
sealed interface Fact

@Serializable
@SerialName("sample")
data class Sample(val metric: String, val at: String, val value: Double) : Fact

@Serializable
@SerialName("interval")
data class Interval(val metric: String, val start: String, val end: String, val value: Double) : Fact

@Serializable
@SerialName("sleep")
data class Sleep(val start: String, val end: String, val data: SleepData) : Fact

@Serializable
data class SleepData(val stages: List<SleepStage>)

@Serializable
data class SleepStage(val stage: String, val start: String, val end: String)

@Serializable
@SerialName("workout")
data class Workout(val start: String, val end: String, val data: WorkoutData) : Fact

@Serializable
data class WorkoutData(
    val title: String,
    val activity: String,
    val notes: String?,
    val exercises: List<WorkoutExercise>,
    val details: JsonObject,
)

@Serializable
data class WorkoutExercise(val title: String, val sets: List<WorkoutSet>)

@Serializable
data class WorkoutSet(
    val type: String,
    val reps: Int,
    val durationSeconds: Double,
    val weightKg: Double? = null,
    val rpe: Double? = null,
)
