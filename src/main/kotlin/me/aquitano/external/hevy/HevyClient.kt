package me.aquitano.external.hevy

import io.ktor.client.*
import io.ktor.client.plugins.*
import io.ktor.client.request.*
import io.ktor.client.statement.*
import io.ktor.http.*
import kotlinx.coroutines.delay
import kotlinx.serialization.SerializationException
import kotlinx.serialization.json.*
import me.aquitano.health.api.dto.*
import me.aquitano.health.application.providersync.PROVIDER_REQUEST_INTERVAL
import me.aquitano.health.application.providersync.ProviderFetchedBatch
import me.aquitano.health.domain.ProviderSyncItem
import me.aquitano.health.domain.UpstreamProviderException
import me.aquitano.health.shared.AppJson
import me.aquitano.health.shared.objOrNull
import me.aquitano.health.shared.stringOrNull
import java.time.Instant
import java.time.format.DateTimeParseException
import java.time.temporal.ChronoUnit

class HevyClient(
    private val httpClient: HttpClient,
    private val apiKey: String,
    private val apiBaseUrl: String,
) {
    fun isConfigured(): Boolean = apiKey.isNotBlank()

    suspend fun fetch(item: ProviderSyncItem): ProviderFetchedBatch {
        val pages = mutableListOf<JsonObject>()
        val events = mutableListOf<JsonObject>()
        val records = mutableListOf<IngestionRecord>()
        val changes = mutableMapOf<String, Instant>()
        val pageSize = item.pageSize?.coerceAtMost(10) ?: 10
        // Hevy uses an exclusive since cursor. Filter the overlapping second locally.
        val since = if (item.from <= Instant.EPOCH) Instant.EPOCH else item.from.minusSeconds(1).truncatedTo(ChronoUnit.SECONDS)
        val session =
            httpClient.config {
                followRedirects = false
                install(HttpRequestRetry) {
                    retryIf(maxRetries = 3) { _, response -> response.status.value == 429 || response.status.value in 500..599 }
                    exponentialDelay()
                }
            }
        session.use { client ->
            var page = 1
            do {
                val response =
                    client.get("$apiBaseUrl/v1/workouts/events") {
                        header("api-key", apiKey)
                        parameter("since", since.toString())
                        parameter("page", page)
                        parameter("pageSize", pageSize)
                    }
                if (!response.status.isSuccess()) {
                    val status = response.status.value
                    throw UpstreamProviderException(
                        code =
                            when (status) {
                                401, 403 -> "hevy_key_rejected"
                                429 -> "hevy_rate_limited"
                                else -> "hevy_upstream_failed"
                            },
                        message = "Hevy returned HTTP $status",
                        retryable = status == 429 || status >= 500,
                    )
                }
                val payload =
                    try {
                        AppJson.parseToJsonElement(response.bodyAsText()) as? JsonObject ?: invalidResponse()
                    } catch (_: SerializationException) {
                        invalidResponse()
                    }
                val pageCount = payload.int("page_count") ?: invalidResponse()
                if (payload.int("page") != page || pageCount < 0 || pageCount > 10_000) invalidResponse()
                pages += payload
                val pageEvents = payload.objects("events")
                if (page < pageCount && pageEvents.isEmpty()) invalidResponse()
                for (event in pageEvents) {
                    val deleted = event.stringOrNull("type") == "deleted"
                    val data =
                        when (event.stringOrNull("type")) {
                            "updated" -> event.objOrNull("workout") ?: invalidResponse()
                            "deleted" -> event
                            else -> invalidResponse()
                        }
                    val changed = data.timestamp(if (deleted) "deleted_at" else "updated_at")
                    if (changed < item.from || changed >= item.to) continue
                    val id = data.required("id")
                    // The first event in the requested window is the newest, even across pages.
                    if (changes.putIfAbsent(id, changed) != null) continue
                    events += event
                    records += if (deleted) WorkoutDeletion(id, changed.toString()) else data.workout(id)
                }
                if (page >= pageCount) break
                page++
                delay(PROVIDER_REQUEST_INTERVAL.toMillis())
            } while (true)
        }
        return ProviderFetchedBatch(JsonArray(pages), events, records, changesByRecordId = changes)
    }

    private fun JsonObject.workout(id: String): Workout =
        Workout(
            providerRecordId = id,
            startAt = timestamp("start_time").toString(),
            endAt = timestamp("end_time").toString(),
            title = stringOrNull("title")?.takeIf { it.isNotBlank() } ?: "Workout",
            notes = stringOrNull("description"),
            routineId = stringOrNull("routine_id"),
            exercises =
                objects("exercises").sortedBy { it.int("index") }.map { exercise ->
                    WorkoutExercise(
                        title = exercise.required("title"),
                        exerciseTemplateId = exercise.stringOrNull("exercise_template_id"),
                        supersetId = exercise.int("superset_id") ?: exercise.int("supersets_id"),
                        notes = exercise.stringOrNull("notes"),
                        sets = exercise.objects("sets").sortedBy { it.int("index") }.map { it.workoutSet() },
                    )
                },
        )

    private fun JsonObject.workoutSet(): WorkoutSet =
        WorkoutSet(
            type = required("type"),
            weightKg = number("weight_kg"),
            reps = int("reps"),
            distanceMeters = number("distance_meters"),
            durationSeconds = number("duration_seconds"),
            rpe = number("rpe"),
            customMetric = number("custom_metric"),
        )

    private fun JsonObject.timestamp(key: String): Instant =
        try {
            Instant.parse(required(key))
        } catch (_: DateTimeParseException) {
            invalidResponse()
        }

    private fun JsonObject.required(key: String): String = stringOrNull(key)?.takeIf { it.isNotBlank() } ?: invalidResponse()

    private fun JsonObject.objects(key: String): List<JsonObject> = (this[key] as? JsonArray)?.map { it as? JsonObject ?: invalidResponse() } ?: invalidResponse()

    private fun JsonObject.int(key: String): Int? = this[key]?.takeUnless { it is JsonNull }?.let { (it as? JsonPrimitive)?.intOrNull ?: invalidResponse() }

    private fun JsonObject.number(key: String): Double? =
        this[key]?.takeUnless { it is JsonNull }?.let {
            (it as? JsonPrimitive)?.doubleOrNull?.takeIf(Double::isFinite) ?: invalidResponse()
        }

    private fun invalidResponse(): Nothing = throw UpstreamProviderException("hevy_invalid_response", "Hevy returned an invalid workout page")
}
