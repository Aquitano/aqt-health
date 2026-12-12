package me.aquitano.external.google

import io.ktor.client.*
import io.ktor.client.request.*
import io.ktor.client.statement.*
import io.ktor.http.*
import kotlinx.coroutines.delay
import kotlinx.serialization.SerializationException
import kotlinx.serialization.json.*
import me.aquitano.health.application.providersync.PROVIDER_REQUEST_INTERVAL
import me.aquitano.health.shared.AppJson
import me.aquitano.health.shared.objOrNull
import me.aquitano.health.shared.stringOrNull
import java.time.Instant
import java.time.format.DateTimeParseException

/** The generated v4 client lacks several beta payloads. Keep these and list-only points as provider JSON. */
class GoogleHealthDataClient(
    private val generated: GoogleHealthClient,
    private val httpClient: HttpClient,
    private val apiBaseUrl: String,
) : GoogleHealthClient by generated {
    override suspend fun fetchDataPoints(
        accessToken: String,
        dataType: GoogleHealthDataType,
        from: Instant,
        to: Instant,
        pageSize: Int,
    ): GoogleHealthFetchResult {
        if (dataType.endpoint == GoogleHealthEndpoint.Reconcile) {
            return generated.fetchDataPoints(accessToken, dataType, from, to, pageSize)
        }
        if (dataType.endpoint == GoogleHealthEndpoint.ExerciseTcx) {
            val workouts = generated.fetchDataPoints(accessToken, GoogleHealthDataType.Exercise, from, to, pageSize)
            return fetchTracks(accessToken, workouts.dataPoints)
        }
        val account = dataType.endpoint == GoogleHealthEndpoint.Account
        val devices = dataType == GoogleHealthDataType.PairedDevices
        val version = if (dataType.endpoint == GoogleHealthEndpoint.List) "v4" else "v4beta"
        val operation = if (dataType.endpoint == GoogleHealthEndpoint.BetaReconcile) "dataPoints:reconcile" else "dataPoints"
        val path = if (account) "v4/users/me/${dataType.field}" else "$version/users/me/dataTypes/${dataType.code}/$operation"
        val url = "${apiBaseUrl.trimEnd('/')}/$path"
        val pages = mutableListOf<GoogleHealthPage>()
        val points = mutableListOf<JsonObject>()
        val seen = hashSetOf<String>()
        val filter = if (account) null else dataType.filter(from, to)
        var token: String? = null
        do {
            if (pages.size >= MAX_GOOGLE_HEALTH_PAGES) {
                throw GoogleHealthHttpException("google_health_page_limit_exceeded", "Google Health ${dataType.code} exceeded the page limit")
            }
            val response =
                httpClient.get(url) {
                    bearerAuth(accessToken)
                    if (filter != null) {
                        parameter("filter", filter)
                        parameter("dataSourceFamily", "users/me/dataSourceFamilies/all-sources")
                    }
                    if (!account || devices) parameter("pageSize", pageSize)
                    token?.let { parameter("pageToken", it) }
                }
            if (dataType == GoogleHealthDataType.IrnProfile && response.status == HttpStatusCode.NotFound) break
            response.checkStatus(dataType)
            val payload =
                try {
                    AppJson.parseToJsonElement(response.bodyAsText()) as? JsonObject ?: invalidResponse()
                } catch (_: SerializationException) {
                    invalidResponse()
                }
            pages += GoogleHealthPage(pages.size, payload)
            if (account && !devices) {
                points += payload
                break
            }
            val data = payload[if (devices) "pairedDevices" else "dataPoints"] ?: JsonArray(emptyList())
            for (element in data as? JsonArray ?: invalidResponse()) {
                val point = element as? JsonObject ?: invalidResponse()
                // ECG accepts only a lower bound. Keep the requested end exclusive locally.
                if (dataType != GoogleHealthDataType.Electrocardiogram || point.ecgStart() < to) points += point
            }
            token = payload.stringOrNull("nextPageToken")?.takeIf { it.isNotBlank() }
            if (token != null && !seen.add(token)) {
                throw GoogleHealthHttpException("google_health_pagination_loop", "Google Health ${dataType.code} repeated a page token")
            }
        } while (token != null)
        val records = if (devices) listOf(buildJsonObject { put("pairedDevices", JsonArray(points)) }) else points
        return GoogleHealthFetchResult(dataType, pages, records)
    }

    private suspend fun fetchTracks(
        accessToken: String,
        workouts: List<JsonObject>,
    ): GoogleHealthFetchResult {
        val type = GoogleHealthDataType.ExerciseTcx
        val tracks = mutableListOf<JsonObject>()
        for (workout in workouts) {
            val exercise = workout.objOrNull("exercise") ?: continue
            if (exercise
                    .objOrNull("exerciseMetadata")
                    ?.get("hasGps")
                    ?.jsonPrimitive
                    ?.booleanOrNull != true
            ) {
                continue
            }
            val name = workout.stringOrNull("dataPointName") ?: workout.stringOrNull("name") ?: invalidResponse()
            val id = name.substringAfterLast('/').toLongOrNull() ?: invalidResponse()
            delay(PROVIDER_REQUEST_INTERVAL.toMillis())
            val response =
                httpClient.get("${apiBaseUrl.trimEnd('/')}/v4/users/me/dataTypes/exercise/dataPoints/$id:exportExerciseTcx") {
                    bearerAuth(accessToken)
                    parameter("alt", "media")
                }
            response.checkStatus(type)
            val tcx = response.bodyAsText()
            if (!tcx.contains("TrainingCenterDatabase")) invalidResponse()
            tracks +=
                buildJsonObject {
                    put("dataPointName", name)
                    putJsonObject(type.field) {
                        put("interval", exercise.objOrNull("interval") ?: invalidResponse())
                        exercise["updateTime"]?.let { put("updateTime", it) }
                        put("tcx", tcx)
                    }
                }
        }
        return GoogleHealthFetchResult(type, tracks.mapIndexed(::GoogleHealthPage), tracks)
    }

    private fun HttpResponse.checkStatus(dataType: GoogleHealthDataType) {
        if (status == HttpStatusCode.Unauthorized) {
            throw GoogleHealthUnauthorizedException("Google Health access token is unauthorized")
        }
        if (!status.isSuccess()) {
            throw GoogleHealthHttpException("google_health_upstream_failed", "Google Health ${dataType.code} returned HTTP ${status.value}")
        }
    }

    private fun JsonObject.ecgStart(): Instant {
        val start = objOrNull("electrocardiogram")?.objOrNull("interval")?.stringOrNull("startTime") ?: invalidResponse()
        return try {
            Instant.parse(start)
        } catch (_: DateTimeParseException) {
            invalidResponse()
        }
    }

    private fun invalidResponse(): Nothing = throw GoogleHealthHttpException("google_health_invalid_response", "Google Health returned an invalid data page")
}
