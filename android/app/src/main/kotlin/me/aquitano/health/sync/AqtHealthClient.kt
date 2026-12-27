package me.aquitano.health.sync

import java.io.IOException
import java.util.concurrent.TimeUnit
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.withContext
import kotlinx.serialization.Serializable
import kotlinx.serialization.SerializationException
import kotlinx.serialization.json.Json
import okhttp3.HttpUrl
import okhttp3.HttpUrl.Companion.toHttpUrlOrNull
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.RequestBody.Companion.toRequestBody
import okhttp3.coroutines.executeAsync

sealed interface UploadResult {
    /** The server stored the records, leaving out those described in [rejected]. */
    data class Stored(val rejected: List<String> = emptyList()) : UploadResult

    /** The server answered with an error, so the records wait for the next run. [summary] names the problem. */
    data class Rejected(val status: Int, val body: String, val summary: String? = null) : UploadResult

    /** No answer, for example while the phone is off the tailnet. */
    data class Unreachable(val reason: String) : UploadResult
}

/** Sends records to the AQT Health API. */
fun interface RecordsApi {
    suspend fun upload(push: Push): UploadResult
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
) : RecordsApi {
    private val endpoint = baseUrl.newBuilder().addPathSegment("records").build()

    override suspend fun upload(push: Push): UploadResult = post(push.body())

    /**
     * Says why this server and key do not work together, or nothing when they do. The server looks at the key before
     * the body, so an empty body that it finds invalid proves both and stores nothing.
     */
    suspend fun problem(): String? =
        when (val answer = post("{}")) {
            is UploadResult.Unreachable -> "The phone cannot reach ${answer.reason}. Is Tailscale on?"
            is UploadResult.Rejected ->
                when {
                    answer.status == 400 && answer.summary != null -> null
                    answer.status == 401 -> "The server does not know this key. Make a new code."
                    answer.status == 403 -> "This key may not send records. Make a new code."
                    else -> NOT_THE_SERVER.format(baseUrl.host, answer.status)
                }
            is UploadResult.Stored -> NOT_THE_SERVER.format(baseUrl.host, 200)
        }

    private suspend fun post(body: String): UploadResult {
        val request =
            Request.Builder()
                .url(endpoint)
                .header("Authorization", "Bearer $apiKey")
                .post(body.toRequestBody(jsonType))
                .build()
        return withContext(Dispatchers.IO) { send(request, RECONNECT_RETRIES) }
    }

    // The server is socket-activated: a request that lands while an idle app exits gets a closed
    // connection, and the next one starts the app. The CLI retries the same way.
    private suspend fun send(request: Request, retriesLeft: Int): UploadResult =
        try {
            http.newCall(request).executeAsync().use { response ->
                val body = response.body.string()
                if (response.isSuccessful) receipt(response.code, body) else UploadResult.Rejected(response.code, body.take(500), serverErrorSummary(body))
            }
        } catch (error: IOException) {
            if (retriesLeft == 0) {
                UploadResult.Unreachable("${baseUrl.host}: ${error.message ?: error::class.simpleName}")
            } else {
                delay(RECONNECT_DELAY_MS)
                send(request, retriesLeft - 1)
            }
        }

    // A proxy in front of the API can answer 200 with a page of its own, so only the server's receipt counts.
    private fun receipt(status: Int, body: String): UploadResult =
        try {
            val receipt = answerJson.decodeFromString(Receipt.serializer(), body)
            UploadResult.Stored(receipt.rejected.map { "${it.key ?: "a record"}: ${it.reason}" })
        } catch (_: SerializationException) {
            UploadResult.Rejected(status, body.take(500))
        }

    private fun serverErrorSummary(body: String): String? =
        try {
            val error = answerJson.decodeFromString(ErrorAnswer.serializer(), body).error
            (listOf(error.message) + error.details.take(3).map { "${it.field} ${it.message}" }).joinToString(". ")
        } catch (_: SerializationException) {
            null
        }

    @Serializable
    private data class Receipt(val added: Int, val removed: Int, val rejected: List<Refused>)

    @Serializable
    private data class Refused(val key: String? = null, val reason: String)

    @Serializable
    private data class ErrorAnswer(val error: Problem)

    @Serializable
    private data class Problem(val message: String, val details: List<Issue> = emptyList())

    @Serializable
    private data class Issue(val field: String, val message: String)

    private companion object {
        const val NOT_THE_SERVER = "%s does not answer like an AQT Health server (HTTP %d)."
        const val RECONNECT_RETRIES = 2
        const val RECONNECT_DELAY_MS = 2_000L
        val answerJson = Json { ignoreUnknownKeys = true }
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
