package me.aquitano.external.google

import io.ktor.client.HttpClient
import io.ktor.client.engine.mock.MockEngine
import io.ktor.client.engine.mock.respond
import io.ktor.http.ContentType
import io.ktor.http.HttpHeaders
import io.ktor.http.HttpStatusCode
import io.ktor.http.headersOf
import kotlinx.coroutines.runBlocking
import me.aquitano.health.infrastructure.config.ProviderOAuthConfig
import me.aquitano.health.test.TEST_TOKEN_ENCRYPTION_KEY
import java.time.Instant
import kotlin.test.Test
import kotlin.test.assertFailsWith
import kotlin.test.assertFalse

class GoogleHealthOAuthClientTest {
    @Test
    fun malformedTokenResponseFailsWithoutEchoingTokens() =
        runBlocking {
            val client = client("""{"access_token": "leaked-access", "expires_in": 3599, "refresh_token": "leaked-ref""")

            val error =
                assertFailsWith<GoogleHealthHttpException> {
                    client.refreshToken("existing-refresh", Instant.parse("2026-04-20T10:00:00Z"))
                }

            assertFalse(generateSequence<Throwable>(error) { it.cause }.any { "leaked" in it.message.orEmpty() })
        }

    private fun client(tokenResponse: String) =
        KtorGoogleHealthOAuthClient(
            HttpClient(
                MockEngine {
                    respond(
                        content = tokenResponse,
                        status = HttpStatusCode.OK,
                        headers = headersOf(HttpHeaders.ContentType, ContentType.Application.Json.toString()),
                    )
                },
            ),
            ProviderOAuthConfig(
                clientId = "client-id",
                clientSecret = "client-secret",
                redirectUri = "http://localhost:8080/api/v2/providers/google-health/oauth/callback",
                tokenEncryptionKey = TEST_TOKEN_ENCRYPTION_KEY,
                apiBaseUrl = "https://health.googleapis.com",
                oauthTokenUrl = "https://oauth2.googleapis.com/token",
                oauthAuthUrl = "https://accounts.google.com/o/oauth2/v2/auth",
            ),
        )
}
