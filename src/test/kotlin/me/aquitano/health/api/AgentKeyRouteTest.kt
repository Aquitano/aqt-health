package me.aquitano.health.api

import io.ktor.client.request.*
import io.ktor.client.statement.*
import io.ktor.http.*
import io.ktor.server.testing.*
import kotlinx.serialization.json.jsonArray
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import me.aquitano.health.infrastructure.security.ApiKeyHasher
import me.aquitano.health.test.PostgresIntegrationTest
import me.aquitano.health.test.PostgresTestDatabase
import me.aquitano.health.test.authorized
import me.aquitano.health.test.configureTestApplication
import me.aquitano.health.test.errorCode
import me.aquitano.health.test.jsonBody
import me.aquitano.health.test.queryString
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertTrue

private const val keys = "/api/v2/admin/agent-keys"

class AgentKeyRouteTest : PostgresIntegrationTest() {
    private suspend fun ApplicationTestBuilder.issue(name: String) =
        client.post(keys) {
            authorized()
            contentType(ContentType.Application.Json)
            setBody("""{"name":"$name"}""")
        }

    private suspend fun ApplicationTestBuilder.createKey(name: String): String {
        val key = issue(name).jsonBody()
        return key.getValue("apiKey").jsonPrimitive.content
    }

    @Test
    fun ownerCanRevokeOneKeyWithoutRotatingTheOthers() =
        testApplication {
            val database = PostgresTestDatabase.config()
            configureTestApplication(database = database)
            assertEquals(HttpStatusCode.BadRequest, issue("bad name").status)
            val issued = issue("sleep")
            assertEquals(HttpStatusCode.Created, issued.status)
            assertEquals("no-store", issued.headers[HttpHeaders.CacheControl])
            val key = issued.jsonBody()
            val id = key.getValue("id").jsonPrimitive.content
            val token = key.getValue("apiKey").jsonPrimitive.content
            assertEquals(ApiKeyHasher().hash(token), database.queryString("SELECT api_key_hash FROM agent_keys WHERE name = 'sleep'"))
            assertEquals(HttpStatusCode.Conflict, issue("sleep").status)
            val second = createKey("gym")
            val response = client.get(keys) { authorized() }.jsonBody()
            val listed = response.getValue("items").jsonArray
            assertEquals(2, listed.size)
            listed.forEach { assertEquals(setOf("id", "name", "createdAt"), it.jsonObject.keys) }

            suspend fun read(token: String) = client.get("/api/v2/providers/status") { bearerAuth(token) }.status
            assertEquals(HttpStatusCode.OK, read(token))
            assertEquals(HttpStatusCode.OK, client.delete("$keys/$id") { authorized() }.status)
            assertEquals(HttpStatusCode.Unauthorized, read(token))
            assertEquals(HttpStatusCode.OK, read(second))
            assertEquals(HttpStatusCode.NotFound, client.delete("$keys/$id") { authorized() }.status)
            assertEquals(HttpStatusCode.Created, issue("sleep").status)
            assertEquals(HttpStatusCode.Unauthorized, read(token))
        }

    @Test
    fun agentReadsHealthDataButCannotManageKeysOrSourcesOrInspectRawPayloads() =
        testApplication {
            configureTestApplication()
            val token = createKey("reader")
            val restricted =
                listOf(
                    HttpMethod.Get to keys,
                    HttpMethod.Post to keys,
                    HttpMethod.Delete to "$keys/1",
                    HttpMethod.Get to "/api/v2/admin/ingestion/batches",
                    HttpMethod.Get to "/api/v2/admin/replay/latest",
                    HttpMethod.Post to "/api/v2/admin/replay",
                    HttpMethod.Get to "/api/v2/data-points?dataType=exercise-route",
                    HttpMethod.Get to "/api/v2/providers/google-health/oauth/start",
                    HttpMethod.Post to "/api/v2/ingestion/batches",
                    HttpMethod.Post to "/api/v2/providers/hevy/sync-jobs",
                    HttpMethod.Put to "/api/v2/providers/hevy/accounts/me/scheduled-sync",
                )
            for ((method, path) in restricted) {
                val result =
                    client.request(path) {
                        this.method = method
                        bearerAuth(token)
                    }
                assertEquals(HttpStatusCode.Forbidden, result.status, "$method $path")
                assertEquals("owner_key_required", result.errorCode())
            }
            for (path in listOf("/api/v2/metrics", "/api/v2/health/brief", "/api/v2/workouts/progress")) {
                assertEquals(HttpStatusCode.OK, client.get(path) { bearerAuth(token) }.status, path)
            }
        }

    @Test
    fun agentCanSeeRepsWithoutNotesOrProviderDetails() =
        testApplication {
            configureTestApplication()
            val token = createKey("training")
            val batch =
                client.post("/api/v2/ingestion/batches") {
                    authorized()
                    contentType(ContentType.Application.Json)
                    setBody(
                        """
                        {"provider":"hevy","providerInstanceId":"me","ingestedAt":"2026-04-20T10:00:00Z","sourcePayload":{},
                         "records":[{"type":"workout","providerRecordId":"gym","title":"Push","notes":"private notes",
                           "startAt":"2026-04-19T13:00:00Z","endAt":"2026-04-19T14:00:00Z","details":{"route":"private route"},
                           "exercises":[{"title":"Push-up","notes":"private exercise","sets":[{"type":"normal","reps":8}]}]}]}
                        """.trimIndent(),
                    )
                }
            assertEquals(HttpStatusCode.Created, batch.status)
            for (path in listOf("/api/v2/workouts", "/api/v2/health/day?date=2026-04-19&modules=workouts")) {
                val owner = client.get(path) { authorized() }.bodyAsText()
                val agent = client.get(path) { bearerAuth(token) }.bodyAsText()
                assertTrue("private notes" in owner && "private route" in owner && "private exercise" in owner)
                assertFalse("private" in agent)
                assertTrue("\"repCount\":8" in agent)
            }
        }
}
