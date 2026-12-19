@file:OptIn(ExperimentalKtorApi::class)

package me.aquitano.health.api

import io.ktor.openapi.*
import io.ktor.utils.io.*
import me.aquitano.external.hevy.HEVY_PROVIDER_CODE
import me.aquitano.external.withings.WITHINGS_PROVIDER_CODE
import me.aquitano.health.api.dto.HealthDayModuleName
import me.aquitano.health.application.metric.common.IntParamSpec
import me.aquitano.health.application.metric.common.QueryParamSpecs
import me.aquitano.health.domain.BatchStatus
import me.aquitano.health.domain.BodyMetricTypes
import me.aquitano.health.domain.DailyMetricRegistry
import me.aquitano.health.domain.DailyMetricTypes
import me.aquitano.health.domain.ScalarMetricTypes
import me.aquitano.health.shared.SortDirection

private const val ReadCursorExample =
    "eyJzIjoiMjAyNi0wNC0wMlQwODowNTowMFoiLCJpZCI6MTIzLCJvIjoiYXNjIn0"
private const val DateCursorExample =
    "eyJzIjoiMjAyNi0wNC0wMiIsImlkIjoxMjMsIm8iOiJhc2MifQ"
private const val AdminCursorExample =
    "eyJzIjoiMjAyNi0wNC0wMlQwODoxNTozMFoiLCJpZCI6MTIzLCJvIjoiZGVzYyJ9"
private const val CursorDescription =
    "Opaque cursor from `meta.nextCursor` for the next page. Must be used with the same order."

internal fun Operation.Builder.providerCodePath() {
    parameters {
        path("providerCode") {
            description =
                "Provider code. Hevy uses a server API key. Only Google Health and Withings have OAuth routes."
            schema =
                stringSchema(
                    enumValues =
                        listOf(
                            "google-health",
                            HEVY_PROVIDER_CODE,
                            WITHINGS_PROVIDER_CODE,
                        ),
                    example = WITHINGS_PROVIDER_CODE,
                )
        }
    }
}

internal fun Operation.Builder.idempotencyKeyHeader() {
    parameters {
        header("Idempotency-Key") {
            description =
                "Optional client-generated key that makes the request idempotent. Repeating a request with the same key returns the result of the first request instead of performing the work again."
            schema = stringSchema(example = "9b2f4a1e-manual-sync-2026-07-07")
        }
    }
}

internal fun Operation.Builder.readQueryParameters() {
    instantRangeParameters(
        fromDescription = "Inclusive start timestamp in ISO 8601 format with a UTC offset.",
        toDescription = "Exclusive end timestamp in ISO 8601 format with a UTC offset.",
    )
    providerFilterParameters()
    latestParameter(
        "Return the latest matching item when true. Defaults to false. Cannot be combined with limit, order, or cursor.",
    )
    orderParameter("Sort direction. Defaults to ${QueryParamSpecs.order.default.wireName}. Use desc for newest-first reads.")
    limitParameter(
        spec = QueryParamSpecs.readLimit,
        description = defaultLimitDescription(QueryParamSpecs.readLimit),
        example = 100,
    )
    cursorParameter(CursorDescription, example = ReadCursorExample)
}

internal fun Operation.Builder.scalarMetricQueryParameters() {
    metricTypePathParameter()
    scalarListQueryParameters()
}

internal fun Operation.Builder.multiScalarMetricQueryParameters() {
    parameters {
        query("metricTypes") {
            description = "Required comma-separated scalar metric types from the metric catalog."
            required = true
            schema = stringSchema(example = "${BodyMetricTypes.WEIGHT},${BodyMetricTypes.BODY_FAT}")
        }
    }
    scalarListQueryParameters()
}

private fun Operation.Builder.scalarListQueryParameters() {
    readQueryParameters()
    parameters {
        query(QueryParamSpecs.raw.name) {
            description =
                "Return raw stored samples instead of canonical cross-provider samples. Defaults to false."
            schema = booleanSchema(default = QueryParamSpecs.raw.default, example = false)
        }
    }
}

internal fun Operation.Builder.exerciseQueryParameters(summary: Boolean) {
    if (summary) {
        instantRangeParameters("Inclusive workout start timestamp.", "Exclusive workout start timestamp.")
        providerFilterParameters()
    } else {
        readQueryParameters()
    }
    parameters {
        query("exercise") {
            description = "Case-insensitive substring of an exercise title."
            schema = stringSchema(example = "bench press")
        }
        query("exerciseTemplateId") {
            description = "Match the exact exercise template, even if the title changed."
            schema = stringSchema(example = "79D0BB3A")
        }
    }
}

internal fun Operation.Builder.progressQueryParameters() {
    exerciseQueryParameters(summary = true)
    limitParameter(QueryParamSpecs.progressLimit, "Maximum number of matching workouts, newest first. Defaults to 12.", 6)
}

internal fun Operation.Builder.scalarSummaryQueryParameters() {
    metricTypePathParameter()
    instantRangeParameters(
        fromDescription = "Inclusive start timestamp.",
        toDescription = "Exclusive end timestamp.",
    )
    providerFilterParameters(
        includeSourceDescription =
            "Include source provider metadata in the nested latest item. Defaults to false.",
    )
}

internal fun Operation.Builder.scalarDailySummaryQueryParameters() {
    metricTypePathParameter()
    dateRangeQueryParameters("local date")
    timezoneParameter(
        description = "IANA timezone that defines `today` and the calendar-day buckets. Defaults to UTC.",
        default = "UTC",
    )
    providerFilterParameters(
        includeSourceDescription =
            "Accepted for parity with other reads; daily summaries carry no source metadata.",
    )
}

internal fun Operation.Builder.dailyMetricQueryParameters() {
    parameters {
        query("metricTypes") {
            description =
                "Comma-separated daily metric types. Defaults to every type: ${DailyMetricRegistry.metricTypes.joinToString(", ")}."
            schema = stringSchema(example = "${DailyMetricTypes.RESTING_HEART_RATE},${DailyMetricTypes.NIGHTLY_HRV_RMSSD}")
        }
    }
    dailyQueryParameters(localDays = false)
}

internal fun Operation.Builder.dailyQueryParameters(localDays: Boolean) {
    providerFilterParameters()
    orderParameter("Sort direction. Defaults to ${QueryParamSpecs.order.default.wireName}. Use desc for newest-first reads.")
    limitParameter(
        spec = QueryParamSpecs.readLimit,
        description = defaultLimitDescription(QueryParamSpecs.readLimit),
        example = 100,
    )
    cursorParameter(CursorDescription, example = DateCursorExample)
    if (localDays) {
        dateRangeQueryParameters("local date")
        timezoneParameter("IANA timezone that defines `today` and the local-day boundaries of each total. Defaults to UTC.")
    } else {
        dateRangeQueryParameters("provider calendar date")
    }
}

internal fun Operation.Builder.sleepNightQueryParameters() {
    parameters {
        query("date") {
            description =
                "Exact sleep night date or `today`. Matches the localized date of session endAt and cannot be combined with fromDate or toDate."
            schema =
                stringSchema(format = JsonFormatDate, example = ExampleDate)
        }
        query("fromDate") {
            description =
                "Inclusive local sleep-night start date based on session endAt."
            schema =
                stringSchema(format = JsonFormatDate, example = ExampleFromDate)
        }
        query("toDate") {
            description =
                "Inclusive local sleep-night end date based on session endAt."
            schema =
                stringSchema(format = JsonFormatDate, example = ExampleToDate)
        }
    }
    timezoneParameter("IANA timezone used to classify endAt dates. Defaults to UTC.")
    providerFilterParameters()
    limitParameter(
        spec = QueryParamSpecs.readLimit,
        description = defaultLimitDescription(QueryParamSpecs.readLimit),
        example = 7,
    )
    orderParameter(
        "Sort direction. Defaults to ${QueryParamSpecs.order.default.wireName}. Use desc for most recent sleep nights first.",
    )
    cursorParameter(CursorDescription, example = DateCursorExample)
}

internal fun Operation.Builder.dashboardQueryParameters() {
    parameters {
        query("fromDate") {
            description = "Inclusive local start date for dashboard summaries."
            required = true
            schema =
                stringSchema(format = JsonFormatDate, example = ExampleFromDate)
        }
        query("toDate") {
            description = "Inclusive local end date for dashboard summaries."
            required = true
            schema =
                stringSchema(format = JsonFormatDate, example = ExampleToDate)
        }
    }
    timezoneParameter(
        description = "IANA timezone that defines the local-day boundaries of fromDate and toDate and the last sleep night. Defaults to UTC.",
        default = "UTC",
    )
    providerFilterParameters(
        providerDescription =
            "Source provider filter applied to summary metric lookups.",
        providerInstanceDescription =
            "Source provider account or instance filter applied to summary metric lookups.",
        includeSourceDescription =
            "Include source provider metadata for nested latest items. Defaults to false.",
    )
}

internal fun Operation.Builder.morningBriefQueryParameters() {
    parameters {
        query("date") {
            description = "Local wake date in YYYY-MM-DD format or `today`. Defaults to today."
            schema = stringSchema(example = ExampleDate)
        }
        query("provider") {
            description = "Source provider filter."
            schema = stringSchema(example = WITHINGS_PROVIDER_CODE)
        }
        query("providerInstanceId") {
            description = "Source account filter."
            schema = stringSchema(example = ExampleProviderInstanceId)
        }
    }
    timezoneParameter("Time zone that defines the local wake date. Defaults to UTC.", default = "UTC")
}

internal fun Operation.Builder.healthDayQueryParameters() {
    parameters {
        query("date") {
            description = "Required local date in YYYY-MM-DD format or `today`."
            required = true
            schema = stringSchema(format = JsonFormatDate, example = ExampleDate)
        }
    }
    timezoneParameter(
        description = "IANA timezone used to convert the local day into UTC boundaries. Defaults to UTC.",
        default = "UTC",
    )
    parameters {
        query("modules") {
            val moduleNames = HealthDayModuleName.entries.map { it.wireName }
            description =
                "Comma-separated module list. Defaults to every module. Supported values: ${moduleNames.joinToString(", ")}."
            schema = stringSchema(example = moduleNames.joinToString(","))
        }
    }
    providerFilterParameters(
        includeSourceDescription =
            "Include source provider metadata on point-level objects where available. Defaults to false.",
    )
}

internal fun Operation.Builder.adminQueryParameters(statusFilter: Boolean) {
    if (statusFilter) {
        parameters {
            query("status") {
                description = "Batch status filter."
                schema =
                    stringSchema(
                        enumValues = BatchStatus.entries.map { it.stored },
                        example = BatchStatus.Failed.stored,
                    )
            }
        }
    }
    instantRangeParameters(
        fromDescription = "Inclusive received-at start timestamp.",
        toDescription = "Exclusive received-at end timestamp.",
    )
    limitParameter(
        spec = QueryParamSpecs.adminLimit,
        description =
            "Maximum number of items. Defaults to ${QueryParamSpecs.adminLimit.default} and cannot exceed " +
                "${QueryParamSpecs.adminLimit.max} for admin list endpoints.",
        example = 50,
    )
    cursorParameter(
        "Opaque cursor from `meta.nextCursor` for the next page. Admin batch lists are sorted by receivedAt desc.",
        example = AdminCursorExample,
    )
}

private fun Operation.Builder.dateRangeQueryParameters(label: String) {
    parameters {
        query("date") {
            description =
                "Exact $label or `today`. Cannot be combined with fromDate or toDate."
            schema =
                stringSchema(format = JsonFormatDate, example = ExampleDate)
        }
        query("fromDate") {
            description = "Inclusive $label start date."
            schema =
                stringSchema(format = JsonFormatDate, example = ExampleFromDate)
        }
        query("toDate") {
            description = "Inclusive $label end date."
            schema =
                stringSchema(format = JsonFormatDate, example = ExampleToDate)
        }
    }
}

private fun Operation.Builder.metricTypePathParameter() {
    parameters {
        path("metricType") {
            description = "Scalar metric type from the metric catalog."
            schema = stringSchema(example = ScalarMetricTypes.HEART_RATE)
        }
    }
}

private fun Operation.Builder.instantRangeParameters(
    fromDescription: String,
    toDescription: String,
) {
    parameters {
        query("from") {
            description = fromDescription
            schema =
                stringSchema(
                    format = JsonFormatDateTime,
                    example = ExampleFromAt,
                )
        }
        query("to") {
            description = toDescription
            schema =
                stringSchema(format = JsonFormatDateTime, example = ExampleToAt)
        }
    }
}

private fun Operation.Builder.providerFilterParameters(
    providerDescription: String = "Source provider filter.",
    providerInstanceDescription: String = "Source provider account or instance filter.",
    includeSourceDescription: String =
        "Include source provider metadata in each item. Defaults to false.",
) {
    parameters {
        query("provider") {
            description = providerDescription
            schema = stringSchema(example = WITHINGS_PROVIDER_CODE)
        }
        query("providerInstanceId") {
            description = providerInstanceDescription
            schema = stringSchema(example = ExampleProviderInstanceId)
        }
        query(QueryParamSpecs.includeSource.name) {
            description = includeSourceDescription
            schema =
                booleanSchema(
                    default = QueryParamSpecs.includeSource.default,
                    example = false,
                )
        }
    }
}

private fun Operation.Builder.latestParameter(latestDescription: String) {
    parameters {
        query(QueryParamSpecs.latest.name) {
            description = latestDescription
            schema = booleanSchema(default = QueryParamSpecs.latest.default, example = true)
        }
    }
}

private fun Operation.Builder.orderParameter(orderDescription: String) {
    parameters {
        query(QueryParamSpecs.order.name) {
            description = orderDescription
            schema =
                stringSchema(
                    enumValues = SortDirection.entries.map { it.wireName },
                    default = QueryParamSpecs.order.default.wireName,
                    example = SortDirection.Desc.wireName,
                )
        }
    }
}

private fun Operation.Builder.limitParameter(
    spec: IntParamSpec,
    description: String,
    example: Int,
) {
    val limitDescription = description
    parameters {
        query(spec.name) {
            this.description = limitDescription
            schema =
                integerSchema(
                    default = spec.default,
                    minimum = spec.min.toDouble(),
                    maximum = spec.max.toDouble(),
                    example = example,
                )
        }
    }
}

private fun Operation.Builder.cursorParameter(
    cursorDescription: String,
    example: String,
) {
    parameters {
        query("cursor") {
            description = cursorDescription
            schema = stringSchema(example = example)
        }
    }
}

private fun Operation.Builder.timezoneParameter(
    description: String,
    default: String? = null,
) {
    val timezoneDescription = description
    parameters {
        query("timezone") {
            this.description = timezoneDescription
            schema = stringSchema(default = default, example = "Europe/Berlin")
        }
    }
}

private fun defaultLimitDescription(spec: IntParamSpec): String = "Maximum number of items. Defaults to ${spec.default} and cannot exceed ${spec.max}."
