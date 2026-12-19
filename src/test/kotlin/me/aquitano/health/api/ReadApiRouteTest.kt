package me.aquitano.health.api

import io.ktor.client.request.*
import io.ktor.client.statement.*
import io.ktor.http.*
import io.ktor.server.testing.*
import kotlinx.serialization.json.*
import me.aquitano.health.domain.ScalarMetricRegistry
import me.aquitano.health.test.PostgresIntegrationTest
import me.aquitano.health.test.authorized
import me.aquitano.health.test.configureTestApplication
import me.aquitano.health.test.countRows
import me.aquitano.health.test.execute
import me.aquitano.health.test.jsonBody
import java.time.LocalDate
import java.time.ZoneOffset
import kotlin.test.Test
import kotlin.test.assertContains
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertNotNull

class ReadApiRouteTest : PostgresIntegrationTest() {
    @Test
    fun overlappingWorkoutsAndTheirExercisesRemainQueryableBySource() =
        testApplication {
            configureTestApplication()
            listOf("google_health", "health_connect", "hevy").forEachIndexed { index, provider ->
                val response =
                    client.post("/api/v2/ingestion/batches") {
                        authorized()
                        contentType(ContentType.Application.Json)
                        setBody(
                            """
                            {"provider":"$provider","providerInstanceId":"me","ingestedAt":"2026-04-20T10:00:00Z","sourcePayload":{},
                             "records":[{"type":"workout","title":"$provider","providerRecordId":"gym",
                               "startAt":"2026-04-19T23:00:00Z","endAt":"2026-04-20T00:00:00Z",
                               "exercises":[{"title":"Lift $index","sets":[{"type":"normal","reps":6}]}]}]}
                            """.trimIndent(),
                        )
                    }
                assertEquals(HttpStatusCode.Created, response.status)
            }
            val day = "/api/v2/health/day?date=2026-04-20&timezone=Europe/Berlin&modules=workouts"
            val all = authorizedGet(day).jsonBody()
            val fromPhone = authorizedGet("$day&provider=health-connect").jsonBody()
            val separate = all.getValue("workouts").jsonArray
            assertEquals(3, separate.size)
            assertEquals(3, separate.count { it.jsonObject["possibleDuplicate"] == JsonPrimitive(true) })
            assertFalse("durationSeconds" in all.getValue("workoutSummary").jsonObject)
            assertEquals(1, fromPhone.getValue("workouts").jsonArray.size)
            assertEquals(3, authorizedGet("/api/v2/workouts").items().size)
            assertEquals(1, authorizedGet("/api/v2/workouts?provider=google-health").items().size)
            val lift = authorizedGet("/api/v2/workouts/exercises?provider=health-connect").items().single().jsonObject
            assertEquals("Lift 1", lift.getValue("title").jsonPrimitive.content)
        }

    @Test
    fun dayCountsOneWorkoutAndRetainsTheSetLogAndAllSources() =
        testApplication {
            configureTestApplication()
            for (provider in listOf("google_health", "hevy", "health_connect")) {
                val detail =
                    when (provider) {
                        "hevy" -> """"title":"Push","exercises":[{"title":"Bench Press (Barbell)","sets":[{"type":"normal","weightKg":70,"reps":8}]}]"""
                        "google_health" -> """"title":"Gewichtheben","activityType":"WEIGHTLIFTING""""
                        else -> """"title":"Exercise session","activityType":"health-connect:55","exercises":[{"title":"Weightlifting","sets":[{"type":"segment","reps":4},{"type":"segment","reps":4}]}]"""
                    }
                val result =
                    client.post("/api/v2/ingestion/batches") {
                        authorized()
                        contentType(ContentType.Application.Json)
                        setBody(
                            """
                            {"provider":"$provider","providerInstanceId":"me","ingestedAt":"2026-04-20T10:00:00Z","sourcePayload":{},
                             "records":[{"type":"workout","providerRecordId":"gym-$provider",
                               "startAt":"2026-04-19T23:00:00Z","endAt":"2026-04-20T00:00:00Z",$detail}]}
                            """.trimIndent(),
                        )
                    }
                assertEquals(HttpStatusCode.Created, result.status)
            }

            val query = "/api/v2/health/day?date=2026-04-20&timezone=Europe/Berlin&modules=workouts"
            val day = authorizedGet("$query&includeSource=true").jsonBody()
            val summary = day.getValue("workoutSummary").jsonObject
            assertEquals(3, summary.getValue("recordCount").jsonPrimitive.int)
            assertEquals(1, summary.getValue("workoutCount").jsonPrimitive.int)
            assertEquals(3600, summary.getValue("durationSeconds").jsonPrimitive.int)
            val sessions = day.getValue("workouts").jsonArray
            val workout = sessions.single().jsonObject
            assertEquals(8, workout.getValue("repCount").jsonPrimitive.int)
            assertEquals(2, workout.getValue("alsoRecordedBy").jsonArray.size)
            val source = workout.getValue("source").jsonObject
            assertEquals("hevy", source.getValue("provider").jsonPrimitive.content)
            val unlabelled = authorizedGet(query).jsonBody()
            val withoutSources = unlabelled.getValue("workouts").jsonArray
            assertEquals(1, withoutSources.size)
            assertFalse("source" in withoutSources.single().jsonObject)
            assertFalse("alsoRecordedBy" in withoutSources.single().jsonObject)
            assertEquals(3, authorizedGet("/api/v2/workouts").items().size)
        }

    @Test
    fun workoutMatchingChecksTheActivityBeforeComparingCustomTitles() =
        testApplication {
            configureTestApplication()
            val records =
                mapOf(
                    "google_health" to
                        """
                        {"type":"workout","providerRecordId":"custom","title":"Gym","activityType":"OTHER",
                         "startAt":"2026-04-19T18:00:00Z","endAt":"2026-04-19T19:00:00Z"},
                        {"type":"workout","providerRecordId":"run","title":"Running","activityType":"RUNNING",
                         "startAt":"2026-04-19T13:00:00Z","endAt":"2026-04-19T14:00:00Z"},
                        {"type":"workout","providerRecordId":"ride","title":"Biking","activityType":"BIKING",
                         "startAt":"2026-04-19T11:00:00Z","endAt":"2026-04-19T12:00:00Z"},
                        {"type":"workout","providerRecordId":"morning","title":"Running","activityType":"RUNNING",
                         "startAt":"2026-04-19T09:00:00Z","endAt":"2026-04-19T10:00:00Z"}
                        """.trimIndent(),
                    "hevy" to
                        """
                        {"type":"workout","providerRecordId":"custom","title":"Boxing","activityType":"OTHER",
                         "startAt":"2026-04-19T18:00:00Z","endAt":"2026-04-19T19:00:00Z"},
                        {"type":"workout","providerRecordId":"bench","title":"Bench Press",
                         "startAt":"2026-04-19T13:00:00Z","endAt":"2026-04-19T14:00:00Z",
                         "exercises":[{"title":"Bench Press","sets":[{"type":"normal","weightKg":70,"reps":8}]}]},
                        {"type":"workout","providerRecordId":"strength","title":"Strength training",
                         "startAt":"2026-04-19T16:00:00Z","endAt":"2026-04-19T17:00:00Z"}
                        """.trimIndent(),
                    "health_connect" to
                        """
                        {"type":"workout","providerRecordId":"cardio","title":"Exercise session","activityType":"health-connect:33",
                         "startAt":"2026-04-19T16:00:00Z","endAt":"2026-04-19T17:00:00Z"},
                        {"type":"workout","providerRecordId":"calisthenics","title":"Exercise session","activityType":"health-connect:8",
                         "startAt":"2026-04-19T11:00:00Z","endAt":"2026-04-19T12:00:00Z"},
                        {"type":"workout","providerRecordId":"morning","title":"Morning run","activityType":"health-connect:33",
                         "startAt":"2026-04-19T09:00:00Z","endAt":"2026-04-19T10:00:00Z"}
                        """.trimIndent(),
                )
            for ((provider, detail) in records) {
                val result =
                    client.post("/api/v2/ingestion/batches") {
                        authorized()
                        contentType(ContentType.Application.Json)
                        setBody(
                            """
                            {"provider":"$provider","providerInstanceId":"me","ingestedAt":"2026-04-20T10:00:00Z","sourcePayload":{},
                             "records":[$detail]}
                            """.trimIndent(),
                        )
                    }
                assertEquals(HttpStatusCode.Created, result.status)
            }
            val day = authorizedGet("/api/v2/health/day?date=2026-04-19&modules=workouts").jsonBody()
            val workouts = day.getValue("workouts").jsonArray
            assertEquals(9, workouts.size)
            assertFalse("possibleDuplicate" in workouts.first().jsonObject)
            assertEquals(8, workouts.count { it.jsonObject["possibleDuplicate"] == JsonPrimitive(true) })
        }

    @Test
    fun dayKeepsConflictingSetLogsAndDifferentNamedSegmentsSeparate() =
        testApplication {
            configureTestApplication()
            val eight = """{"type":"normal","reps":8}"""
            val ten = """{"type":"normal","reps":10}"""
            val twelve = """{"type":"normal","reps":12}"""
            for ((account, bench, squat) in listOf(Triple("watch", "$eight,$ten", twelve), Triple("phone", eight, "$ten,$twelve"))) {
                val segment = if (account == "watch") "Bench press" else "Squat"
                val result =
                    client.post("/api/v2/ingestion/batches") {
                        authorized()
                        contentType(ContentType.Application.Json)
                        setBody(
                            """
                            {"provider":"health_connect","providerInstanceId":"$account","ingestedAt":"2026-04-20T10:00:00Z","sourcePayload":{},
                             "records":[{"type":"workout","providerRecordId":"gym","title":"Gym",
                               "startAt":"2026-04-19T13:00:00Z","endAt":"2026-04-19T14:00:00Z",
                               "exercises":[{"title":"Bench","sets":[$bench]},{"title":"Squat","sets":[$squat]}]},
                              {"type":"workout","providerRecordId":"second","title":"Exercise session","activityType":"health-connect:55",
                               "startAt":"2026-04-19T15:00:00Z","endAt":"2026-04-19T16:00:00Z",
                               "exercises":[{"title":"$segment","sets":[{"type":"segment","reps":8}]}]}]}
                            """.trimIndent(),
                        )
                    }
                assertEquals(HttpStatusCode.Created, result.status)
            }
            val day = authorizedGet("/api/v2/health/day?date=2026-04-19&modules=workouts").jsonBody()
            val workouts = day.getValue("workouts").jsonArray
            assertEquals(4, workouts.count { it.jsonObject["possibleDuplicate"] == JsonPrimitive(true) })
        }

    @Test
    fun dataPointCoverageAndPagesUseOnlyCurrentVersions() =
        testApplication {
            configureTestApplication()
            for ((id, kcal) in listOf(1 to 100, 2 to 200, 1 to 120)) {
                val response =
                    client.post("/api/v2/ingestion/batches") {
                        authorized()
                        contentType(ContentType.Application.Json)
                        setBody(
                            """
                            {"provider":"health_connect","providerInstanceId":"me","ingestedAt":"2026-04-20T10:00:00Z","sourcePayload":{},
                             "records":[{"type":"data_point","providerRecordId":"meal-$id","dataType":"nutrition",
                               "startAt":"2026-04-19T12:00:00Z","data":{"kcal":$kcal}}]}
                            """.trimIndent(),
                        )
                    }
                assertEquals(HttpStatusCode.Created, response.status)
            }
            val coverage = authorizedGet("/api/v2/data-points/catalog").items().single().jsonObject
            assertEquals(2, coverage.getValue("count").jsonPrimitive.int)
            val path = "/api/v2/data-points?dataType=nutrition&limit=1"
            val first = authorizedGet(path).jsonBody()
            val cursor =
                first
                    .getValue("meta")
                    .jsonObject
                    .getValue("nextCursor")
                    .jsonPrimitive.content
            val second = authorizedGet("$path&cursor=$cursor").items()
            val meals = first.getValue("items").jsonArray + second
            assertEquals(
                listOf(200, 120),
                meals.map {
                    it.jsonObject
                        .getValue("data")
                        .jsonObject
                        .getValue("kcal")
                        .jsonPrimitive.int
                },
            )
        }

    @Test
    fun trendTotalsRoundLegacyFractionalContributionsOnlyAfterSummingTheRange() =
        testApplication {
            val database = configureTestApplication()
            val ingestion =
                client.post("/api/v2/ingestion/batches") {
                    authorized()
                    contentType(ContentType.Application.Json)
                    setBody("""{"provider":"health_connect","providerInstanceId":"legacy-allocation","ingestedAt":"2026-04-20T10:00:00Z","sourcePayload":{},"records":[{"type":"step_interval","startAt":"2026-04-19T23:45:00Z","endAt":"2026-04-20T00:15:00Z","steps":1}]}""")
                }
            assertEquals(HttpStatusCode.Created, ingestion.status)
            assertEquals(2, database.countRows("canonical_step_day_bucket_contributions"))
            // V30 queues old fractional allocations for repair without hiding them from reads.
            database.execute("UPDATE canonical_step_day_bucket_contributions SET value = 0.5")
            val trends = authorizedGet("/api/v2/dashboard/trends?toDate=2026-04-20&periodDays=2").jsonBody()
            val dashboard = authorizedGet("/api/v2/dashboard/summary?fromDate=2026-04-19&toDate=2026-04-20").jsonBody()
            assertEquals(1, trends["steps"]!!.jsonObject["currentSteps"]!!.jsonPrimitive.int)
            assertEquals(1, dashboard["steps"]!!.jsonObject["steps"]!!.jsonPrimitive.int)
        }

    @Test
    fun weightTrendKeepsAttributionWhenPreviousMeasurementUsedAnotherDevice() =
        testApplication {
            configureTestApplication()
            listOf("withings" to "2026-04-19", "health_connect" to "2026-04-20").forEach { (provider, date) ->
                val response =
                    client.post("/api/v2/ingestion/batches") {
                        authorized()
                        contentType(ContentType.Application.Json)
                        setBody("""{"provider":"$provider","providerInstanceId":"$provider","ingestedAt":"${date}T10:00:00Z","sourcePayload":{},"records":[{"type":"scalar","metricType":"weight","measuredAt":"${date}T08:00:00Z","value":80.0}]}""")
                    }
                assertEquals(HttpStatusCode.Created, response.status)
            }
            val weight = authorizedGet("/api/v2/dashboard/trends?toDate=2026-04-20").jsonBody()["weight"]!!.jsonObject
            assertEquals(
                "health_connect",
                weight["latest"]!!
                    .jsonObject["source"]!!
                    .jsonObject["provider"]!!
                    .jsonPrimitive.content,
            )
            assertEquals(
                "withings",
                weight["previous"]!!
                    .jsonObject["source"]!!
                    .jsonObject["provider"]!!
                    .jsonPrimitive.content,
            )
        }

    @Test
    fun healthDayWeightComparesAgainstTheMostRecentEarlierMeasurement() =
        testApplication {
            configureTestApplication()
            listOf("2026-04-18" to 80.0, "2026-04-19" to 81.1, "2026-04-20" to 81.4).forEach { (date, kg) ->
                val response =
                    client.post("/api/v2/ingestion/batches") {
                        authorized()
                        contentType(ContentType.Application.Json)
                        setBody("""{"provider":"withings","providerInstanceId":"withings","batchExternalId":"$date","ingestedAt":"${date}T10:00:00Z","sourcePayload":{},"records":[{"type":"scalar","metricType":"weight","measuredAt":"${date}T08:00:00Z","value":$kg}]}""")
                    }
                assertEquals(HttpStatusCode.Created, response.status)
            }
            val weight =
                authorizedGet("/api/v2/health/day?date=2026-04-20&timezone=UTC&modules=weight").jsonBody()["weight"]!!.jsonObject
            assertEquals(81.1, weight["previous"]!!.jsonObject["value"]!!.jsonPrimitive.double)
            assertEquals(0.3, weight["delta"]!!.jsonPrimitive.double)
        }

    @Test
    fun canonicalStepTotalsAgreeAcrossEndpointsAndPreserveMidnightRemainders() =
        testApplication {
            configureTestApplication()
            val samples =
                listOf(
                    "health_connect" to """{"type":"step_interval","startAt":"2026-04-19T08:00:00Z","endAt":"2026-04-19T09:00:00Z","steps":100}""",
                    "withings" to """{"type":"step_interval","startAt":"2026-04-19T23:59:59.750Z","endAt":"2026-04-20T00:00:00.250Z","steps":3}""",
                )
            samples.forEach { (provider, record) ->
                val response =
                    client.post("/api/v2/ingestion/batches") {
                        authorized()
                        contentType(ContentType.Application.Json)
                        setBody("""{"provider":"$provider","providerInstanceId":"$provider","batchExternalId":"$provider","ingestedAt":"2026-04-20T10:00:00Z","sourcePayload":{},"records":[$record]}""")
                    }
                assertEquals(HttpStatusCode.Created, response.status)
            }
            listOf("2026-04-19" to 102, "2026-04-20" to 1).forEach { (date, expected) ->
                val daily = authorizedGet("/api/v2/steps/daily?date=$date").items().single().jsonObject
                val dashboard = authorizedGet("/api/v2/dashboard/summary?fromDate=$date&toDate=$date").jsonBody()
                val day = authorizedGet("/api/v2/health/day?date=$date&timezone=UTC&modules=steps").jsonBody()
                val trends = authorizedGet("/api/v2/dashboard/trends?toDate=$date&periodDays=1").jsonBody()
                assertEquals(expected, daily["steps"]!!.jsonPrimitive.int)
                assertEquals(expected, dashboard["steps"]!!.jsonObject["steps"]!!.jsonPrimitive.int)
                assertEquals(expected, day["steps"]!!.jsonObject["steps"]!!.jsonPrimitive.int)
                assertEquals(expected, trends["steps"]!!.jsonObject["currentSteps"]!!.jsonPrimitive.int)
            }
            val filtered = authorizedGet("/api/v2/steps/daily?date=2026-04-19&provider=withings&includeSource=true").items().single().jsonObject
            assertEquals(2, filtered["steps"]!!.jsonPrimitive.int)
            assertEquals("withings", filtered["source"]!!.jsonObject["provider"]!!.jsonPrimitive.content)
            val firstPage = authorizedGet("/api/v2/steps/daily?limit=1&order=asc").jsonBody()
            val cursor = firstPage["meta"]!!.jsonObject["nextCursor"]!!.jsonPrimitive.content
            val secondPage = authorizedGet("/api/v2/steps/daily?limit=1&order=asc&cursor=$cursor").items()
            assertEquals(
                "2026-04-20",
                secondPage
                    .single()
                    .jsonObject["date"]!!
                    .jsonPrimitive.content,
            )
        }

    @Test
    fun canonicalStepTotalsAgreeAcrossEndpointsOnTimezoneDays() =
        testApplication {
            configureTestApplication()
            val response =
                client.post("/api/v2/ingestion/batches") {
                    authorized()
                    contentType(ContentType.Application.Json)
                    setBody(
                        """{"provider":"withings","providerInstanceId":"withings","batchExternalId":"berlin-steps","ingestedAt":"2026-04-20T10:00:00Z","sourcePayload":{},"records":[{"type":"step_interval","startAt":"2026-04-19T22:30:00Z","endAt":"2026-04-19T23:30:00Z","steps":100}]}""",
                    )
                }
            assertEquals(HttpStatusCode.Created, response.status)

            val zone = "timezone=Europe/Berlin"
            val daily = authorizedGet("/api/v2/steps/daily?fromDate=2026-04-19&toDate=2026-04-20&$zone").items().single().jsonObject
            val dashboard = authorizedGet("/api/v2/dashboard/summary?fromDate=2026-04-20&toDate=2026-04-20&$zone").jsonBody()
            val day = authorizedGet("/api/v2/health/day?date=2026-04-20&$zone&modules=steps").jsonBody()
            val trends = authorizedGet("/api/v2/dashboard/trends?toDate=2026-04-20&periodDays=1&$zone").jsonBody()
            assertEquals("2026-04-20", daily["date"]!!.jsonPrimitive.content)
            assertEquals(100, daily["steps"]!!.jsonPrimitive.int)
            assertEquals(100, dashboard["steps"]!!.jsonObject["steps"]!!.jsonPrimitive.int)
            assertEquals(100, day["steps"]!!.jsonObject["steps"]!!.jsonPrimitive.int)
            assertEquals(100, trends["steps"]!!.jsonObject["currentSteps"]!!.jsonPrimitive.int)
            assertFalse("previousSteps" in trends.getValue("steps").jsonObject)
        }

    @Test
    fun readEndpointsReturnPersistedMetrics() =
        testApplication {
            configureTestApplication()
            ingestMixedBatch()

            val steps =
                authorizedGet("/api/v2/steps?from=2026-04-19T00:00:00Z&to=2026-04-20T00:00:00Z&includeSource=true")
            assertEquals(HttpStatusCode.OK, steps.status)
            assertEquals(1, steps.items().size)
            assertEquals(
                1200,
                steps
                    .items()[0]
                    .jsonObject["steps"]!!
                    .jsonPrimitive.int,
            )
            assertEquals(
                "health_connect",
                steps
                    .items()[0]
                    .jsonObject["source"]!!
                    .jsonObject["provider"]!!
                    .jsonPrimitive.content,
            )

            val daily =
                authorizedGet("/api/v2/steps/daily?fromDate=2026-04-19&toDate=2026-04-19")
            assertEquals(
                1200,
                daily
                    .items()[0]
                    .jsonObject["steps"]!!
                    .jsonPrimitive.int,
            )

            val sleep = authorizedGet("/api/v2/sleep/sessions")
            assertEquals(1, sleep.items().size)
            assertEquals(
                2,
                sleep
                    .items()[0]
                    .jsonObject["stages"]!!
                    .jsonArray.size,
            )

            val body = authorizedGet("/api/v2/metrics/weight")
            assertEquals(1, body.items().size)
            assertEquals(
                "weight",
                body
                    .items()[0]
                    .jsonObject["metricType"]!!
                    .jsonPrimitive.content,
            )

            val heartRate = authorizedGet("/api/v2/metrics/heart_rate")
            assertEquals(1, heartRate.items().size)
            assertEquals(
                "unknown",
                heartRate
                    .items()[0]
                    .jsonObject["context"]!!
                    .jsonPrimitive.content,
            )
            assertEquals(
                62.0,
                heartRate
                    .items()[0]
                    .jsonObject["value"]!!
                    .jsonPrimitive.double,
            )

            val activity = authorizedGet("/api/v2/activity/summaries?fromDate=2026-04-19&toDate=2026-04-19")
            assertEquals(1, activity.items().size)
            assertEquals(
                800.5,
                activity
                    .items()[0]
                    .jsonObject["distanceMeters"]!!
                    .jsonPrimitive.double,
            )
            assertEquals(
                74,
                activity
                    .items()[0]
                    .jsonObject["avgHeartRateBpm"]!!
                    .jsonPrimitive.int,
            )

            val sleepSummary = authorizedGet("/api/v2/sleep/summaries")
            assertEquals(1, sleepSummary.items().size)
            assertEquals(
                88,
                sleepSummary
                    .items()[0]
                    .jsonObject["sleepScore"]!!
                    .jsonPrimitive.int,
            )
            assertEquals(
                52,
                sleepSummary
                    .items()[0]
                    .jsonObject["avgHeartRateBpm"]!!
                    .jsonPrimitive.int,
            )
            assertEquals(
                14.5,
                sleepSummary
                    .items()[0]
                    .jsonObject["avgRespiratoryRateBreathsPerMinute"]!!
                    .jsonPrimitive.double,
            )
            assertEquals(
                13.5,
                sleepSummary
                    .items()[0]
                    .jsonObject["avgWellnessRespiratoryRateBreathsPerMinute"]!!
                    .jsonPrimitive.double,
            )

            val respiratoryRate = authorizedGet("/api/v2/metrics/respiratory_rate")
            assertEquals(1, respiratoryRate.items().size)
            assertEquals(
                14.0,
                respiratoryRate
                    .items()[0]
                    .jsonObject["value"]!!
                    .jsonPrimitive.double,
            )

            val hrv = authorizedGet("/api/v2/metrics/hrv_rmssd")
            assertEquals(1, hrv.items().size)
            assertEquals(
                "hrv_rmssd",
                hrv
                    .items()[0]
                    .jsonObject["metricType"]!!
                    .jsonPrimitive.content,
            )

            val batches = authorizedGet("/api/v2/admin/ingestion/batches")
            assertEquals(1, batches.items().size)
            assertEquals(
                12,
                batches
                    .items()[0]
                    .jsonObject["recordCount"]!!
                    .jsonPrimitive.int,
            )

            val failures = authorizedGet("/api/v2/admin/ingestion/failures")
            assertEquals(0, failures.items().size)
        }

    @Test
    fun readEndpointsValidateRanges() =
        testApplication {
            configureTestApplication()

            val invalidRange =
                authorizedGet("/api/v2/steps?from=2026-04-20T00:00:00Z&to=2026-04-19T00:00:00Z")
            assertEquals(HttpStatusCode.BadRequest, invalidRange.status)
            assertEquals(
                "validation_failed",
                invalidRange
                    .jsonBody()["error"]!!
                    .jsonObject["code"]!!
                    .jsonPrimitive.content,
            )

            listOf("abc", "0", "91").forEach { periodDays ->
                val invalidPeriod = authorizedGet("/api/v2/dashboard/trends?periodDays=$periodDays")
                assertEquals(HttpStatusCode.BadRequest, invalidPeriod.status)
                assertEquals(
                    "periodDays",
                    invalidPeriod
                        .errorDetails()[0]
                        .jsonObject["field"]!!
                        .jsonPrimitive.content,
                )
            }
        }

    @Test
    fun metricCatalogDescribesCurrentReadSurfaces() =
        testApplication {
            configureTestApplication()

            val response = authorizedGet("/api/v2/metrics")
            assertEquals(HttpStatusCode.OK, response.status)
            val items = response.jsonBody()["items"]!!.jsonArray.map { it.jsonObject }
            val metricTypes = items.map { it["metricType"]!!.jsonPrimitive.content }.toSet()
            assertEquals(ScalarMetricRegistry.metricTypes, metricTypes)

            val weight = items.single { it["metricType"]!!.jsonPrimitive.content == "weight" }
            assertEquals("body_measurement", weight["family"]!!.jsonPrimitive.content)
            assertEquals("kg", weight["unit"]!!.jsonPrimitive.content)
            assertEquals(false, weight["supportsSegment"]!!.jsonPrimitive.boolean)

            val heartRate = items.single { it["metricType"]!!.jsonPrimitive.content == "heart_rate" }
            assertEquals("heart_rate", heartRate["family"]!!.jsonPrimitive.content)
            assertEquals("bpm", heartRate["unit"]!!.jsonPrimitive.content)
            assertContains(
                heartRate["contexts"]!!.jsonArray.map { it.jsonPrimitive.content },
                "sleep",
            )
        }

    @Test
    fun healthDayReturnsRequestedMergedModulesWithBucketsAndWholeSleepNights() =
        testApplication {
            configureTestApplication()
            ingestMixedBatch()
            ingestLaterBatch()

            val invalid =
                authorizedGet("/api/v2/health/day?date=bad&timezone=Not/AZone&modules=steps,nope")
            assertEquals(HttpStatusCode.BadRequest, invalid.status)
            assertEquals(
                "validation_failed",
                invalid
                    .jsonBody()["error"]!!
                    .jsonObject["code"]!!
                    .jsonPrimitive.content,
            )

            val allModules = authorizedGet("/api/v2/health/day?date=2026-04-19&timezone=UTC").jsonBody()
            assertEquals(setOf("steps", "heartRate", "weight", "sleep", "workouts"), allModules["modules"]!!.jsonArray.map { it.jsonPrimitive.content }.toSet())

            val stepsOnly =
                authorizedGet("/api/v2/health/day?date=2026-04-19&timezone=UTC&modules=steps")
            assertEquals(HttpStatusCode.OK, stepsOnly.status)
            assertNotNull(stepsOnly.jsonBody()["steps"])
            assertFalse(stepsOnly.jsonBody().containsKey("heartRate"))
            assertFalse(stepsOnly.jsonBody().containsKey("weight"))
            assertFalse(stepsOnly.jsonBody().containsKey("sleep"))

            val response =
                authorizedGet("/api/v2/health/day?date=2026-04-19&timezone=UTC&modules=steps,heartRate,weight,sleep&includeSource=true")
            assertEquals(HttpStatusCode.OK, response.status)
            val body = response.jsonBody()
            assertEquals("2026-04-19", body["date"]!!.jsonPrimitive.content)
            assertEquals("2026-04-19T00:00:00Z", body["from"]!!.jsonPrimitive.content)
            assertEquals("2026-04-20T00:00:00Z", body["to"]!!.jsonPrimitive.content)
            assertEquals(1600, body["steps"]!!.jsonObject["steps"]!!.jsonPrimitive.int)
            assertEquals(96, body["steps"]!!.jsonObject["buckets"]!!.jsonArray.size)
            assertEquals(2, body["heartRate"]!!.jsonObject["count"]!!.jsonPrimitive.int)
            assertEquals(62.0, body["heartRate"]!!.jsonObject["minValue"]!!.jsonPrimitive.double)
            assertEquals("bpm", body["heartRate"]!!.jsonObject["unit"]!!.jsonPrimitive.content)
            assertEquals(
                67.0,
                body["heartRate"]!!
                    .jsonObject["latest"]!!
                    .jsonObject["value"]!!
                    .jsonPrimitive.double,
            )
            assertEquals(
                "health_connect",
                body["heartRate"]!!
                    .jsonObject["latest"]!!
                    .jsonObject["source"]!!
                    .jsonObject["provider"]!!
                    .jsonPrimitive.content,
            )
            assertEquals(
                83.1,
                body["weight"]!!
                    .jsonObject["latest"]!!
                    .jsonObject["value"]!!
                    .jsonPrimitive.double,
            )
            assertFalse(body["weight"]!!.jsonObject.containsKey("previous"))
            assertEquals(2, body["weight"]!!.jsonObject["points"]!!.jsonArray.size)
            assertEquals(12600, body["sleep"]!!.jsonObject["totalDurationSeconds"]!!.jsonPrimitive.long)
            assertEquals(
                "2026-04-18T22:30:00Z",
                body["sleep"]!!
                    .jsonObject["timeline"]!!
                    .jsonArray
                    .first()
                    .jsonObject["startAt"]!!
                    .jsonPrimitive.content,
            )

            val berlin =
                authorizedGet("/api/v2/health/day?date=2026-04-20&timezone=Europe/Berlin&modules=sleep")
            assertEquals("2026-04-19T22:00:00Z", berlin.jsonBody()["from"]!!.jsonPrimitive.content)
            assertEquals("2026-04-20T22:00:00Z", berlin.jsonBody()["to"]!!.jsonPrimitive.content)
        }

    @Test
    fun healthDayHeartRateKeepsDecimalExtremes() =
        testApplication {
            configureTestApplication()
            client.post("/api/v2/ingestion/batches") {
                authorized()
                contentType(ContentType.Application.Json)
                setBody(
                    """{"provider":"health_connect","providerInstanceId":"hc-1","ingestedAt":"2026-05-02T12:00:00Z","sourcePayload":{},"records":[""" +
                        """{"type":"scalar","providerRecordId":"hr-a","measuredAt":"2026-05-02T08:00:00Z","metricType":"heart_rate","value":61.5,"context":"resting"},""" +
                        """{"type":"scalar","providerRecordId":"hr-b","measuredAt":"2026-05-02T09:00:00Z","metricType":"heart_rate","value":72.25,"context":"resting"}]}""",
                )
            }

            val heartRate = authorizedGet("/api/v2/health/day?date=2026-05-02&timezone=UTC&modules=heartRate").jsonBody()["heartRate"]!!.jsonObject

            assertEquals(61.5, heartRate["minValue"]!!.jsonPrimitive.double)
            assertEquals(72.25, heartRate["maxValue"]!!.jsonPrimitive.double)
        }

    @Test
    fun healthDaySleepFallsBackToSessionDurationWithoutStages() =
        testApplication {
            configureTestApplication()
            val ingestion =
                client.post("/api/v2/ingestion/batches") {
                    authorized()
                    contentType(ContentType.Application.Json)
                    setBody("""{"provider":"health_connect","providerInstanceId":"unstaged","ingestedAt":"2026-04-20T10:00:00Z","sourcePayload":{},"records":[{"type":"sleep_session","startAt":"2026-04-19T22:00:00Z","endAt":"2026-04-20T06:00:00Z"}]}""")
                }
            assertEquals(HttpStatusCode.Created, ingestion.status)
            val sleep = authorizedGet("/api/v2/health/day?date=2026-04-20&timezone=UTC&modules=sleep").jsonBody()["sleep"]!!.jsonObject
            assertEquals(28800, sleep["totalDurationSeconds"]!!.jsonPrimitive.long)
        }

    @Test
    fun sleepForADateIncludesEverySessionThatEndedOnIt() =
        testApplication {
            configureTestApplication()
            // Google ingests first, so its source instance gets the lower id.
            for ((provider, startAt, endAt) in listOf(
                Triple("google_health", "2026-04-20T12:00:00Z", "2026-04-20T12:40:00Z"),
                Triple("withings", "2026-04-19T21:00:00Z", "2026-04-20T05:00:00Z"),
            )) {
                val ingestion =
                    client.post("/api/v2/ingestion/batches") {
                        authorized()
                        contentType(ContentType.Application.Json)
                        setBody("""{"provider":"$provider","providerInstanceId":"$provider","ingestedAt":"2026-04-20T13:00:00Z","sourcePayload":{},"records":[{"type":"sleep_session","startAt":"$startAt","endAt":"$endAt"}]}""")
                    }
                assertEquals(HttpStatusCode.Created, ingestion.status)
            }

            assertEquals(2, authorizedGet("/api/v2/sleep/nights?date=2026-04-20&timezone=UTC").items().size)
            val sleep = authorizedGet("/api/v2/health/day?date=2026-04-20&timezone=UTC&modules=sleep").jsonBody()["sleep"]!!.jsonObject
            assertEquals(28800L + 2400L, sleep["totalDurationSeconds"]!!.jsonPrimitive.long)
            val trend = authorizedGet("/api/v2/dashboard/trends?toDate=2026-04-20&periodDays=1&timezone=UTC").jsonBody()["sleep"]!!.jsonObject
            assertEquals(28800L + 2400L, trend["currentAvgSeconds"]!!.jsonPrimitive.long)
        }

    @Test
    fun queryModeEndpointsReturnLatestAndDateSpecificData() =
        testApplication {
            configureTestApplication()
            ingestMixedBatch()
            ingestLaterBatch()

            val latestWeight =
                authorizedGet("/api/v2/metrics/weight?latest=true")
            assertEquals(HttpStatusCode.OK, latestWeight.status)
            assertEquals(1, latestWeight.items().size)
            assertEquals(
                "weight",
                latestWeight
                    .items()[0]
                    .jsonObject["metricType"]!!
                    .jsonPrimitive.content,
            )
            assertEquals(
                83.1,
                latestWeight
                    .items()[0]
                    .jsonObject["value"]!!
                    .jsonPrimitive.double,
            )

            val latestHeartRate =
                authorizedGet("/api/v2/metrics/heart_rate?latest=true")
            assertEquals(1, latestHeartRate.items().size)
            assertEquals(
                67.0,
                latestHeartRate
                    .items()[0]
                    .jsonObject["value"]!!
                    .jsonPrimitive.double,
            )

            val latestSleepSummary =
                authorizedGet("/api/v2/sleep/summaries?latest=true")
            assertEquals(1, latestSleepSummary.items().size)
            assertEquals(
                91,
                latestSleepSummary
                    .items()[0]
                    .jsonObject["sleepScore"]!!
                    .jsonPrimitive.int,
            )

            val datedSteps =
                authorizedGet("/api/v2/steps/daily?date=2026-04-19")
            assertEquals(1, datedSteps.items().size)
            assertEquals(
                "2026-04-19",
                datedSteps
                    .items()[0]
                    .jsonObject["date"]!!
                    .jsonPrimitive.content,
            )
            assertEquals(
                1600,
                datedSteps
                    .items()[0]
                    .jsonObject["steps"]!!
                    .jsonPrimitive.int,
            )

            val invalidDateCombination =
                authorizedGet("/api/v2/steps/daily?date=2026-04-19&fromDate=2026-04-19")
            assertEquals(HttpStatusCode.BadRequest, invalidDateCombination.status)
            assertEquals(
                "validation_failed",
                invalidDateCombination
                    .jsonBody()["error"]!!
                    .jsonObject["code"]!!
                    .jsonPrimitive.content,
            )

            val latestSleep = authorizedGet("/api/v2/sleep/sessions?latest=true")
            assertEquals(1, latestSleep.items().size)
            assertEquals(
                "2026-04-19T22:00:00Z",
                latestSleep
                    .items()[0]
                    .jsonObject["startAt"]!!
                    .jsonPrimitive.content,
            )
            assertEquals(
                1,
                latestSleep
                    .items()[0]
                    .jsonObject["stages"]!!
                    .jsonArray.size,
            )
        }

    @Test
    fun metricListReadsReturnMetadataAndHonorSortOrderLimitAndLatestValidation() =
        testApplication {
            configureTestApplication()
            ingestMixedBatch()
            ingestLaterBatch()

            val descendingHeartRate =
                authorizedGet("/api/v2/metrics/heart_rate?order=desc&limit=1")
            assertEquals(HttpStatusCode.OK, descendingHeartRate.status)
            assertEquals(1, descendingHeartRate.items().size)
            assertEquals(
                67.0,
                descendingHeartRate
                    .items()[0]
                    .jsonObject["value"]!!
                    .jsonPrimitive.double,
            )
            val meta = descendingHeartRate.meta()
            assertEquals(1, meta["count"]!!.jsonPrimitive.int)
            assertEquals(1, meta["limit"]!!.jsonPrimitive.int)
            assertEquals("measuredAt", meta["sort"]!!.jsonPrimitive.content)
            assertEquals("desc", meta["order"]!!.jsonPrimitive.content)
            assertNotNull(meta["nextCursor"])

            val ascendingHeartRate =
                authorizedGet("/api/v2/metrics/heart_rate?order=asc&limit=1")
            assertEquals(
                62.0,
                ascendingHeartRate
                    .items()[0]
                    .jsonObject["value"]!!
                    .jsonPrimitive.double,
            )

            val latestSteps = authorizedGet("/api/v2/steps?latest=true")
            assertEquals(HttpStatusCode.OK, latestSteps.status)
            assertEquals(1, latestSteps.items().size)
            assertEquals(
                400,
                latestSteps
                    .items()[0]
                    .jsonObject["steps"]!!
                    .jsonPrimitive.int,
            )
            assertEquals("desc", latestSteps.meta()["order"]!!.jsonPrimitive.content)
            assertEquals(1, latestSteps.meta()["limit"]!!.jsonPrimitive.int)
            assertFalse(latestSteps.meta().containsKey("nextCursor"))

            val invalidLimit = authorizedGet("/api/v2/metrics/heart_rate?limit=0")
            assertEquals(HttpStatusCode.BadRequest, invalidLimit.status)

            val invalidOrder = authorizedGet("/api/v2/metrics/heart_rate?order=newest")
            assertEquals(HttpStatusCode.BadRequest, invalidOrder.status)
            assertEquals(
                "order",
                invalidOrder
                    .errorDetails()[0]
                    .jsonObject["field"]!!
                    .jsonPrimitive.content,
            )

            val unsupportedLatest =
                authorizedGet("/api/v2/steps/daily?latest=true")
            assertEquals(HttpStatusCode.BadRequest, unsupportedLatest.status)
            assertEquals(
                "latest",
                unsupportedLatest
                    .errorDetails()[0]
                    .jsonObject["field"]!!
                    .jsonPrimitive.content,
            )

            val latestWithLimit =
                authorizedGet("/api/v2/metrics/heart_rate?latest=true&limit=1")
            assertEquals(HttpStatusCode.BadRequest, latestWithLimit.status)
            assertEquals(
                "limit",
                latestWithLimit
                    .errorDetails()[0]
                    .jsonObject["field"]!!
                    .jsonPrimitive.content,
            )

            val latestActivityWithLimit =
                authorizedGet("/api/v2/activity/summaries?latest=true&limit=10")
            assertEquals(HttpStatusCode.BadRequest, latestActivityWithLimit.status)
            assertEquals(
                "limit",
                latestActivityWithLimit
                    .errorDetails()[0]
                    .jsonObject["field"]!!
                    .jsonPrimitive.content,
            )
        }

    @Test
    fun heartRateSummaryAndBodyLatestAliasReturnFocusedMetricViews() =
        testApplication {
            configureTestApplication()
            ingestMixedBatch()
            ingestLaterBatch()

            val summary =
                authorizedGet("/api/v2/metrics/heart_rate/summary?from=2026-04-19T00:00:00Z&to=2026-04-20T00:00:00Z")
            assertEquals(HttpStatusCode.OK, summary.status)
            val summaryBody = summary.jsonBody()
            assertEquals(2, summaryBody["count"]!!.jsonPrimitive.int)
            assertEquals(62.0, summaryBody["minValue"]!!.jsonPrimitive.double)
            assertEquals(67.0, summaryBody["maxValue"]!!.jsonPrimitive.double)
            assertEquals(64.5, summaryBody["avgValue"]!!.jsonPrimitive.double)
            assertEquals(
                67.0,
                summaryBody["latest"]!!.jsonObject["value"]!!.jsonPrimitive.double,
            )

            val emptySummary =
                authorizedGet("/api/v2/metrics/heart_rate/summary?from=2026-04-18T00:00:00Z&to=2026-04-18T01:00:00Z")
            val emptyBody = emptySummary.jsonBody()
            assertEquals(0, emptyBody["count"]!!.jsonPrimitive.int)
            assertFalse(emptyBody.containsKey("minValue"))
            assertFalse(emptyBody.containsKey("maxValue"))
            assertFalse(emptyBody.containsKey("avgValue"))
            assertFalse(emptyBody.containsKey("latest"))

            val latestSummary = authorizedGet("/api/v2/metrics/heart_rate/summary?latest=true")
            assertEquals(HttpStatusCode.BadRequest, latestSummary.status)
            assertEquals(
                "latest",
                latestSummary
                    .errorDetails()[0]
                    .jsonObject["field"]!!
                    .jsonPrimitive.content,
            )

            val latestWeight =
                authorizedGet("/api/v2/metrics/weight?latest=true")
            assertEquals(HttpStatusCode.OK, latestWeight.status)
            assertEquals(
                83.1,
                latestWeight
                    .items()[0]
                    .jsonObject["value"]!!
                    .jsonPrimitive.double,
            )

            val missingMetricType = authorizedGet("/api/v2/metrics/not_a_metric")
            assertEquals(HttpStatusCode.NotFound, missingMetricType.status)
            assertEquals(
                "not_found",
                missingMetricType
                    .jsonBody()["error"]!!
                    .jsonObject["code"]!!
                    .jsonPrimitive.content,
            )
        }

    @Test
    fun scalarSamplesAcrossTypesPageOneMergedList() =
        testApplication {
            configureTestApplication()
            ingestMixedBatch()
            ingestLaterBatch()

            val path = "/api/v2/metrics/samples?metricTypes=weight,body_fat&order=desc&limit=2"
            val firstPage = authorizedGet(path)
            assertEquals(HttpStatusCode.OK, firstPage.status)
            val cursor = firstPage.meta()["nextCursor"]!!.jsonPrimitive.content
            val values = (firstPage.items() + authorizedGet("$path&cursor=$cursor").items()).map { it.jsonObject["value"]!!.jsonPrimitive.double }
            assertEquals(83.1, values.first())
            assertEquals(setOf(83.1, 82.4, 18.2), values.toSet())
            assertEquals(3, values.size)

            val unknown = authorizedGet("/api/v2/metrics/samples?metricTypes=weight,not_a_metric")
            assertEquals(HttpStatusCode.BadRequest, unknown.status)
        }

    @Test
    fun dailyScalarSummariesBucketSamplesByTimezoneDay() =
        testApplication {
            configureTestApplication()
            ingestBoundaryHeartRateBatch()

            val utc =
                authorizedGet("/api/v2/metrics/heart_rate/daily?fromDate=2026-04-19&toDate=2026-04-20")
            assertEquals(HttpStatusCode.OK, utc.status)
            val utcItems = utc.items()
            assertEquals(2, utcItems.size)

            val firstDay = utcItems[0].jsonObject
            assertEquals("2026-04-19", firstDay["date"]!!.jsonPrimitive.content)
            assertEquals(1, firstDay["count"]!!.jsonPrimitive.int)
            assertEquals(60.0, firstDay["avgValue"]!!.jsonPrimitive.double)

            // The 00:00Z sample must land in the next UTC day, not spill back into 04-19.
            val secondDay = utcItems[1].jsonObject
            assertEquals("2026-04-20", secondDay["date"]!!.jsonPrimitive.content)
            assertEquals(2, secondDay["count"]!!.jsonPrimitive.int)
            assertEquals(70.0, secondDay["minValue"]!!.jsonPrimitive.double)
            assertEquals(80.0, secondDay["maxValue"]!!.jsonPrimitive.double)
            assertEquals(75.0, secondDay["avgValue"]!!.jsonPrimitive.double)

            // A non-UTC zone shifts the boundary: all three samples fall on the same local day.
            val newYork =
                authorizedGet(
                    "/api/v2/metrics/heart_rate/daily?date=2026-04-19&timezone=America/New_York",
                )
            assertEquals(HttpStatusCode.OK, newYork.status)
            val nyItems = newYork.items()
            assertEquals(1, nyItems.size)
            assertEquals("2026-04-19", nyItems[0].jsonObject["date"]!!.jsonPrimitive.content)
            assertEquals(3, nyItems[0].jsonObject["count"]!!.jsonPrimitive.int)
            assertEquals(60.0, nyItems[0].jsonObject["minValue"]!!.jsonPrimitive.double)
            assertEquals(80.0, nyItems[0].jsonObject["maxValue"]!!.jsonPrimitive.double)

            // Whole local days: 2026-04-20 in UTC holds the 00:00Z and 00:30Z samples, nothing partial.
            val singleDay = authorizedGet("/api/v2/metrics/heart_rate/daily?date=2026-04-20")
            assertEquals(listOf(2), singleDay.items().map { it.jsonObject["count"]!!.jsonPrimitive.int })
        }

    @Test
    fun dailyMetricsReturnTheBestRankedProvidersValuePerDateWithItsUnit() =
        testApplication {
            configureTestApplication()
            for ((provider, value) in listOf("google_health" to 61.0, "withings" to 58.0)) {
                val response =
                    client.post("/api/v2/ingestion/batches") {
                        authorized()
                        contentType(ContentType.Application.Json)
                        setBody("""{"provider":"$provider","providerInstanceId":"$provider","ingestedAt":"2026-04-20T10:00:00Z","sourcePayload":{},"records":[{"type":"daily_metric","providerRecordId":"rhr-2026-04-19","date":"2026-04-19","metricType":"resting_heart_rate","value":$value}]}""")
                    }
                assertEquals(HttpStatusCode.Created, response.status)
            }

            val restingHeartRate =
                authorizedGet("/api/v2/daily-metrics?metricTypes=resting_heart_rate&date=2026-04-19&includeSource=true").items().single().jsonObject
            assertEquals(61.0, restingHeartRate["value"]!!.jsonPrimitive.double)
            assertEquals("bpm", restingHeartRate["unit"]!!.jsonPrimitive.content)
            assertEquals("google_health", restingHeartRate["source"]!!.jsonObject["provider"]!!.jsonPrimitive.content)
            assertEquals(HttpStatusCode.BadRequest, authorizedGet("/api/v2/daily-metrics?metricTypes=resting_heartrate").status)
        }

    @Test
    fun aDailyMetricRecordIdReusedForAnotherMetricTypeKeepsBothValues() =
        testApplication {
            configureTestApplication()
            for ((metricType, value) in listOf("resting_heart_rate" to 61.0, "nightly_respiratory_rate" to 17.0)) {
                val response =
                    client.post("/api/v2/ingestion/batches") {
                        authorized()
                        contentType(ContentType.Application.Json)
                        setBody("""{"provider":"google_health","providerInstanceId":"google_health","ingestedAt":"2026-04-20T10:00:00Z","sourcePayload":{},"records":[{"type":"daily_metric","providerRecordId":"daily-2026-04-19","date":"2026-04-19","metricType":"$metricType","value":$value}]}""")
                    }
                assertEquals(HttpStatusCode.Created, response.status)
            }

            assertEquals(
                mapOf("resting_heart_rate" to 61.0, "nightly_respiratory_rate" to 17.0),
                authorizedGet("/api/v2/daily-metrics?date=2026-04-19").items().associate {
                    it.jsonObject["metricType"]!!.jsonPrimitive.content to it.jsonObject["value"]!!.jsonPrimitive.double
                },
            )
        }

    @Test
    fun readsRejectQueryParametersTheEndpointDoesNotSupport() =
        testApplication {
            configureTestApplication()

            val response = authorizedGet("/api/v2/activity/summaries?from=2026-04-19T00:00:00Z&limit=5")
            assertEquals(HttpStatusCode.BadRequest, response.status)
            val issues = response.jsonBody()["error"]!!.jsonObject["details"]!!.jsonArray
            assertEquals(
                listOf("from" to "unknown_parameter"),
                issues.map { it.jsonObject["field"]!!.jsonPrimitive.content to it.jsonObject["code"]!!.jsonPrimitive.content },
            )
            // limit is read together with date, not skipped
            assertEquals(HttpStatusCode.OK, authorizedGet("/api/v2/sleep/nights?date=2026-04-19&limit=7").status)
        }

    @Test
    fun dailyScalarSummariesRequireATimeRange() =
        testApplication {
            configureTestApplication()

            val response = authorizedGet("/api/v2/metrics/heart_rate/daily")
            assertEquals(HttpStatusCode.BadRequest, response.status)
            assertEquals(
                "validation_failed",
                response
                    .jsonBody()["error"]!!
                    .jsonObject["code"]!!
                    .jsonPrimitive.content,
            )
        }

    @Test
    fun sleepNightsReturnCompleteSessionsByLocalizedEndDate() =
        testApplication {
            configureTestApplication()
            ingestSleepNightBatch()

            val april20 =
                authorizedGet("/api/v2/sleep/nights?date=2026-04-20&timezone=Europe/Berlin")
            assertEquals(HttpStatusCode.OK, april20.status)
            assertEquals(1, april20.items().size)
            val april20Night = april20.items()[0].jsonObject
            assertEquals("2026-04-20", april20Night["date"]!!.jsonPrimitive.content)
            assertEquals("Europe/Berlin", april20Night["timezone"]!!.jsonPrimitive.content)
            val april20Session = april20Night["session"]!!.jsonObject
            assertEquals(
                "2026-04-19T22:00:00Z",
                april20Session["startAt"]!!.jsonPrimitive.content,
            )
            assertEquals(
                "2026-04-20T06:00:00Z",
                april20Session["endAt"]!!.jsonPrimitive.content,
            )
            assertEquals(1, april20Session["stages"]!!.jsonArray.size)

            val april21 =
                authorizedGet("/api/v2/sleep/nights?date=2026-04-21&timezone=Europe/Berlin")
            assertEquals(HttpStatusCode.OK, april21.status)
            assertEquals(1, april21.items().size)
            val april21Session = april21.items()[0].jsonObject["session"]!!.jsonObject
            assertEquals(
                "2026-04-20T22:00:00Z",
                april21Session["startAt"]!!.jsonPrimitive.content,
            )
            assertEquals(
                "2026-04-21T06:00:00Z",
                april21Session["endAt"]!!.jsonPrimitive.content,
            )

            val rawApril20 =
                authorizedGet("/api/v2/sleep/sessions?from=2026-04-20T00:00:00Z&to=2026-04-21T00:00:00Z")
            assertEquals(HttpStatusCode.OK, rawApril20.status)
            assertEquals(1, rawApril20.items().size)
            assertEquals(
                "2026-04-20T22:00:00Z",
                rawApril20
                    .items()[0]
                    .jsonObject["startAt"]!!
                    .jsonPrimitive.content,
            )
        }

    @Test
    fun sleepNightReadsValidateDateAndTimezoneParameters() =
        testApplication {
            configureTestApplication()

            val invalidTimezone = authorizedGet("/api/v2/sleep/nights?date=2026-04-20&timezone=Not/AZone")
            assertEquals(HttpStatusCode.BadRequest, invalidTimezone.status)
            assertEquals(
                "validation_failed",
                invalidTimezone
                    .jsonBody()["error"]!!
                    .jsonObject["code"]!!
                    .jsonPrimitive.content,
            )

            val invalidCombination =
                authorizedGet("/api/v2/sleep/nights?date=2026-04-20&fromDate=2026-04-20")
            assertEquals(HttpStatusCode.BadRequest, invalidCombination.status)
            assertEquals(
                "validation_failed",
                invalidCombination
                    .jsonBody()["error"]!!
                    .jsonObject["code"]!!
                    .jsonPrimitive.content,
            )

            val invalidRange =
                authorizedGet("/api/v2/sleep/nights?fromDate=2026-04-21&toDate=2026-04-20")
            assertEquals(HttpStatusCode.BadRequest, invalidRange.status)
            assertEquals(
                "validation_failed",
                invalidRange
                    .jsonBody()["error"]!!
                    .jsonObject["code"]!!
                    .jsonPrimitive.content,
            )
        }

    @Test
    fun dashboardSummaryReturnsCompactRangeData() =
        testApplication {
            configureTestApplication()
            ingestMixedBatch()
            ingestLaterBatch()

            val response =
                authorizedGet("/api/v2/dashboard/summary?fromDate=2026-04-19&toDate=2026-04-19")
            assertEquals(HttpStatusCode.OK, response.status)
            val body = response.jsonBody()
            assertEquals(
                1600,
                body["steps"]!!.jsonObject["steps"]!!.jsonPrimitive.int,
            )
            assertEquals(
                2,
                body["steps"]!!.jsonObject["sampleCount"]!!.jsonPrimitive.int,
            )
            assertEquals(
                83.1,
                body["latestWeight"]!!.jsonObject["value"]!!.jsonPrimitive.double,
            )
            assertEquals(
                67.0,
                body["latestHeartRate"]!!.jsonObject["value"]!!.jsonPrimitive.double,
            )
            assertEquals(
                "2026-04-18T22:30:00Z",
                body["lastSleepSession"]!!.jsonObject["startAt"]!!.jsonPrimitive.content,
            )
        }

    @Test
    fun dashboardSummaryUsesSelectedSleepNight() =
        testApplication {
            configureTestApplication()
            ingestSleepNightBatch()

            val april20 =
                authorizedGet("/api/v2/dashboard/summary?fromDate=2026-04-20&toDate=2026-04-20&timezone=Europe/Berlin")
            assertEquals(HttpStatusCode.OK, april20.status)
            assertEquals(
                "2026-04-19T22:00:00Z",
                april20
                    .jsonBody()["lastSleepSession"]!!
                    .jsonObject["startAt"]!!
                    .jsonPrimitive.content,
            )

            val april19 =
                authorizedGet("/api/v2/dashboard/summary?fromDate=2026-04-19&toDate=2026-04-19&timezone=Europe/Berlin")
            assertEquals(HttpStatusCode.OK, april19.status)
            assertFalse(april19.jsonBody().containsKey("lastSleepSession"))
        }

    @Test
    fun dashboardSummaryUsesTimezoneDayBoundaries() =
        testApplication {
            configureTestApplication()
            ingestJustAfterBerlinMidnight("weight", 80.0)

            val berlin = authorizedGet("/api/v2/dashboard/summary?fromDate=2026-04-20&toDate=2026-04-20&timezone=Europe/Berlin").jsonBody()
            val utc = authorizedGet("/api/v2/dashboard/summary?fromDate=2026-04-20&toDate=2026-04-20").jsonBody()
            assertEquals(80.0, berlin["latestWeight"]!!.jsonObject["value"]!!.jsonPrimitive.double)
            assertFalse(utc.containsKey("latestWeight"))
        }

    @Test
    fun trendsKeepMissingPeriodsDistinctFromMeasurements() =
        testApplication {
            configureTestApplication()
            ingestCanonicalConflictBatches()
            val first = authorizedGet("/api/v2/dashboard/trends?toDate=2026-04-19&periodDays=1").jsonBody()
            val gap = authorizedGet("/api/v2/dashboard/trends?toDate=2026-04-20&periodDays=1").jsonBody()

            for ((metric, field) in mapOf("steps" to "Steps", "heartRate" to "AvgBpm", "sleep" to "AvgSeconds")) {
                val before = first.getValue(metric).jsonObject
                val after = gap.getValue(metric).jsonObject
                assertFalse("previous$field" in before)
                assertFalse("current$field" in after)
                assertFalse("percentChange" in before || "percentChange" in after)
                assertEquals(before.getValue("current$field"), after.getValue("previous$field"))
                val missing = after.getValue("currentCoverage").jsonObject
                assertEquals(0, missing.getValue("observedDays").jsonPrimitive.int)
                val recorded = after.getValue("previousCoverage").jsonObject
                assertEquals(1, recorded.getValue("observedDays").jsonPrimitive.int)
                assertEquals("2026-04-19", recorded.getValue("latestDate").jsonPrimitive.content)
                assertEquals(1, recorded.getValue("sources").jsonArray.size)
            }
            assertFalse("avgDailySteps" in gap.getValue("steps").jsonObject)
        }

    @Test
    fun aRecordedZeroCanEndAComparisonButCannotBeItsDenominator() =
        testApplication {
            configureTestApplication()
            val response =
                client.post("/api/v2/ingestion/batches") {
                    authorized()
                    contentType(ContentType.Application.Json)
                    setBody(
                        """
                        {"provider":"health_connect","providerInstanceId":"watch","ingestedAt":"2026-04-21T10:00:00Z","sourcePayload":{},
                         "records":[
                           {"type":"step_interval","startAt":"2026-04-19T23:45:00Z","endAt":"2026-04-20T00:15:00Z","steps":1},
                           {"type":"step_interval","startAt":"2026-04-21T09:00:00Z","endAt":"2026-04-21T09:15:00Z","steps":5}
                         ]}
                        """.trimIndent(),
                    )
                }
            assertEquals(HttpStatusCode.Created, response.status)

            suspend fun steps(
                day: Int,
                period: Int,
            ) = authorizedGet("/api/v2/dashboard/trends?toDate=2026-04-$day&periodDays=$period").jsonBody().getValue("steps").jsonObject

            val zero = steps(20, 1)
            assertEquals(0, zero.getValue("currentSteps").jsonPrimitive.int)
            assertEquals(-100.0, zero.getValue("percentChange").jsonPrimitive.double)
            assertFalse("percentChange" in steps(21, 1))
            val partial = steps(21, 2)
            val previous = partial.getValue("previousCoverage").jsonObject
            assertEquals(1, previous.getValue("observedDays").jsonPrimitive.int)
            assertFalse("percentChange" in partial)
        }

    @Test
    fun aBackupCorrectionToZeroClearsTheIntervalButKeepsTheDayObserved() =
        testApplication {
            configureTestApplication()

            suspend fun upload(records: String) {
                val response =
                    client.post("/api/v2/ingestion/batches") {
                        authorized()
                        contentType(ContentType.Application.Json)
                        setBody(
                            """
                            {"provider":"health_connect","providerInstanceId":"phone","ingestedAt":"2026-04-21T10:00:00Z",
                             "sourcePayload":{"format":"health_connect_export.db"},"records":[$records]}
                            """.trimIndent(),
                        )
                    }
                assertEquals(HttpStatusCode.Created, response.status)
            }

            val at = """"startAt":"2026-04-20T09:00:00Z","endAt":"2026-04-20T09:15:00Z""""
            upload(
                """
                {"type":"step_interval","startAt":"2026-04-19T09:00:00Z","endAt":"2026-04-19T09:15:00Z","steps":5},
                {"type":"data_point","dataType":"steps","providerRecordId":"steps:abc",$at,"data":{"count":7}},
                {"type":"step_interval","providerRecordId":"steps:abc:metric",$at,"steps":7}
                """.trimIndent(),
            )
            upload(
                """
                {"type":"data_point","dataType":"steps","providerRecordId":"steps:abc",$at,"data":{"count":0}},
                {"type":"step_interval_deletion","providerRecordId":"steps:abc:metric","deletedAt":"2026-04-20T09:00:00Z"}
                """.trimIndent(),
            )
            val trend =
                authorizedGet("/api/v2/dashboard/trends?toDate=2026-04-20&periodDays=1")
                    .jsonBody()
                    .getValue("steps")
                    .jsonObject
            assertEquals(0, trend.getValue("currentSteps").jsonPrimitive.int)
            val coverage = trend.getValue("currentCoverage").jsonObject
            assertEquals(1, coverage.getValue("observedDays").jsonPrimitive.int)
            assertEquals(-100.0, trend.getValue("percentChange").jsonPrimitive.double)
        }

    @Test
    fun trendsSkipThePercentageWhileTodayIsStillUnderWay() =
        testApplication {
            configureTestApplication()
            val today = LocalDate.now(ZoneOffset.UTC)
            val yesterday = today.minusDays(1)
            val response =
                client.post("/api/v2/ingestion/batches") {
                    authorized()
                    contentType(ContentType.Application.Json)
                    setBody(
                        """
                        {"provider":"health_connect","providerInstanceId":"watch","ingestedAt":"${today}T00:00:00Z","sourcePayload":{},
                         "records":[
                           {"type":"scalar","metricType":"heart_rate","measuredAt":"${yesterday}T00:00:00Z","value":60},
                           {"type":"scalar","metricType":"heart_rate","measuredAt":"${today}T00:00:00Z","value":65}
                         ]}
                        """.trimIndent(),
                    )
                }
            assertEquals(HttpStatusCode.Created, response.status)
            val trend = authorizedGet("/api/v2/dashboard/trends?periodDays=1").jsonBody().getValue("heartRate").jsonObject
            assertEquals(65.0, trend.getValue("currentAvgBpm").jsonPrimitive.double)
            assertEquals(60.0, trend.getValue("previousAvgBpm").jsonPrimitive.double)
            val coverage = trend.getValue("currentCoverage").jsonObject
            assertFalse(coverage.getValue("periodEnded").jsonPrimitive.boolean)
            assertFalse("percentChange" in trend)
        }

    @Test
    fun dashboardTrendsUseTimezonePeriodBoundaries() =
        testApplication {
            configureTestApplication()
            ingestJustAfterBerlinMidnight("heart_rate", 60.0)

            val berlin = authorizedGet("/api/v2/dashboard/trends?toDate=2026-04-20&periodDays=1&timezone=Europe/Berlin").jsonBody()
            val utc = authorizedGet("/api/v2/dashboard/trends?toDate=2026-04-20&periodDays=1").jsonBody()
            assertEquals(60.0, berlin["heartRate"]!!.jsonObject["currentAvgBpm"]!!.jsonPrimitive.double)
            assertEquals(60.0, utc["heartRate"]!!.jsonObject["previousAvgBpm"]!!.jsonPrimitive.double)
        }

    @Test
    fun readsResolveCrossProviderConflicts() =
        testApplication {
            configureTestApplication()
            ingestCanonicalConflictBatches()

            val steps =
                authorizedGet("/api/v2/steps?from=2026-04-19T00:00:00Z&to=2026-04-20T00:00:00Z&includeSource=true")
            assertEquals(HttpStatusCode.OK, steps.status)
            assertEquals(1, steps.items().size)
            assertEquals(
                1000,
                steps
                    .items()[0]
                    .jsonObject["steps"]!!
                    .jsonPrimitive.int,
            )
            assertEquals(
                "health_connect",
                steps
                    .items()[0]
                    .jsonObject["source"]!!
                    .jsonObject["provider"]!!
                    .jsonPrimitive.content,
            )

            val dashboard =
                authorizedGet("/api/v2/dashboard/summary?fromDate=2026-04-19&toDate=2026-04-19&includeSource=true")
            assertEquals(
                1000,
                dashboard
                    .jsonBody()["steps"]!!
                    .jsonObject["steps"]!!
                    .jsonPrimitive.int,
            )
            assertEquals(
                "health_connect",
                dashboard
                    .jsonBody()["steps"]!!
                    .jsonObject["source"]!!
                    .jsonObject["provider"]!!
                    .jsonPrimitive.content,
            )
            assertEquals(
                81.8,
                dashboard
                    .jsonBody()["latestWeight"]!!
                    .jsonObject["value"]!!
                    .jsonPrimitive.double,
            )
            assertEquals(
                58.0,
                dashboard
                    .jsonBody()["latestHeartRate"]!!
                    .jsonObject["value"]!!
                    .jsonPrimitive.double,
            )

            // Trends read the same canonical layer: across both providers the raw numbers would be
            // 3000 steps, a 59.0 bpm average and a 28950s sleep average.
            val trends = authorizedGet("/api/v2/dashboard/trends?toDate=2026-04-19&periodDays=1").jsonBody()
            assertEquals(1000, trends["steps"]!!.jsonObject["currentSteps"]!!.jsonPrimitive.int)
            assertEquals(1000, trends["steps"]!!.jsonObject["avgDailySteps"]!!.jsonPrimitive.int)
            assertEquals(58.0, trends["heartRate"]!!.jsonObject["currentAvgBpm"]!!.jsonPrimitive.double)
            assertEquals(28800, trends["sleep"]!!.jsonObject["currentAvgSeconds"]!!.jsonPrimitive.int)
            assertEquals(
                81.8,
                trends["weight"]!!
                    .jsonObject["latest"]!!
                    .jsonObject["value"]!!
                    .jsonPrimitive.double,
            )

            val day =
                authorizedGet("/api/v2/health/day?date=2026-04-19&timezone=UTC&modules=steps,heartRate,weight,sleep&includeSource=true")
            assertEquals(
                1000,
                day
                    .jsonBody()["steps"]!!
                    .jsonObject["steps"]!!
                    .jsonPrimitive.int,
            )
            assertEquals(
                "health_connect",
                day
                    .jsonBody()["steps"]!!
                    .jsonObject["source"]!!
                    .jsonObject["provider"]!!
                    .jsonPrimitive.content,
            )
            assertEquals(
                1,
                day
                    .jsonBody()["sleep"]!!
                    .jsonObject["sessions"]!!
                    .jsonArray.size,
            )
            assertEquals(
                "withings",
                day
                    .jsonBody()["sleep"]!!
                    .jsonObject["sessions"]!!
                    .jsonArray[0]
                    .jsonObject["source"]!!
                    .jsonObject["provider"]!!
                    .jsonPrimitive.content,
            )

            val nextDayWeight =
                authorizedGet("/api/v2/health/day?date=2026-04-20&timezone=UTC&modules=weight&includeSource=true")
            val previousWeight = nextDayWeight.jsonBody()["weight"]!!.jsonObject["previous"]!!.jsonObject
            assertEquals(81.8, previousWeight["value"]!!.jsonPrimitive.double)
            assertEquals(
                "withings",
                previousWeight["source"]!!.jsonObject["provider"]!!.jsonPrimitive.content,
            )

            val body =
                authorizedGet("/api/v2/metrics/weight")
            assertEquals(1, body.items().size)
            assertEquals(
                81.8,
                body
                    .items()[0]
                    .jsonObject["value"]!!
                    .jsonPrimitive.double,
            )
        }

    @Test
    fun adminBatchDetailReturnsRecordsAndOptionalPayloads() =
        testApplication {
            configureTestApplication()
            val batchId = ingestMixedBatch()

            val detail =
                authorizedGet("/api/v2/admin/ingestion/batches/$batchId")
            assertEquals(HttpStatusCode.OK, detail.status)
            val body = detail.jsonBody()
            assertEquals(batchId, body["id"]!!.jsonPrimitive.int)
            assertEquals(12, body["recordCount"]!!.jsonPrimitive.int)
            assertEquals(12, body["records"]!!.jsonArray.size)
            assertFalse(body.containsKey("sourcePayload"))
            assertFalse(body.containsKey("normalizedPayload"))
            assertFalse(
                body["records"]!!.jsonArray[0].jsonObject.containsKey("normalizedRecord"),
            )

            val withSource =
                authorizedGet("/api/v2/admin/ingestion/batches/$batchId?includeSourcePayload=true")
            assertEquals(
                "read-batch-1",
                withSource
                    .jsonBody()["sourcePayload"]!!
                    .jsonObject["exportId"]!!
                    .jsonPrimitive.content,
            )

            val withNormalized =
                authorizedGet("/api/v2/admin/ingestion/batches/$batchId?includeNormalizedPayload=true")
            assertEquals(
                "health_connect",
                withNormalized
                    .jsonBody()["normalizedPayload"]!!
                    .jsonObject["provider"]!!
                    .jsonPrimitive.content,
            )
            assertEquals(
                "step_interval",
                withNormalized
                    .jsonBody()["records"]!!
                    .jsonArray[0]
                    .jsonObject["normalizedRecord"]!!
                    .jsonObject["type"]!!
                    .jsonPrimitive.content,
            )

            val missing = authorizedGet("/api/v2/admin/ingestion/batches/999999")
            assertEquals(HttpStatusCode.NotFound, missing.status)
            assertEquals(
                "not_found",
                missing
                    .jsonBody()["error"]!!
                    .jsonObject["code"]!!
                    .jsonPrimitive.content,
            )

            val invalid = authorizedGet("/api/v2/admin/ingestion/batches/not-an-int")
            assertEquals(HttpStatusCode.BadRequest, invalid.status)
            assertEquals(
                "validation_failed",
                invalid
                    .jsonBody()["error"]!!
                    .jsonObject["code"]!!
                    .jsonPrimitive.content,
            )
        }

    private suspend fun ApplicationTestBuilder.ingestMixedBatch(): Int {
        val response =
            client.post("/api/v2/ingestion/batches") {
                authorized()
                contentType(ContentType.Application.Json)
                setBody(mixedPayload())
            }
        assertEquals(HttpStatusCode.Created, response.status)
        return response.jsonBody()["batchId"]!!.jsonPrimitive.int
    }

    private suspend fun ApplicationTestBuilder.ingestBoundaryHeartRateBatch(): Int {
        val response =
            client.post("/api/v2/ingestion/batches") {
                authorized()
                contentType(ContentType.Application.Json)
                setBody(boundaryHeartRatePayload())
            }
        assertEquals(HttpStatusCode.Created, response.status)
        return response.jsonBody()["batchId"]!!.jsonPrimitive.int
    }

    private suspend fun ApplicationTestBuilder.ingestSleepNightBatch(): Int {
        val response =
            client.post("/api/v2/ingestion/batches") {
                authorized()
                contentType(ContentType.Application.Json)
                setBody(sleepNightPayload())
            }
        assertEquals(HttpStatusCode.Created, response.status)
        return response.jsonBody()["batchId"]!!.jsonPrimitive.int
    }

    private suspend fun ApplicationTestBuilder.ingestJustAfterBerlinMidnight(
        metricType: String,
        value: Double,
    ) {
        val response =
            client.post("/api/v2/ingestion/batches") {
                authorized()
                contentType(ContentType.Application.Json)
                setBody("""{"provider":"health_connect","providerInstanceId":"berlin","ingestedAt":"2026-04-20T10:00:00Z","sourcePayload":{},"records":[{"type":"scalar","metricType":"$metricType","measuredAt":"2026-04-19T22:30:00Z","value":$value}]}""")
            }
        assertEquals(HttpStatusCode.Created, response.status)
    }

    private suspend fun ApplicationTestBuilder.ingestLaterBatch(): Int {
        val response =
            client.post("/api/v2/ingestion/batches") {
                authorized()
                contentType(ContentType.Application.Json)
                setBody(laterPayload())
            }
        assertEquals(HttpStatusCode.Created, response.status)
        return response.jsonBody()["batchId"]!!.jsonPrimitive.int
    }

    private suspend fun ApplicationTestBuilder.ingestCanonicalConflictBatches() {
        listOf(canonicalHealthConnectPayload(), canonicalWithingsPayload()).forEach { payload ->
            val response =
                client.post("/api/v2/ingestion/batches") {
                    authorized()
                    contentType(ContentType.Application.Json)
                    setBody(payload)
                }
            assertEquals(HttpStatusCode.Created, response.status)
        }
    }

    private suspend fun ApplicationTestBuilder.authorizedGet(path: String) =
        client.get(path) {
            authorized()
        }

    private suspend fun HttpResponse.items(): JsonArray = jsonBody()["items"]!!.jsonArray

    private suspend fun HttpResponse.meta(): JsonObject = jsonBody()["meta"]!!.jsonObject

    private suspend fun HttpResponse.errorDetails(): JsonArray = jsonBody()["error"]!!.jsonObject["details"]!!.jsonArray

    private fun mixedPayload(): String =
        """
        {
          "provider": "health-connect",
          "providerInstanceId": "pixel-8-health-connect",
          "batchExternalId": "read-batch-1",
          "ingestedAt": "2026-04-19T10:00:00Z",
          "sourcePayload": {
            "exportId": "read-batch-1"
          },
          "records": [
            {
              "type": "step_interval",
              "providerRecordId": "steps-read-1",
              "startAt": "2026-04-19T08:00:00Z",
              "endAt": "2026-04-19T09:00:00Z",
              "steps": 1200
            },
            {
              "type": "sleep_session",
              "providerRecordId": "sleep-read-1",
              "startAt": "2026-04-18T22:30:00Z",
              "endAt": "2026-04-19T06:45:00Z",
              "stages": [
                {
                  "stage": "light",
                  "startAt": "2026-04-18T22:30:00Z",
                  "endAt": "2026-04-19T00:15:00Z"
                },
                {
                  "stage": "deep",
                  "startAt": "2026-04-19T00:15:00Z",
                  "endAt": "2026-04-19T02:00:00Z"
                }
              ]
            },
            {
              "type": "scalar",
              "providerRecordId": "body-read-1:weight",
              "measuredAt": "2026-04-19T07:00:00Z",
              "metricType": "weight",
              "value": 82.4
            },
            {
              "type": "scalar",
              "providerRecordId": "body-read-1:body_fat",
              "measuredAt": "2026-04-19T07:00:00Z",
              "metricType": "body_fat",
              "value": 18.2
            },
            {
              "type": "scalar",
              "providerRecordId": "body-read-1:muscle",
              "measuredAt": "2026-04-19T07:00:00Z",
              "metricType": "muscle",
              "value": 34.7
            },
            {
              "type": "scalar",
              "providerRecordId": "body-read-1:water",
              "measuredAt": "2026-04-19T07:00:00Z",
              "metricType": "water",
              "value": 55.1
            },
            {
              "type": "scalar",
              "providerRecordId": "body-read-1:visceral_fat",
              "measuredAt": "2026-04-19T07:00:00Z",
              "metricType": "visceral_fat",
              "value": 8.0
            },
            {
              "type": "scalar",
              "providerRecordId": "hr-read-1",
              "measuredAt": "2026-04-19T08:30:00Z",
              "metricType": "heart_rate",
              "value": 62
            },
            {
              "type": "activity_summary",
              "providerRecordId": "activity-read-1",
              "date": "2026-04-19",
              "distanceMeters": 800.5,
              "activeEnergyKcal": 310.0,
              "totalEnergyKcal": 2100.0,
              "elevationMeters": 15.0,
              "softMinutes": 20,
              "moderateMinutes": 30,
              "intenseMinutes": 10,
              "activeMinutes": 60,
              "averageHeartRateBpm": 74,
              "minHeartRateBpm": 58,
              "maxHeartRateBpm": 132
            },
            {
              "type": "sleep_summary",
              "providerRecordId": "sleep-summary-read-1",
              "startAt": "2026-04-18T22:30:00Z",
              "endAt": "2026-04-19T06:45:00Z",
              "timeInBedSeconds": 29700,
              "totalSleepSeconds": 21000,
              "lightSleepSeconds": 9000,
              "deepSleepSeconds": 6300,
              "remSleepSeconds": 5700,
              "sleepEfficiencyPercent": 88.5,
              "sleepLatencySeconds": 600,
              "wakeupLatencySeconds": 120,
              "wakeupDurationSeconds": 900,
              "wakeupCount": 2,
              "wasoSeconds": 300,
              "sleepScore": 88,
              "hrAverageBpm": 52,
              "rrAverage": 14.5,
              "respiratoryRhythm": 13.5
            },
            {
              "type": "scalar",
              "providerRecordId": "rr-read-1",
              "measuredAt": "2026-04-19T02:30:00Z",
              "metricType": "respiratory_rate",
              "value": 14,
              "context": "sleep"
            },
            {
              "type": "scalar",
              "providerRecordId": "hrv-read-1",
              "measuredAt": "2026-04-19T02:30:00Z",
              "metricType": "hrv_rmssd",
              "value": 42.5,
              "unit": "ms",
              "context": "sleep"
            }
          ]
        }
        """.trimIndent()

    private fun laterPayload(): String =
        """
        {
          "provider": "health-connect",
          "providerInstanceId": "pixel-8-health-connect",
          "batchExternalId": "read-batch-2",
          "ingestedAt": "2026-04-19T23:00:00Z",
          "sourcePayload": {
            "exportId": "read-batch-2"
          },
          "records": [
            {
              "type": "step_interval",
              "providerRecordId": "steps-read-2",
              "startAt": "2026-04-19T20:00:00Z",
              "endAt": "2026-04-19T21:00:00Z",
              "steps": 400
            },
            {
              "type": "sleep_session",
              "providerRecordId": "sleep-read-2",
              "startAt": "2026-04-19T22:00:00Z",
              "endAt": "2026-04-20T06:00:00Z",
              "stages": [
                {
                  "stage": "light",
                  "startAt": "2026-04-19T22:00:00Z",
                  "endAt": "2026-04-20T06:00:00Z"
                }
              ]
            },
            {
              "type": "scalar",
              "providerRecordId": "body-read-2",
              "measuredAt": "2026-04-19T21:30:00Z",
              "metricType": "weight",
              "value": 83.1
            },
            {
              "type": "scalar",
              "providerRecordId": "hr-read-2",
              "measuredAt": "2026-04-19T21:45:00Z",
              "metricType": "heart_rate",
              "value": 67,
              "context": "resting"
            },
            {
              "type": "sleep_summary",
              "providerRecordId": "sleep-summary-read-2",
              "startAt": "2026-04-18T21:00:00Z",
              "endAt": "2026-04-20T07:00:00Z",
              "timeInBedSeconds": 122400,
              "totalSleepSeconds": 21600,
              "lightSleepSeconds": 9600,
              "deepSleepSeconds": 6600,
              "remSleepSeconds": 5400,
              "sleepEfficiencyPercent": 91.0,
              "sleepLatencySeconds": 480,
              "wakeupLatencySeconds": 90,
              "wakeupDurationSeconds": 600,
              "wakeupCount": 1,
              "wasoSeconds": 240,
              "sleepScore": 91
            }
          ]
        }
        """.trimIndent()

    private fun boundaryHeartRatePayload(): String =
        """
        {
          "provider": "health-connect",
          "providerInstanceId": "pixel-8-health-connect",
          "batchExternalId": "hr-boundary-batch",
          "ingestedAt": "2026-04-20T08:00:00Z",
          "sourcePayload": {
            "exportId": "hr-boundary-batch"
          },
          "records": [
            {
              "type": "scalar",
              "providerRecordId": "hr-boundary-1",
              "measuredAt": "2026-04-19T23:30:00Z",
              "metricType": "heart_rate",
              "value": 60
            },
            {
              "type": "scalar",
              "providerRecordId": "hr-boundary-2",
              "measuredAt": "2026-04-20T00:00:00Z",
              "metricType": "heart_rate",
              "value": 70
            },
            {
              "type": "scalar",
              "providerRecordId": "hr-boundary-3",
              "measuredAt": "2026-04-20T00:30:00Z",
              "metricType": "heart_rate",
              "value": 80
            }
          ]
        }
        """.trimIndent()

    private fun sleepNightPayload(): String =
        """
        {
          "provider": "health-connect",
          "providerInstanceId": "pixel-8-health-connect",
          "batchExternalId": "sleep-night-read-batch",
          "ingestedAt": "2026-04-21T08:00:00Z",
          "sourcePayload": {
            "exportId": "sleep-night-read-batch"
          },
          "records": [
            {
              "type": "sleep_session",
              "providerRecordId": "sleep-night-2026-04-20",
              "startAt": "2026-04-19T22:00:00Z",
              "endAt": "2026-04-20T06:00:00Z",
              "stages": [
                {
                  "stage": "light",
                  "startAt": "2026-04-19T22:00:00Z",
                  "endAt": "2026-04-20T06:00:00Z"
                }
              ]
            },
            {
              "type": "sleep_session",
              "providerRecordId": "sleep-night-2026-04-21",
              "startAt": "2026-04-20T22:00:00Z",
              "endAt": "2026-04-21T06:00:00Z",
              "stages": [
                {
                  "stage": "deep",
                  "startAt": "2026-04-20T22:00:00Z",
                  "endAt": "2026-04-21T06:00:00Z"
                }
              ]
            }
          ]
        }
        """.trimIndent()

    private fun canonicalHealthConnectPayload(): String =
        """
        {
          "provider": "health-connect",
          "providerInstanceId": "pixel-conflict",
          "batchExternalId": "canonical-health-connect",
          "ingestedAt": "2026-04-19T12:00:00Z",
          "sourcePayload": {
            "exportId": "canonical-health-connect"
          },
          "records": [
            {
              "type": "step_interval",
              "providerRecordId": "hc-steps",
              "startAt": "2026-04-19T08:00:00Z",
              "endAt": "2026-04-19T09:00:00Z",
              "steps": 1000
            },
            {
              "type": "sleep_session",
              "providerRecordId": "hc-sleep",
              "startAt": "2026-04-18T22:00:00Z",
              "endAt": "2026-04-19T06:00:00Z",
              "stages": [
                {
                  "stage": "asleep",
                  "startAt": "2026-04-18T22:00:00Z",
                  "endAt": "2026-04-19T06:00:00Z"
                }
              ]
            },
            {
              "type": "scalar",
              "providerRecordId": "hc-body",
              "measuredAt": "2026-04-19T07:00:00Z",
              "metricType": "weight",
              "value": 82.0
            },
            {
              "type": "scalar",
              "providerRecordId": "hc-hr",
              "measuredAt": "2026-04-19T02:00:00Z",
              "metricType": "heart_rate",
              "value": 60,
              "context": "sleep"
            }
          ]
        }
        """.trimIndent()

    private fun canonicalWithingsPayload(): String =
        """
        {
          "provider": "withings",
          "providerInstanceId": "withings-conflict",
          "batchExternalId": "canonical-withings",
          "ingestedAt": "2026-04-19T12:01:00Z",
          "sourcePayload": {
            "exportId": "canonical-withings"
          },
          "records": [
            {
              "type": "step_interval",
              "providerRecordId": "withings-steps",
              "startAt": "2026-04-19T08:00:00Z",
              "endAt": "2026-04-19T09:00:00Z",
              "steps": 2000
            },
            {
              "type": "sleep_session",
              "providerRecordId": "withings-sleep",
              "startAt": "2026-04-18T22:05:00Z",
              "endAt": "2026-04-19T06:05:00Z",
              "stages": [
                {
                  "stage": "light",
                  "startAt": "2026-04-18T22:05:00Z",
                  "endAt": "2026-04-19T01:00:00Z"
                },
                {
                  "stage": "deep",
                  "startAt": "2026-04-19T01:00:00Z",
                  "endAt": "2026-04-19T03:00:00Z"
                },
                {
                  "stage": "rem",
                  "startAt": "2026-04-19T03:00:00Z",
                  "endAt": "2026-04-19T06:05:00Z"
                }
              ]
            },
            {
              "type": "scalar",
              "providerRecordId": "withings-body",
              "measuredAt": "2026-04-19T07:00:00Z",
              "metricType": "weight",
              "value": 81.8
            },
            {
              "type": "scalar",
              "providerRecordId": "withings-hr",
              "measuredAt": "2026-04-19T02:00:20Z",
              "metricType": "heart_rate",
              "value": 58,
              "context": "sleep"
            }
          ]
        }
        """.trimIndent()
}
