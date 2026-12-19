package me.aquitano.health.api

import io.ktor.client.request.*
import io.ktor.http.*
import io.ktor.server.testing.*
import kotlinx.serialization.json.*
import me.aquitano.health.test.PostgresIntegrationTest
import me.aquitano.health.test.authorized
import me.aquitano.health.test.configureTestApplication
import me.aquitano.health.test.jsonBody
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertTrue

class ExerciseProgressRouteTest : PostgresIntegrationTest() {
    @Test
    fun workoutsWithoutExercisesDoNotUseUpTheProgressWindow() =
        testApplication {
            configureTestApplication()
            workout("hevy", "01", "Bench", 70, 6, 8)
            val result =
                client.post("/api/v2/ingestion/batches") {
                    authorized()
                    contentType(ContentType.Application.Json)
                    setBody(
                        """
                        {"provider":"health_connect","providerInstanceId":"phone","ingestedAt":"2026-04-06T09:00:00Z","sourcePayload":{},
                         "records":[{"type":"workout","title":"Walk","providerRecordId":"walk",
                           "startAt":"2026-04-02T08:00:00Z","endAt":"2026-04-02T09:00:00Z"}]}
                        """.trimIndent(),
                    )
                }
            assertEquals(HttpStatusCode.Created, result.status)
            val history = progress("limit=1")
            assertEquals(2, history.getValue("items").jsonArray.size)
            assertFalse(history.getValue("hasMoreWorkouts").jsonPrimitive.boolean)
            val all = client.get("/api/v2/workouts") { authorized() }.jsonBody()
            assertEquals(2, all.getValue("items").jsonArray.size)
        }

    @Test
    fun progressGroupsByTemplateAndSourceAndComparesWorkingSetsAtTheSameEffort() =
        testApplication {
            configureTestApplication()
            workout("hevy", "01", "Old title", 70, 6, 8)
            workout("hevy", "03", "Bench", 70, 8, 8)
            workout("hevy", "05", "Bench", 72, 8, 8)
            workout("phone", "05", "Bench", 72, 8, 8)
            val history = progress("exerciseTemplateId=barbell&includeSource=true")
            val items = history.getValue("items").jsonArray.map { it.jsonObject }
            assertEquals(2, items.size)
            val bench = items.single { it.getValue("sessions").jsonArray.size == 3 }
            assertEquals("Bench", bench.getValue("title").jsonPrimitive.content)
            assertFalse("private" in history.toString())
            assertFalse("Dumbbell" in history.toString())
            val sessions = bench.getValue("sessions").jsonArray
            val latest = sessions.first().jsonObject
            assertEquals(576.0, latest.getValue("workingVolumeKg").jsonPrimitive.double)
            for (field in listOf("workingSets", "warmupSets", "assistedSets")) {
                assertEquals(1, latest.getValue(field).jsonArray.size)
            }
            val comparisons = bench.getValue("comparisons").jsonArray.map { it.jsonObject }
            val (weight, reps) = comparisons.map { it.getValue("changes").jsonArray.single() }.map { it.jsonObject }
            assertEquals(2.0, weight.getValue("weightDeltaKg").jsonPrimitive.double)
            assertEquals(2, reps.getValue("repDelta").jsonPrimitive.int)
            assertEquals(8.0, reps.getValue("rpe").jsonPrimitive.double)
        }

    @Test
    fun aPartialNameKeepsVariantsSeparateAndDifferentEffortsHaveNoDelta() =
        testApplication {
            configureTestApplication()
            workout("hevy", "01", "Bench", 70, 6, 8)
            workout("hevy", "02", "Bench", 70, 7, 8)
            workout("hevy", "03", "Bench", 70, 8, 9)
            val history = progress("exercise=bEnCh&limit=2")
            assertTrue(history.getValue("hasMoreWorkouts").jsonPrimitive.boolean)
            assertEquals(2, history.getValue("workoutsConsidered").jsonPrimitive.int)
            val items = history.getValue("items").jsonArray.map { it.jsonObject }
            assertEquals(2, items.size)
            val bench = items.single { it.getValue("exerciseTemplateId").jsonPrimitive.content == "barbell" }
            val comparisons = bench.getValue("comparisons").jsonArray
            val comparison = comparisons.single().jsonObject
            assertTrue(comparison.getValue("changes").jsonArray.isEmpty())
        }

    @Test
    fun unreportedEffortStaysUnknownWhenComparingTheBestOfSeveralSets() =
        testApplication {
            configureTestApplication()
            workout("hevy", "01", "Bench", 70, 6, null, extraReps = 4)
            workout("hevy", "03", "Bench", 70, 5, null, extraReps = 8)
            val history = progress("exerciseTemplateId=barbell")
            val items = history.getValue("items").jsonArray
            val exercise = items.single().jsonObject
            val comparisons = exercise.getValue("comparisons").jsonArray
            val comparison = comparisons.single().jsonObject
            val changes = comparison.getValue("changes").jsonArray
            val change = changes.single().jsonObject
            assertEquals(2, change.getValue("repDelta").jsonPrimitive.int)
            assertFalse(change.getValue("effortRecorded").jsonPrimitive.boolean)
            assertFalse("rpe" in change)
        }

    private suspend fun ApplicationTestBuilder.progress(query: String) = client.get("/api/v2/workouts/progress?$query") { authorized() }.jsonBody()

    private suspend fun ApplicationTestBuilder.workout(
        provider: String,
        day: String,
        title: String,
        weight: Int,
        reps: Int,
        rpe: Int?,
        extraReps: Int? = null,
    ) {
        val extra = extraReps?.let { """{"type":"normal","weightKg":$weight,"reps":$it,"rpe":$rpe},""" }.orEmpty()
        val result =
            client.post("/api/v2/ingestion/batches") {
                authorized()
                contentType(ContentType.Application.Json)
                setBody(
                    """
                    {"provider":"$provider","providerInstanceId":"me","ingestedAt":"2026-04-06T09:00:00Z","sourcePayload":{},
                     "records":[{"type":"workout","title":"Push","providerRecordId":"gym-$day","notes":"private",
                       "startAt":"2026-04-${day}T08:00:00Z","endAt":"2026-04-${day}T09:00:00Z",
                       "exercises":[{"title":"$title","exerciseTemplateId":"barbell","notes":"private","sets":[
                         {"type":"warmup","weightKg":20,"reps":10},
                         {"type":"normal","weightKg":$weight,"reps":$reps,"rpe":$rpe},
                         $extra
                         {"type":"normal","weightKg":-5,"reps":8}]},
                         {"title":"Dumbbell Bench","exerciseTemplateId":"db","sets":[{"type":"normal","weightKg":20,"reps":10}]}]}]}
                    """.trimIndent(),
                )
            }
        assertEquals(HttpStatusCode.Created, result.status)
    }
}
