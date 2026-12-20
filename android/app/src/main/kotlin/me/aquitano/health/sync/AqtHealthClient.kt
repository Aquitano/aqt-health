package me.aquitano.health.sync

import java.io.IOException
import java.util.concurrent.TimeUnit
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.withContext
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import okhttp3.HttpUrl
import okhttp3.HttpUrl.Companion.toHttpUrlOrNull
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.RequestBody.Companion.toRequestBody

sealed interface UploadResult {
    data object Stored : UploadResult

    /** The server refused the batch. Sending it again will not help. */
    data class Rejected(val status: Int, val body: String) : UploadResult

    /** No answer or a server error, for example while the phone is off the tailnet. */
    data class RetryLater(val reason: String) : UploadResult
}

/** Sends ingestion batches to the AQT Health API. */
fun interface IngestionApi {
    suspend fun upload(batch: IngestionBatch): UploadResult
}

/**
 * Accepts HTTPS anywhere, and plain HTTP only to a MagicDNS name, which resolves only while Tailscale
 * runs, so WireGuard encrypts the request. Returns null for anything else, so the API key never
 * travels in clear text.
 */
fun parseServerUrl(text: String): HttpUrl? {
    val url = text.trim().trimEnd('/').toHttpUrlOrNull() ?: return null
    if (url.query != null || url.fragment != null) return null
    return url.takeIf { it.isHttps || it.host.endsWith(".ts.net") }
}

class AqtHealthClient(
    private val baseUrl: HttpUrl,
    private val apiKey: String,
    private val http: OkHttpClient = defaultHttp,
) : IngestionApi {
    private val endpoint = baseUrl.newBuilder().addPathSegments("api/v2/ingestion/batches").build()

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
            http.newCall(request).execute().use { response ->
                val body = { response.body.string().take(500) }
                when {
                    response.isSuccessful -> receipt(response.code, response.body.string())
                    response.code >= 500 -> UploadResult.RetryLater("HTTP ${response.code}: ${body()}")
                    else -> UploadResult.Rejected(response.code, body())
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
        val processed = runCatching { Json.parseToJsonElement(body).jsonObject["status"]?.jsonPrimitive?.content }.getOrNull()
        return if (processed == "processed") UploadResult.Stored else UploadResult.Rejected(status, body.take(500))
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
