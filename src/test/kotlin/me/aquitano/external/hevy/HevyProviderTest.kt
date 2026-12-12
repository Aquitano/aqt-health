package me.aquitano.external.hevy

import io.ktor.client.*
import io.ktor.client.engine.mock.*
import io.ktor.client.request.*
import io.ktor.client.statement.*
import io.ktor.http.*
import io.ktor.server.testing.*
import kotlinx.serialization.json.*
import me.aquitano.health.api.dto.*
import me.aquitano.health.application.HealthProviderRegistry
import me.aquitano.health.application.ScheduledProviderSyncService
import me.aquitano.health.application.toDomain
import me.aquitano.health.domain.NotFoundException
import me.aquitano.health.domain.SyncStatus
import me.aquitano.health.shared.AppJson
import me.aquitano.health.test.PostgresIntegrationTest
import me.aquitano.health.test.authorized
import me.aquitano.health.test.configureTestApplication
import me.aquitano.health.test.jsonBody
import org.koin.ktor.ext.getKoin
import java.time.Instant
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFailsWith
import kotlin.test.assertFalse
import kotlin.test.assertTrue

class HevyProviderTest : PostgresIntegrationTest() {
    @Test
    fun fullHistoryThenChangesKeepOneCurrentVersionOfEachWorkout() =
        testApplication {
            configureTestApplication("aqtHealth.hevy.apiKey" to "test-key", "aqtHealth.hevy.apiBaseUrl" to "https://hevy.test")
            val status = client.get("/api/v2/providers/hevy/status") { authorized() }.jsonBody()
            assertTrue(status.getValue("canSync").jsonPrimitive.boolean)
            val now = Instant.parse("2026-04-20T12:00:00Z")
            val deleted = """{"type":"deleted","id":"w1","deleted_at":"2026-04-20T10:00:00Z"}"""
            val pages = listOf("$deleted,${event(65.0, "09:00")}", event(60.0), event(55.0, "07:00"))
            val engine =
                MockEngine { request ->
                    assertEquals("test-key", request.headers["api-key"])
                    assertEquals("/v1/workouts/events", request.url.encodedPath)
                    assertEquals("1970-01-01T00:00:00Z", request.url.parameters["since"])
                    assertEquals("10", request.url.parameters["pageSize"])
                    val page = request.url.parameters["page"]!!.toInt()
                    respond("""{"page":$page,"page_count":${pages.size},"events":[${pages[page - 1]}]}""")
                }
            HttpClient(engine).use { http ->
                val provider = HevyProvider(HevyClient(http, "test-key", "https://hevy.test"), application.getKoin().get())
                val request = ProviderSyncRequest().toDomain(now, provider)
                assertEquals(Instant.EPOCH, request.from)
                val beforeEdit = request.copy(to = Instant.parse("2026-04-20T09:00:00Z"))
                val beforeDeletion = request.copy(to = Instant.parse("2026-04-20T10:00:00Z"))
                val result = provider.sync(beforeEdit, now)
                assertEquals(SyncStatus.Processed, result.status, result.errors.toString())
                val workout = workouts("exercise=bench&exerciseTemplateId=t1&latest=true").single()
                assertEquals(2, workout.setCount)
                assertEquals(18L, workout.repCount)
                assertEquals(680.0, workout.volumeKg)
                val sets = workout.exercises.single().sets
                assertEquals("warmup", sets.first().type)
                assertEquals(8.5, sets.last().rpe)

                provider.sync(beforeDeletion, now)
                assertEquals(720.0, workouts().single().volumeKg)
                val lifts = client.get("/api/v2/workouts/exercises?exercise=press&provider=hevy") { authorized() }
                val bench = AppJson.decodeFromString<ExerciseSummariesResponse>(lifts.bodyAsText()).items.single()
                assertEquals(65.0, bench.maxWeightKg)
                assertEquals(720.0, bench.volumeKg)
                assertEquals(18L, bench.repCount)
                val repeat = provider.sync(beforeDeletion, now)
                assertTrue(repeat.batches.single().duplicateBatch)
                provider.sync(beforeEdit, now)
                assertEquals(720.0, workouts().single().volumeKg)
                provider.sync(request, now)
                assertTrue(workouts().isEmpty())
                provider.sync(beforeDeletion, now)
                assertTrue(workouts().isEmpty())
            }
        }

    @Test
    fun scheduleStartsWithHistoryAndKeepsItsCheckpointOnARejectedKey() =
        testApplication {
            configureTestApplication()
            startApplication()
            val now = Instant.parse("2026-04-20T12:00:00Z")
            val cursors = mutableListOf<String?>()
            val engine =
                MockEngine { request ->
                    cursors += request.url.parameters["since"]
                    when (cursors.size) {
                        1 -> respond("""{"page":1,"page_count":1,"events":[${event(70.0)}]}""")
                        else -> respond("Key rejected", HttpStatusCode.Unauthorized)
                    }
                }
            HttpClient(engine).use { http ->
                val services = application.getKoin()
                val provider = HevyProvider(HevyClient(http, "test-key", "https://hevy.test"), services.get())
                val service = ScheduledProviderSyncService(HealthProviderRegistry(listOf(provider)), services.get(), services.get())
                val config = ScheduledSyncConfigUpdateRequest(enabled = true, lookbackDays = 1)
                service.updateConfig("hevy", "hevy-me", config, now)
                assertEquals(SyncStatus.Processed, service.runNow("hevy", "hevy-me", now).status)
                val failed = service.runNow("hevy", "hevy-me", now.plusSeconds(3600))
                assertEquals(SyncStatus.Failed, failed.status)
                assertTrue(failed.errors.single().contains("AQT_HEALTH_HEVY_API_KEY"))
                assertEquals(listOf("1970-01-01T00:00:00Z", "2026-04-19T11:59:59Z"), cursors.toList())
                val checkpoint = service.getConfig("hevy", "hevy-me").checkpoints.single()
                assertEquals(now.toString(), checkpoint.checkpointAt)

                val withoutKey = services.get<ScheduledProviderSyncService>()
                assertTrue(withoutKey.getConfig("hevy", "hevy-me").enabled)
                assertEquals(SyncStatus.Failed, withoutKey.runNow("hevy", "hevy-me", now).status)
                val disabled = withoutKey.updateConfig("hevy", "hevy-me", config.copy(enabled = false), now)
                assertFalse(disabled.enabled)
                assertEquals(checkpoint.checkpointAt, disabled.checkpoints.single().checkpointAt)
                assertFailsWith<NotFoundException> { withoutKey.updateConfig("hevy", "hevy-me", config, now) }
                assertFailsWith<NotFoundException> { withoutKey.getConfig("hevy", "missing") }
            }
        }

    private suspend fun ApplicationTestBuilder.workouts(query: String = ""): List<WorkoutResponse> {
        val response = client.get("/api/v2/workouts?$query") { authorized() }
        return AppJson.decodeFromString<WorkoutsResponse>(response.bodyAsText()).items
    }

    private fun event(
        weight: Double,
        updatedAt: String = "08:00",
    ) = """
        {"type":"updated","workout":{
          "id":"w1","title":"Upper body","updated_at":"2026-04-20T$updatedAt:00Z",
          "start_time":"2020-04-18T10:00:00Z","end_time":"2020-04-18T11:00:00Z",
          "exercises":[{"title":"Bench Press","exercise_template_id":"t1","sets":[
            {"index":1,"type":"normal","weight_kg":$weight,"reps":8,"rpe":8.5},
            {"index":0,"type":"warmup","weight_kg":20,"reps":10}
          ]}]
        }}
        """.trimIndent()
}
