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

class MorningBriefRouteTest : PostgresIntegrationTest() {
    @Test
    fun briefSeparatesNapsAndComparesOnlyTheSameSourceByLocalWakeDate() =
        testApplication {
            configureTestApplication()
            ingest(
                "watch",
                """
                {"type":"sleep_summary","startAt":"2026-03-21T22:30:00Z","endAt":"2026-03-22T06:30:00Z","totalSleepSeconds":24000},
                {"type":"sleep_summary","startAt":"2026-03-22T22:30:00Z","endAt":"2026-03-23T06:30:00Z","totalSleepSeconds":25200},
                {"type":"sleep_session","startAt":"2026-03-29T14:30:00Z","endAt":"2026-03-29T22:30:00Z"},
                {"type":"sleep_summary","startAt":"2026-03-29T14:30:00Z","endAt":"2026-03-29T22:30:00Z","totalSleepSeconds":27000,"timeInBedSeconds":28800},
                {"type":"sleep_session","startAt":"2026-03-30T12:00:00Z","endAt":"2026-03-30T12:20:00Z"},
                {"type":"daily_metric","date":"2026-03-29","metricType":"nightly_hrv_rmssd","value":42},
                {"type":"daily_metric","date":"2026-03-30","metricType":"nightly_hrv_rmssd","value":44}
                """.trimIndent(),
            )
            ingest(
                "other",
                """
                {"type":"sleep_summary","startAt":"2026-03-22T22:00:00Z","endAt":"2026-03-23T06:35:00Z","totalSleepSeconds":26500},
                {"type":"sleep_summary","startAt":"2026-03-27T22:00:00Z","endAt":"2026-03-28T05:30:00Z","totalSleepSeconds":21000},
                {"type":"daily_metric","date":"2026-03-28","metricType":"nightly_hrv_rmssd","value":50},
                {"type":"daily_metric","date":"2026-03-29","metricType":"nightly_hrv_rmssd","value":55}
                """.trimIndent(),
            )

            val brief = brief("2026-03-30")
            val sleep = brief.getValue("sleep").jsonObject
            val main = sleep.getValue("mainSession").jsonObject
            assertEquals(27000, main.getValue("totalSleepSeconds").jsonPrimitive.int)
            assertEquals(28800, main.getValue("timeInBedSeconds").jsonPrimitive.int)
            assertEquals("summary", main.getValue("basis").jsonPrimitive.content)
            assertEquals(1, sleep.getValue("comparableNights").jsonPrimitive.int)
            assertEquals(1800, sleep.getValue("deltaSeconds").jsonPrimitive.int)
            val naps = sleep.getValue("otherSessions").jsonArray
            val nap = naps.single().jsonObject
            assertEquals(1200, nap.getValue("intervalSeconds").jsonPrimitive.int)
            assertFalse("totalSleepSeconds" in nap)
            val metrics = brief.getValue("dailyMetrics").jsonArray
            val daily = metrics.single().jsonObject
            assertEquals(42.0, daily.getValue("previousAvgValue").jsonPrimitive.double)
            assertEquals("ms", daily.getValue("unit").jsonPrimitive.content)
        }

    @Test
    fun aLongerRecordingKeepsTheSameNightsSummaryEvenWhenANewerSummaryOverlapsIt() =
        testApplication {
            configureTestApplication()
            ingest(
                "watch",
                """
                {"type":"sleep_session","startAt":"2026-03-28T22:00:00Z","endAt":"2026-03-29T06:05:00Z"},
                {"type":"sleep_summary","startAt":"2026-03-28T22:00:00Z","endAt":"2026-03-29T06:00:00Z","totalSleepSeconds":25200},
                {"type":"sleep_session","startAt":"2026-03-29T22:00:00Z","endAt":"2026-03-30T06:05:00Z"},
                {"type":"sleep_summary","startAt":"2026-03-29T22:00:00Z","endAt":"2026-03-30T06:05:00Z","totalSleepSeconds":27000},
                {"type":"sleep_summary","startAt":"2026-03-29T22:00:00Z","endAt":"2026-03-30T06:00:00Z","totalSleepSeconds":26400,"timeInBedSeconds":26700,"overnightHrvRmssd":42},
                {"type":"sleep_summary","startAt":"2026-03-30T05:59:00Z","endAt":"2026-03-30T06:19:00Z","totalSleepSeconds":1200}
                """.trimIndent(),
            )
            val sleep = brief("2026-03-30").getValue("sleep").jsonObject
            val main = sleep.getValue("mainSession").jsonObject
            assertEquals(29100, main.getValue("intervalSeconds").jsonPrimitive.int)
            assertEquals(27000, main.getValue("totalSleepSeconds").jsonPrimitive.int)
            assertFalse("timeInBedSeconds" in main)
            assertEquals(42.0, main.getValue("overnightHrvRmssdMs").jsonPrimitive.double)
            assertEquals(1800, sleep.getValue("deltaSeconds").jsonPrimitive.int)
        }

    @Test
    fun completeStagesExcludeAwakeTimeAndGapsLeaveSleepUnknown() =
        testApplication {
            configureTestApplication()
            ingest(
                "phone",
                """
                {"type":"sleep_session","startAt":"2026-03-28T22:00:00Z","endAt":"2026-03-29T05:00:00Z","stages":[
                  {"stage":"awake","startAt":"2026-03-28T22:00:00Z","endAt":"2026-03-28T22:30:00Z"},
                  {"stage":"light","startAt":"2026-03-28T22:30:00Z","endAt":"2026-03-29T05:00:00Z"}]},
                {"type":"sleep_session","startAt":"2026-03-29T22:00:00Z","endAt":"2026-03-30T05:00:00Z","stages":[
                  {"stage":"light","startAt":"2026-03-29T23:00:00Z","endAt":"2026-03-30T05:00:00Z"}]}
                """.trimIndent(),
            )

            val complete = brief("2026-03-29").getValue("sleep").jsonObject
            val main = complete.getValue("mainSession").jsonObject
            assertEquals("stages", main.getValue("basis").jsonPrimitive.content)
            assertEquals(23400, main.getValue("totalSleepSeconds").jsonPrimitive.int)
            val incomplete = brief("2026-03-30").getValue("sleep").jsonObject
            assertFalse("totalSleepSeconds" in incomplete.getValue("mainSession").jsonObject)
            assertFalse("deltaSeconds" in incomplete)
            val missing = brief("2026-03-31").getValue("sleep").jsonObject
            assertFalse("mainSession" in missing)
            assertEquals("2026-03-30", missing.getValue("latestWakeDate").jsonPrimitive.content)
        }

    @Test
    fun aShorterOverlappingRecordCannotReplaceTheNightOrHideASeparateNap() =
        testApplication {
            configureTestApplication()
            ingest(
                "watch",
                """
                {"type":"sleep_session","startAt":"2026-03-29T14:00:00Z","endAt":"2026-03-29T21:59:00Z","stages":[
                  {"stage":"asleep","startAt":"2026-03-29T14:00:00Z","endAt":"2026-03-29T21:59:00Z"}]},
                {"type":"sleep_session","startAt":"2026-03-29T14:00:00Z","endAt":"2026-03-29T22:01:00Z","stages":[
                  {"stage":"asleep","startAt":"2026-03-29T14:00:00Z","endAt":"2026-03-29T22:01:00Z"}]},
                {"type":"sleep_summary","startAt":"2026-03-29T22:00:00Z","endAt":"2026-03-29T22:20:00Z","totalSleepSeconds":1200},
                {"type":"sleep_session","startAt":"2026-03-29T22:19:00Z","endAt":"2026-03-29T22:30:00Z"}
                """.trimIndent(),
            )
            val previous = brief("2026-03-29").getValue("sleep").jsonObject
            assertFalse("mainSession" in previous)
            assertFalse("latestWakeDate" in previous)
            val sleep = brief("2026-03-30").getValue("sleep").jsonObject
            val main = sleep.getValue("mainSession").jsonObject
            assertEquals(28860, main.getValue("totalSleepSeconds").jsonPrimitive.int)
            assertEquals(1, sleep.getValue("otherSessions").jsonArray.size)
            assertEquals(0, sleep.getValue("comparableNights").jsonPrimitive.int)
        }

    @Test
    fun conflictingTimeInBedAndMeasuredSleepCannotEnterABaseline() =
        testApplication {
            configureTestApplication()
            ingest(
                "watch",
                """
                {"type":"sleep_summary","startAt":"2026-03-28T22:00:00Z","endAt":"2026-03-29T06:00:00Z","timeInBedSeconds":21600},
                {"type":"sleep_session","startAt":"2026-03-28T22:00:00Z","endAt":"2026-03-29T06:00:00Z","stages":[
                  {"stage":"asleep","startAt":"2026-03-28T22:00:00Z","endAt":"2026-03-29T06:00:00Z"}]},
                {"type":"sleep_session","startAt":"2026-03-29T22:00:00Z","endAt":"2026-03-30T06:00:00Z","stages":[
                  {"stage":"asleep","startAt":"2026-03-29T22:00:00Z","endAt":"2026-03-30T06:00:00Z"}]}
                """.trimIndent(),
            )
            val sleep = brief("2026-03-29").getValue("sleep").jsonObject
            val main = sleep.getValue("mainSession").jsonObject
            assertEquals("inconsistent", main.getValue("basis").jsonPrimitive.content)
            assertFalse("totalSleepSeconds" in main)
            val next = brief("2026-03-30").getValue("sleep").jsonObject
            assertEquals(0, next.getValue("comparableNights").jsonPrimitive.int)
        }

    private suspend fun ApplicationTestBuilder.brief(date: String) = client.get("/api/v2/health/brief?date=$date&timezone=Europe/Berlin") { authorized() }.jsonBody()

    private suspend fun ApplicationTestBuilder.ingest(
        source: String,
        records: String,
    ) {
        val result =
            client.post("/api/v2/ingestion/batches") {
                authorized()
                contentType(ContentType.Application.Json)
                setBody("""{"provider":"health_connect","providerInstanceId":"$source","ingestedAt":"2026-03-31T12:00:00Z","sourcePayload":{},"records":[$records]}""")
            }
        assertEquals(HttpStatusCode.Created, result.status)
    }
}
