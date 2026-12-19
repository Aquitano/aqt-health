package me.aquitano.health.application

import me.aquitano.health.api.dto.*
import me.aquitano.health.application.metric.common.QueryParamSpecs
import me.aquitano.health.application.metric.common.QueryParams
import me.aquitano.health.application.metric.common.repository.ReadFilters
import me.aquitano.health.application.metric.common.repository.TrendDay
import me.aquitano.health.application.metric.scalar.ScalarSampleReadRepository
import me.aquitano.health.application.metric.scalar.toScalarResponse
import me.aquitano.health.application.metric.sleep.repository.SleepRepository
import me.aquitano.health.application.metric.steps.repository.CanonicalStepDerivationRepository
import me.aquitano.health.domain.BodyMetricTypes
import me.aquitano.health.infrastructure.database.suspendDbTransaction
import me.aquitano.health.shared.SortDirection
import org.jetbrains.exposed.v1.jdbc.Database
import java.time.Instant
import java.time.LocalDate
import java.time.ZoneId
import kotlin.math.roundToInt
import kotlin.math.roundToLong

/** Dashboard trend aggregates. Every read goes through the canonical layer so the numbers agree
 * with the day and dashboard endpoints when more than one provider is connected. */
class TrendQueryService(
    private val database: Database,
    private val stepRepository: CanonicalStepDerivationRepository,
    private val sleepRepository: SleepRepository,
    private val scalarRepository: ScalarSampleReadRepository,
) {
    suspend fun dashboardTrends(
        params: QueryParams,
        now: Instant,
    ): DashboardTrendsResponse {
        val periodDays = params.int(QueryParamSpecs.periodDays)
        val timezone = params.timezone()
        val today = now.atZone(timezone).toLocalDate()
        val toDate = params.date("toDate") ?: today
        val fromDate = toDate.minusDays(periodDays - 1L)
        val previousFrom = fromDate.minusDays(periodDays.toLong())
        val filters =
            ReadFilters(
                fromDate = previousFrom,
                toDate = toDate,
                timezone = timezone,
                from = previousFrom.atStartOfDay(timezone).toInstant(),
                to = toDate.plusDays(1).atStartOfDay(timezone).toInstant(),
                provider = null,
                providerInstanceId = null,
                includeSource = true,
                limit = Int.MAX_VALUE,
                order = SortDirection.Asc,
            )

        val data =
            suspendDbTransaction(db = database) {
                val steps = stepRepository.trendDays(filters)
                val heartRate = scalarRepository.heartRateTrendDays(filters)
                val sleep = sleepRepository.trendDays(filters)
                val sources = (steps + heartRate + sleep).mapTo(mutableSetOf()) { it.sourceInstanceId }
                TrendData(steps, heartRate, sleep, scalarRepository.sourceMetadataFor(sources), weightTrend(toDate, timezone))
            }

        fun periods(days: List<TrendDay>): Periods? {
            if (days.isEmpty()) return null
            val (current, previous) = days.partition { it.date >= fromDate }
            return Periods(
                Period(current, data.sources, toDate < today),
                Period(previous, data.sources, fromDate <= today),
                periodDays,
            )
        }

        return DashboardTrendsResponse(
            periodDays = periodDays,
            toDate = toDate.toString(),
            timezone = timezone.id,
            steps = periods(data.steps)?.steps(),
            heartRate = periods(data.heartRate)?.heartRate(),
            sleep = periods(data.sleep)?.sleep(),
            weight = data.weight,
        )
    }

    private fun weightTrend(
        toDate: LocalDate,
        timezone: ZoneId,
    ): WeightTrend? {
        val metricTypes = setOf(BodyMetricTypes.WEIGHT)
        val (current, _) =
            scalarRepository.latestBefore(
                latestBeforeFilters(toDate.plusDays(1).atStartOfDay(timezone).toInstant()),
                metricTypes,
                canonical = true,
            )
        if (current == null) return null
        val (previous, _) =
            scalarRepository.latestBefore(
                latestBeforeFilters(current.measuredAt),
                metricTypes,
                canonical = true,
            )
        val delta = if (previous != null) roundToOneDecimal(current.value - previous.value) else null
        val sourceMetadata =
            scalarRepository.sourceMetadataFor(
                setOfNotNull(current.sourceInstanceId, previous?.sourceInstanceId),
            )
        val currentResponse = current.toScalarResponse(sourceMetadata)
        val previousResponse = previous?.toScalarResponse(sourceMetadata)

        return WeightTrend(
            latest = currentResponse,
            previous = previousResponse,
            delta = delta,
            percentChange = percentChange(current.value, previous?.value),
        )
    }

    private fun latestBeforeFilters(before: Instant): ReadFilters =
        ReadFilters(
            from = before,
            to = null,
            provider = null,
            providerInstanceId = null,
            includeSource = false,
            limit = 1,
            order = SortDirection.Desc,
        )
}

private data class TrendData(
    val steps: List<TrendDay>,
    val heartRate: List<TrendDay>,
    val sleep: List<TrendDay>,
    val sources: Map<Int, SourceMetadataResponse>,
    val weight: WeightTrend?,
)

private class Period(
    days: List<TrendDay>,
    sources: Map<Int, SourceMetadataResponse>,
    ended: Boolean,
) {
    val sampleCount = days.sumOf { it.sampleCount }
    val coverage =
        TrendCoverage(
            observedDays = days.mapTo(mutableSetOf()) { it.date }.size,
            observationCount = sampleCount,
            periodEnded = ended,
            latestDate = days.maxOfOrNull { it.date }?.toString(),
            latestAt = days.maxOfOrNull { it.latestAt }?.toString(),
            sources = days.mapTo(sortedSetOf()) { it.sourceInstanceId }.map(sources::getValue),
        )
    val total = days.takeIf { it.isNotEmpty() }?.sumOf { it.total }

    fun averageNight() = total?.let { (it / coverage.observedDays).roundToLong() }
}

private class Periods(
    private val current: Period,
    private val previous: Period,
    private val periodDays: Int,
) {
    private fun change(
        value: Number?,
        baseline: Number?,
    ): Double? {
        if (!current.coverage.periodEnded || current.coverage.observedDays != periodDays || previous.coverage.observedDays != periodDays) return null
        return percentChange(value?.toDouble(), baseline?.toDouble())
    }

    fun steps(): StepsTrend {
        val steps = current.total?.roundToInt()
        val baseline = previous.total?.roundToInt()
        return StepsTrend(
            currentSteps = steps,
            previousSteps = baseline,
            percentChange = change(steps, baseline),
            avgDailySteps = steps?.div(current.coverage.observedDays),
            currentCoverage = current.coverage,
            previousCoverage = previous.coverage,
        )
    }

    fun heartRate(): HeartRateTrend {
        val average = current.total?.div(current.sampleCount)
        val baseline = previous.total?.div(previous.sampleCount)
        return HeartRateTrend(
            currentAvgBpm = average?.let(::roundToOneDecimal),
            previousAvgBpm = baseline?.let(::roundToOneDecimal),
            percentChange = change(average, baseline),
            currentCoverage = current.coverage,
            previousCoverage = previous.coverage,
        )
    }

    fun sleep(): SleepTrend {
        val average = current.averageNight()
        val baseline = previous.averageNight()
        return SleepTrend(
            currentAvgSeconds = average,
            previousAvgSeconds = baseline,
            percentChange = change(average, baseline),
            currentCoverage = current.coverage,
            previousCoverage = previous.coverage,
        )
    }
}

private fun percentChange(
    current: Double?,
    previous: Double?,
): Double? {
    if (current == null || previous == null || previous == 0.0) return null
    return roundToOneDecimal(((current - previous) / previous) * 100.0)
}

private fun roundToOneDecimal(value: Double): Double = (value * 10.0).roundToInt() / 10.0
