package me.aquitano.health.sync

import java.io.IOException
import java.util.concurrent.TimeUnit
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.withContext
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.contentOrNull
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import okhttp3.HttpUrl
import okhttp3.HttpUrl.Companion.toHttpUrlOrNull
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.RequestBody.Companion.toRequestBody
import okhttp3.coroutines.executeAsync

sealed interface UploadResult {
    /** The server stored the batch, leaving out the records described in [rejected]. */
    data class Stored(val rejected: List<String> = emptyList()) : UploadResult

    /** The server refused the batch. Sending it again will not help. [summary] names the failing fields. */
    data class Rejected(val status: Int, val body: String, val summary: String? = null) : UploadResult

    /** No answer or a server error, for example while the phone is off the tailnet. */
    data class RetryLater(val reason: String) : UploadResult
}

/** Sends ingestion batches to the AQT Health API. */
fun interface IngestionApi {
    suspend fun upload(batch: IngestionBatch): UploadResult
}

/**
 * Accepts only HTTPS, so the API key never travels in clear text. Even a Tailscale name or address
 * gets no exception, because off the tailnet it can resolve or route to another network.
 */
fun parseServerUrl(text: String): HttpUrl? {
    val url = text.trim().trimEnd('/').toHttpUrlOrNull() ?: return null
    if (url.query != null || url.fragment != null) return null
    return url.takeIf { it.isHttps }
}

class AqtHealthClient(
    private val baseUrl: HttpUrl,
    private val apiKey: String,
    private val http: OkHttpClient = defaultHttp,
) : IngestionApi {
    // A server that predates the parameter ignores it and refuses a batch with an invalid record instead.
    private val endpoint = baseUrl.newBuilder().addPathSegments("api/v2/ingestion/batches").addQueryParameter("skipInvalidRecords", "true").build()

    override suspend fun upload(batch: IngestionBatch): UploadResult {
        val request =
            Request.Builder()
                .url(endpoint)
                .header("Authorization", "Bearer $apiKey")
                .post(batch.body().toRequestBody(jsonType))
                .build()
        return withContext(Dispatchers.IO) { send(request, RECONNECT_RETRIES) }
    }

    // The server is socket-activated: a request that lands while an idle app exits gets a closed
    // connection, and the next one starts the app. The CLI retries the same way.
    private suspend fun send(request: Request, retriesLeft: Int): UploadResult =
        try {
            http.newCall(request).executeAsync().use { response ->
                val body = response.body.string()
                when {
                    response.isSuccessful -> receipt(response.code, body)
                    response.code >= 500 -> UploadResult.RetryLater("HTTP ${response.code}: ${body.take(500)}")
                    else -> UploadResult.Rejected(response.code, body.take(500), serverErrorSummary(body))
                }
            }
        } catch (error: IOException) {
            if (retriesLeft == 0) {
                UploadResult.RetryLater("${baseUrl.host}: ${error.message ?: error::class.simpleName}")
            } else {
                delay(RECONNECT_DELAY_MS)
                send(request, retriesLeft - 1)
            }
        }

    // A proxy in front of the API can answer 200 with a page of its own, so only the server's receipt counts.
    private fun receipt(status: Int, body: String): UploadResult {
        val receipt = runCatching { Json.parseToJsonElement(body).jsonObject }.getOrNull()
        if (receipt?.get("status")?.jsonPrimitive?.contentOrNull != "processed") return UploadResult.Rejected(status, body.take(500))
        return UploadResult.Stored((receipt["rejectedRecords"] as? JsonArray).orEmpty().map { rejectedRecord(it.jsonObject) })
    }

    // {"index": 3, "providerRecordId": "steps:...:metric", "details": [{"field": ..., "message": ...}]}
    private fun rejectedRecord(record: JsonObject): String {
        val id = record["providerRecordId"]?.jsonPrimitive?.contentOrNull ?: "record ${record["index"]}"
        val issues = (record["details"] as? JsonArray).orEmpty().joinToString("; ") { issue -> issue.jsonObject.fieldMessage() }
        return "$id, $issues"
    }

    private fun JsonObject.fieldMessage() = listOfNotNull(this["field"], this["message"]).joinToString(" ") { it.jsonPrimitive.content }

    // The server answers {"error": {"message": ..., "details": [{"field": ..., "message": ...}]}}.
    private fun serverErrorSummary(body: String): String? {
        val error = runCatching { Json.parseToJsonElement(body).jsonObject["error"]?.jsonObject }.getOrNull() ?: return null
        val message = error["message"]?.jsonPrimitive?.contentOrNull ?: return null
        val fields =
            (error["details"] as? JsonArray).orEmpty().take(3).mapNotNull { detail -> (detail as? JsonObject)?.fieldMessage() }
        return (listOf(message) + fields).joinToString(". ")
    }

    private companion object {
        const val RECONNECT_RETRIES = 2
        const val RECONNECT_DELAY_MS = 2_000L
        val jsonType = "application/json".toMediaType()

        // A followed redirect would resend the API key to a URL the user never entered.
        val defaultHttp: OkHttpClient =
            OkHttpClient.Builder()
                .followRedirects(false)
                .connectTimeout(15, TimeUnit.SECONDS)
                .readTimeout(120, TimeUnit.SECONDS)
                .build()
    }
}
