package me.aquitano.health.application

import me.aquitano.health.api.dto.*
import me.aquitano.health.application.metric.common.QueryParams
import me.aquitano.health.application.metric.common.repository.ReadFilters
import me.aquitano.health.application.metric.daily.repository.DailyMetricReadRepository
import me.aquitano.health.application.metric.sleep.repository.*
import me.aquitano.health.domain.DailyMetricTypes
import me.aquitano.health.domain.MetricFamilies
import me.aquitano.health.domain.roundToScalarPrecision
import me.aquitano.health.infrastructure.database.suspendDbTransaction
import me.aquitano.health.shared.SortDirection
import org.jetbrains.exposed.v1.jdbc.Database
import java.time.Duration
import java.time.Instant
import java.time.LocalDate
import java.time.ZoneId
import java.util.TreeMap
import kotlin.math.roundToLong

private const val BASELINE_DAYS = 7
private val dailyRanks =
    MetricCatalogBootstrap.providerRanks
        .getValue(MetricFamilies.DAILY_METRIC)
        .withIndex()
        .associate { it.value to it.index }
private val recoveryMetrics = setOf(DailyMetricTypes.RESTING_HEART_RATE, DailyMetricTypes.NIGHTLY_HRV_RMSSD)

class MorningBriefQueryService(
    private val database: Database,
    private val sleep: SleepRepository,
    private val summaries: CanonicalSleepSummaryDerivationRepository,
    private val daily: DailyMetricReadRepository,
) {
    suspend fun get(
        params: QueryParams,
        now: Instant,
    ): MorningBriefResponse {
        val zone = params.timezone()
        val date = params.dateOrToday("date", now, zone) ?: now.atZone(zone).toLocalDate()
        val start = date.minusDays(BASELINE_DAYS.toLong())
        val filters =
            ReadFilters(
                fromDate = start,
                toDate = date,
                timezone = zone,
                provider = params.optional("provider"),
                providerInstanceId = params.optional("providerInstanceId"),
                includeSource = true,
                limit = Int.MAX_VALUE,
                order = SortDirection.Asc,
            )

        // Copies of one session can end on opposite sides of local midnight.
        val sleepFilters =
            filters.copy(
                from = start.minusDays(1).atStartOfDay(zone).toInstant(),
                to = date.plusDays(2).atStartOfDay(zone).toInstant(),
            )
        val readings =
            suspendDbTransaction(db = database) {
                val sessions = sleep.sessionsByWakeTime(sleepFilters)
                Readings(
                    sessions,
                    sleep.stagesForSessions(sessions.map { it.id }),
                    sleep.sourceMetadataFor(sessions.mapTo(mutableSetOf()) { it.sourceInstanceId }),
                    summaries.summariesByWakeTime(sleepFilters),
                    daily.listBySource(filters, recoveryMetrics),
                )
            }
        return MorningBriefResponse(date.toString(), zone.id, BASELINE_DAYS, readings.sleepOn(start, date, zone), readings.dailyOn(date))
    }
}

private data class Readings(
    val recordings: List<SleepSessionRow>,
    val stages: Map<Int, List<SleepStageRow>>,
    val sources: Map<Int, SourceMetadataResponse>,
    val summaries: List<SleepSummaryResponse>,
    val metrics: List<DailyMetricResponse>,
) {
    fun dailyOn(date: LocalDate): List<BriefDailyMetric> {
        val currentDate = date.toString()
        val (today, previous) = metrics.partition { it.date == currentDate }
        val history = previous.groupBy { it.metricType to it.source }
        val selected = today.sortedBy { dailyRanks[it.source?.provider] ?: Int.MAX_VALUE }.distinctBy { it.metricType }
        return selected.map { item ->
            val values = history[item.metricType to item.source].orEmpty().map { it.value }
            BriefDailyMetric(
                metricType = item.metricType,
                value = item.value,
                unit = item.unit,
                comparableDays = values.size,
                previousAvgValue = values.takeIf { it.isNotEmpty() }?.average()?.roundToScalarPrecision(),
                source = requireNotNull(item.source),
            )
        }
    }

    fun sleepOn(
        start: LocalDate,
        date: LocalDate,
        zone: ZoneId,
    ): BriefSleep {
        fun nights(rows: List<Session>) =
            distinctSessions(rows)
                .groupBy { LocalDate.ofInstant(it.span.end, zone) }
                .filterKeys { it in start..date }

        val rows = sessions()
        val sessions = nights(rows)
        val today = sessions[date].orEmpty()
        val main = today.firstOrNull()
        val previous =
            if (main?.asleep == null) {
                emptyList()
            } else {
                val sameSource = rows.filter { it.span.source == main.span.source }
                val history = if (sameSource.size == rows.size) sessions else nights(sameSource)
                history.filterKeys { it < date }.values.mapNotNull { day ->
                    val prior = day.first()
                    prior.asleep?.takeIf { prior.basis == main.basis }
                }
            }
        val average = previous.takeIf { it.isNotEmpty() }?.average()?.roundToLong()
        return BriefSleep(
            mainSession = main?.response(),
            otherSessions = today.drop(1).map { it.response() },
            latestWakeDate = sessions.keys.maxOrNull()?.toString(),
            comparableNights = previous.size,
            previousAvgSleepSeconds = average,
            deltaSeconds = average?.let { main?.asleep?.minus(it) },
        )
    }

    private fun sessions(): List<Session> {
        val bySpan =
            summaries.associateByTo(mutableMapOf()) {
                Span(Instant.parse(it.startAt), Instant.parse(it.endAt), requireNotNull(it.source))
            }
        val recorded =
            recordings.map { row ->
                val span = Span(row.startAt, row.endAt, sources.getValue(row.sourceInstanceId))
                Session(span, bySpan.remove(span), stages[row.id].orEmpty())
            }
        return recorded + bySpan.map { (span, summary) -> Session(span, summary, emptyList()) }
    }
}

private data class Span(
    val start: Instant,
    val end: Instant,
    val source: SourceMetadataResponse,
)

private class Session(
    val span: Span,
    val summary: SleepSummaryResponse?,
    private val stages: List<SleepStageRow>,
) {
    val duration = Duration.between(span.start, span.end).seconds
    private val measured = summary?.totalSleepSeconds ?: measuredSleep(stages)
    private val inBed = summary?.timeInBedSeconds
    private val inconsistent =
        (inBed != null && inBed > duration) || (measured != null && measured > (inBed ?: duration))
    val asleep = measured.takeUnless { inconsistent }
    val basis =
        when {
            inconsistent -> SleepBasis.Inconsistent
            summary?.totalSleepSeconds != null -> SleepBasis.Summary
            asleep != null -> SleepBasis.Stages
            else -> SleepBasis.Interval
        }

    private fun measuredSleep(stages: List<SleepStageRow>): Long? {
        var cursor = span.start
        var seconds = 0L
        for (stage in stages) {
            if (stage.startAt != cursor) return null
            when (stage.stage) {
                "light", "deep", "rem", "asleep" -> seconds += stage.durationSeconds
                "awake" -> Unit
                else -> return null
            }
            cursor = stage.endAt
        }
        return seconds.takeIf { cursor == span.end }
    }

    fun withSummaryFrom(other: Session): Session {
        val candidate = other.summary ?: return this
        if (span.source != other.span.source || other.inconsistent || inconsistent) return this
        val overlap = Duration.between(maxOf(span.start, other.span.start), minOf(span.end, other.span.end)).seconds
        if (overlap * 2 <= duration) return this
        val total = summary?.totalSleepSeconds ?: candidate.totalSleepSeconds?.takeIf { it <= (inBed ?: duration) }
        val merged =
            (summary ?: candidate).copy(
                totalSleepSeconds = total,
                timeInBedSeconds = inBed ?: candidate.timeInBedSeconds?.takeIf { it >= (total ?: measured ?: 0L) },
                overnightHrvRmssdMs = summary?.overnightHrvRmssdMs ?: candidate.overnightHrvRmssdMs,
            )
        return if (merged == summary) this else Session(span, merged, stages)
    }

    fun response() =
        BriefSession(
            startAt = span.start.toString(),
            endAt = span.end.toString(),
            intervalSeconds = duration,
            timeInBedSeconds = inBed.takeUnless { inconsistent },
            totalSleepSeconds = asleep,
            basis = basis,
            overnightHrvRmssdMs = summary?.overnightHrvRmssdMs,
            source = span.source,
        )
}

// Only a retained record can displace a shorter one, even across local midnight.
private fun distinctSessions(rows: List<Session>): List<Session> {
    val preference =
        compareByDescending<Session> { it.duration }
            .thenByDescending { it.basis == SleepBasis.Summary }
            .thenByDescending { it.asleep != null }
    val retained = TreeMap<Instant, Session>()
    for (row in rows.sortedWith(preference)) {
        val (start, end) = row.span
        val previous = retained.floorEntry(start)?.value?.takeIf { it.span.end > start }
        val next = retained.higherEntry(start)?.value?.takeIf { it.span.start < end }
        if (previous == null && next == null) {
            retained[start] = row
        } else if (row.summary != null) {
            for (recording in listOfNotNull(previous, next)) {
                retained[recording.span.start] = recording.withSummaryFrom(row)
            }
        }
    }
    return retained.values.sortedWith(preference)
}
