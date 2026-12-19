@file:OptIn(io.ktor.utils.io.ExperimentalKtorApi::class)

package me.aquitano.health.api

import io.ktor.http.*
import io.ktor.server.request.*
import io.ktor.server.response.*
import io.ktor.server.routing.*
import io.ktor.server.routing.openapi.*
import me.aquitano.health.api.dto.*
import me.aquitano.health.application.HealthDayQueryService
import me.aquitano.health.application.MorningBriefQueryService
import me.aquitano.health.application.SleepSummaryReadService
import me.aquitano.health.application.TrendQueryService
import me.aquitano.health.application.metric.activity.ActivityQueryService
import me.aquitano.health.application.metric.cardiovascular.CardiovascularQueryService
import me.aquitano.health.application.metric.common.QueryParamSpecs
import me.aquitano.health.application.metric.daily.DailyMetricQueryService
import me.aquitano.health.application.metric.dashboard.DashboardQueryService
import me.aquitano.health.application.metric.details.RecordDetailsQueryService
import me.aquitano.health.application.metric.scalar.ScalarMetricQueryService
import me.aquitano.health.application.metric.sleep.SleepQueryService
import me.aquitano.health.application.metric.steps.StepQueryService
import org.koin.ktor.ext.inject
import java.time.Clock
import kotlin.reflect.typeOf

/** Metric catalog, scalar/structural metric, health-day, and dashboard read routes. */
internal fun Route.readRoutes() {
    val clock by application.inject<Clock>()
    val scalarMetricQueryService by application.inject<ScalarMetricQueryService>()
    val healthDayQueryService by application.inject<HealthDayQueryService>()
    val morningBrief by application.inject<MorningBriefQueryService>()
    val stepQueryService by application.inject<StepQueryService>()
    val activityQueryService by application.inject<ActivityQueryService>()
    val dailyMetricQueryService by application.inject<DailyMetricQueryService>()
    val sleepQueryService by application.inject<SleepQueryService>()
    val sleepSummaryReadService by application.inject<SleepSummaryReadService>()
    val cardiovascularQueryService by application.inject<CardiovascularQueryService>()
    val dashboardQueryService by application.inject<DashboardQueryService>()
    val trendQueryService by application.inject<TrendQueryService>()
    val details by application.inject<RecordDetailsQueryService>()

    get("/api/v2/workouts") {
        call.respondRead { params ->
            val response = details.workouts(params)
            if (call.isAgent) response.copy(items = response.items.map { it.forAgent() }) else response
        }
    }.allowAgentReads().describe {
        operationId = "listWorkouts"
        tag("Read")
        summary = "List workouts with exercises, sets, reps and weights"
        description =
            "Filters by session start. Each source reports its own sessions. Exercise filters return whole matching workouts. Volume sums nonnegative weightKg times reps, including warmups, where both are logged. Use latest=true for the last session."
        exerciseQueryParameters(summary = false)
        errorResponses()
    }
    get("/api/v2/workouts/exercises") {
        call.respondRead { params -> details.exerciseSummaries(params) }
    }.allowAgentReads().describe {
        operationId = "summarizeExercises"
        tag("Read")
        summary = "Summarize logged sets by exercise, template and source"
        description =
            "Returns workout, set and rep counts, heaviest logged weight and total volume. Includes warmups. Negative assistance weights count toward sets and reps only."
        exerciseQueryParameters(summary = true)
        errorResponses()
    }
    get("/api/v2/workouts/progress") {
        call.respondRead { params -> details.progress(params) }
    }.allowAgentReads().describe {
        operationId = "getExerciseProgress"
        tag("Read")
        summary = "Compare working sets for each exercise and source"
        description =
            "Groups the most recent matching workouts by source and exercise template, or by title when no template exists. " +
            "Compares best reps at the same weight and best weight at the same reps for like set types and reported effort. " +
            "Warmups and assisted sets are separate. Notes and unrelated exercises are omitted."
        progressQueryParameters()
        responses {
            HttpStatusCode.OK {
                description = "Progress by exercise"
                content { schema = buildSchema(typeOf<ExerciseProgressResponse>()) }
            }
        }
        errorResponses()
    }
    get("/api/v2/data-points/catalog") {
        call.respondRead { details.catalog() }
    }.allowAgentReads().describe {
        operationId = "listDataPointCoverage"
        tag("Read")
        summary = "List stored data point types, sources, counts and time ranges"
        errorResponses()
    }
    get("/api/v2/data-points") {
        call.respondRead { params -> details.dataPoints(params) }
    }.describe {
        operationId = "listDataPoints"
        tag("Read")
        summary = "Read detailed provider data by type"
        description = "Returns the latest version of each provider record with its original fields and units. See /data-points/catalog for types with data."
        readQueryParameters()
        parameters {
            query("dataType") {
                required = true
                description = "One data type from the data point catalog."
                schema = stringSchema(example = "nutrition-log")
            }
        }
        errorResponses(ownerOnly = true)
    }

    get("/api/v2/metrics") {
        call.respond<MetricTypeCatalogResponse>(scalarMetricQueryService.catalog())
    }.allowAgentReads().describe {
        operationId = "getMetricTypeCatalog"
        tag("Read")
        summary = "List readable scalar metric types"
        description =
            "Returns every scalar metric type the API can serve, with family, unit, segment support, and allowed context values. Structural metrics (steps, sleep, activity, blood pressure) have dedicated endpoints."
        errorResponses()
    }
    get("/api/v2/metrics/samples") {
        call.respondRead { params ->
            scalarMetricQueryService.listAcrossTypes(params)
        }
    }.allowAgentReads().describe {
        operationId = "listScalarSamplesAcrossTypes"
        tag("Read")
        summary = "List scalar samples across several metric types"
        description =
            "Returns one canonical (or `raw=true`) sample list for every metric type in `metricTypes`, ordered by `measuredAt` with the same filters, `latest=true` and cursor pagination as the single-type list. Unknown metric types return 400."
        multiScalarMetricQueryParameters()
        errorResponses()
    }
    get("/api/v2/metrics/{metricType}") {
        call.respondRead { params ->
            scalarMetricQueryService.list(
                call.metricTypePath(),
                params,
            )
        }
    }.allowAgentReads().describe {
        operationId = "listScalarSamples"
        tag("Read")
        summary = "List scalar samples for one metric type"
        description =
            "Returns canonical (cross-provider deduplicated) samples for the metric type; `raw=true` returns every stored sample instead. Supports `latest=true` for the newest matching sample and opaque `cursor` keyset pagination via `meta.nextCursor`. Unknown metric types return 404."
        scalarMetricQueryParameters()
        errorResponses(notFound = true)
    }
    get("/api/v2/metrics/{metricType}/summary") {
        call.respondRead { params ->
            scalarMetricQueryService.summary(
                call.metricTypePath(),
                params,
            )
        }
    }.allowAgentReads().describe {
        operationId = "summarizeScalarSamples"
        tag("Read")
        summary = "Summarize scalar samples for one metric type"
        description =
            "Returns count, minimum, maximum, average, and the latest canonical sample for the metric type within the requested timestamp and source filters. Unknown metric types return 404."
        scalarSummaryQueryParameters()
        errorResponses(notFound = true)
    }
    get("/api/v2/metrics/{metricType}/daily") {
        call.respondRead { params ->
            scalarMetricQueryService.summaryDaily(
                call.metricTypePath(),
                params,
                clock.instant(),
            )
        }
    }.allowAgentReads().describe {
        operationId = "summarizeScalarSamplesDaily"
        tag("Read")
        summary = "Summarize scalar samples per calendar day"
        description =
            "Returns one count/min/max/avg bucket per local calendar day of `timezone` (UTC by default) for the metric type, covering whole days from `fromDate` through `toDate`, or the single `date`. At least one of them is required to bound the scan. Unknown metric types return 404."
        scalarDailySummaryQueryParameters()
        errorResponses(notFound = true)
    }
    get("/api/v2/health/brief") {
        call.respondRead { params -> morningBrief.get(params, clock.instant()) }
    }.allowAgentReads().describe {
        operationId = "getMorningBrief"
        tag("Read")
        summary = "Compare sleep and recovery with the previous seven local dates"
        description =
            "Groups sleep by local wake date. Shows the main session, other sessions and optional daily readings. " +
            "Only compares observations from the same source and measurement method. Intervals alone do not measure time asleep."
        morningBriefQueryParameters()
        responses {
            HttpStatusCode.OK {
                description = "Morning brief"
                content { schema = buildSchema(typeOf<MorningBriefResponse>()) }
            }
        }
        errorResponses()
    }
    get("/api/v2/health/day") {
        call.respondRead { params ->
            val day = healthDayQueryService.getHealthDay(params, clock.instant())
            if (call.isAgent) day.copy(workouts = day.workouts?.map { it.forAgent() }) else day
        }
    }.allowAgentReads().describe {
        operationId = "getHealthDay"
        tag("Read")
        summary = "Get modular one-day health data"
        description =
            "Returns the requested modules for one day in `timezone`. Use provider and providerInstanceId to filter sources, " +
            "and includeSource for provider metadata. Workouts count matching cross-source copies with identical times once. " +
            "Uncertain overlaps remain separate " +
            "and carry possibleDuplicate. The workout summary omits duration for ambiguous days. Use /workouts for all originals."
        healthDayQueryParameters()
        responses {
            HttpStatusCode.OK {
                description = "Requested day modules"
                content {
                    schema = buildSchema(typeOf<HealthDayResponse>())
                }
            }
            commonErrors()
            defaultError()
        }
    }
    get("/api/v2/steps") {
        call.respondRead { params ->
            stepQueryService.listStepSamples(
                params,
            )
        }
    }.allowAgentReads().describeReadOperation(
        operationId = "listStepSamples",
        summary = "List step samples",
        descriptionText = "Returns canonical step samples filtered by timestamp range, source provider, provider instance, source metadata inclusion, item limit, and sort order. Use `latest=true` to return the latest matching sample only.",
    )
    get("/api/v2/steps/daily") {
        call.respondRead { params ->
            stepQueryService.listStepDailySummaries(
                params,
                clock.instant(),
            )
        }
    }.allowAgentReads().describeDailyReadOperation(
        id = "listDailyStepSummaries",
        operationSummary = "List daily step summaries",
        operationDescription =
            "Returns daily step totals for the local days of `timezone` (UTC by default). Use `date` for one day, or `fromDate` and `toDate` for an inclusive date range.",
        localDays = true,
    )
    get("/api/v2/activity/summaries") {
        call.respondRead { params ->
            activityQueryService.listActivitySummaries(
                params,
                clock.instant(),
            )
        }
    }.allowAgentReads().describeDailyReadOperation(
        id = "listActivitySummaries",
        operationSummary = "List activity summaries",
        operationDescription =
            "Returns daily activity summary metrics such as distance, calories, elevation, activity minutes, and daily heart-rate summary values.",
        latestDescription =
            "Return the latest matching activity summary when true. Defaults to false. Cannot be combined with limit, order, or cursor.",
    )
    get("/api/v2/daily-metrics") {
        call.respondRead { params ->
            dailyMetricQueryService.listDailyMetrics(params, clock.instant())
        }
    }.allowAgentReads().describe {
        operationId = "listDailyMetrics"
        tag("Read")
        summary = "List daily metrics"
        description =
            "Returns values a provider computes once per calendar day, such as resting heart rate, nightly HRV, " +
            "oxygen saturation, nightly respiratory rate and nightly skin temperature. Dates are the provider's calendar " +
            "dates; overnight metrics are dated by the morning the night ended."
        dailyMetricQueryParameters()
        errorResponses()
    }
    get("/api/v2/sleep/sessions") {
        call.respondRead { params ->
            sleepQueryService.listSleepSessions(
                params,
            )
        }
    }.allowAgentReads().describeReadOperation(
        operationId = "listSleepSessions",
        summary = "List sleep sessions",
        descriptionText = "Returns sleep sessions with nested stages. Use `latest=true` to return the latest matching session only.",
    )
    get("/api/v2/sleep/nights") {
        call.respondRead { params ->
            sleepQueryService.listSleepNights(
                params,
                clock.instant(),
            )
        }
    }.allowAgentReads().describe {
        operationId = "listSleepNights"
        tag("Read")
        summary = "List sleep nights"
        description =
            "Returns sleep sessions classified by the localized date of `endAt`. Use `timezone` to control night boundaries."
        sleepNightQueryParameters()
        errorResponses()
    }
    get("/api/v2/sleep/summaries") {
        call.respondRead { params ->
            sleepSummaryReadService.list(
                params,
            )
        }
    }.allowAgentReads().describeReadOperation(
        operationId = "listSleepSummaries",
        summary = "List sleep summaries",
        descriptionText = "Returns aggregate sleep summary records such as sleep score, efficiency, latency, wakeups, WASO, and stage-duration totals. Use `latest=true` to return the latest matching summary only.",
    )
    get("/api/v2/blood-pressure") {
        call.respondRead { params ->
            cardiovascularQueryService.listBloodPressure(params)
        }
    }.allowAgentReads().describeReadOperation(
        operationId = "listBloodPressureMeasurements",
        summary = "List blood pressure measurements",
        descriptionText = "Returns paired systolic/diastolic blood-pressure measurements filtered by timestamp and source. Use `latest=true` to return the latest matching measurement only.",
    )

    get("/api/v2/dashboard/summary") {
        call.respondRead { params ->
            dashboardQueryService.dashboardSummary(
                params,
                clock.instant(),
            )
        }
    }.allowAgentReads().describe {
        operationId = "getDashboardSummary"
        tag("Read")
        summary = "Get dashboard summary"
        description =
            "Returns aggregate dashboard data for an inclusive local date range in `timezone` (UTC by default), including total steps and latest matching weight, heart-rate, and sleep values."
        dashboardQueryParameters()
        errorResponses()
    }
    get("/api/v2/dashboard/trends") {
        call.respondRead { params ->
            trendQueryService.dashboardTrends(
                params,
                clock.instant(),
            )
        }
    }.allowAgentReads().describe {
        operationId = "getDashboardTrends"
        tag("Read")
        summary = "Get dashboard trends"
        description =
            "Compares two local date ranges. Coverage lists observed dates as a count, sources and the latest observation " +
            "(bucket end for steps). Missing values are omitted. Percentages require two ended periods with data on " +
            "every date and a nonzero baseline. Weight compares the latest two measurements."
        parameters {
            val periodDays = QueryParamSpecs.periodDays
            query(periodDays.name) {
                description = "Number of days in the comparison period"
                schema =
                    integerSchema(
                        default = periodDays.default,
                        minimum = periodDays.min.toDouble(),
                        maximum = periodDays.max.toDouble(),
                        example = 7,
                    )
            }
            query("toDate") {
                description = "End date of current period (ISO-8601 date); defaults to today"
                schema = stringSchema(format = "date", example = "2026-05-30")
            }
            query("timezone") {
                description = "IANA timezone that defines today and the local-day boundaries of both periods. Defaults to UTC."
                schema = stringSchema(default = "UTC", example = "Europe/Berlin")
            }
        }
        errorResponses()
    }
}

private fun WorkoutResponse.forAgent(): WorkoutResponse =
    copy(
        notes = null,
        details = null,
        exercises = exercises.map { it.copy(notes = null) },
    )
