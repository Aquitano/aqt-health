package me.aquitano.health.application.metric.sleep.repository

import me.aquitano.health.api.dto.SleepSummaryResponse
import me.aquitano.health.api.dto.SourceMetadataResponse
import me.aquitano.health.application.metric.common.keysetFetchLimit
import me.aquitano.health.application.metric.common.repository.BaseMetricReadRepository
import me.aquitano.health.application.metric.common.repository.ReadFilters
import me.aquitano.health.infrastructure.database.tables.CanonicalSleepSummariesTable
import me.aquitano.health.infrastructure.database.tables.SleepSummariesTable
import org.jetbrains.exposed.v1.core.*
import org.jetbrains.exposed.v1.jdbc.selectAll

class CanonicalSleepSummaryDerivationRepository : BaseMetricReadRepository() {
    internal fun summariesByWakeTime(filters: ReadFilters): List<SleepSummaryResponse> {
        val table = SleepSummariesTable
        val where = timestampConditions(filters, table.sourceInstanceId, table.endAt) ?: return emptyList()
        return table
            .selectAll()
            .where(where)
            .orderBy(table.id)
            .toList()
            .mapWithSource(table.sourceInstanceId, filters.includeSource, ::toSleepSummaryResponse)
    }

    /** The canonical view hides a summary where a better-ranked or newer one overlaps it. See V38. */
    fun listCanonicalSleepSummaries(filters: ReadFilters): List<SleepSummaryResponse> {
        val where =
            timestampConditions(
                filters = filters,
                sourceInstanceIdColumn = CanonicalSleepSummariesTable.sourceInstanceId,
                fromColumn = CanonicalSleepSummariesTable.startAt,
            ) ?: return emptyList()

        val keyset =
            timestampKeyset(
                filters.cursor,
                filters.order,
                CanonicalSleepSummariesTable.endAt,
                SleepSummariesTable.id,
            )
        return CanonicalSleepSummariesTable
            .innerJoin(SleepSummariesTable, { sleepSummaryId }, { SleepSummariesTable.id })
            .selectAll()
            .where(keyset?.let { where and it } ?: where)
            .orderBy(
                CanonicalSleepSummariesTable.endAt to filters.sortOrder(),
                SleepSummariesTable.id to filters.sortOrder(),
            ).limit(keysetFetchLimit(filters.limit))
            .toList()
            .mapWithSource(SleepSummariesTable.sourceInstanceId, filters.includeSource, ::toSleepSummaryResponse)
    }

    private fun toSleepSummaryResponse(
        row: ResultRow,
        source: SourceMetadataResponse?,
    ): SleepSummaryResponse =
        SleepSummaryResponse(
            id = row[SleepSummariesTable.id].value,
            startAt = row[SleepSummariesTable.startAt].toInstant().toString(),
            endAt = row[SleepSummariesTable.endAt].toInstant().toString(),
            timeInBedSeconds = row[SleepSummariesTable.timeInBedSeconds],
            totalSleepSeconds = row[SleepSummariesTable.totalSleepSeconds],
            lightSleepSeconds = row[SleepSummariesTable.lightSleepSeconds],
            deepSleepSeconds = row[SleepSummariesTable.deepSleepSeconds],
            remSleepSeconds = row[SleepSummariesTable.remSleepSeconds],
            sleepEfficiencyPercent = row[SleepSummariesTable.sleepEfficiencyPercent],
            sleepLatencySeconds = row[SleepSummariesTable.sleepLatencySeconds],
            wakeupLatencySeconds = row[SleepSummariesTable.wakeupLatencySeconds],
            wakeupDurationSeconds = row[SleepSummariesTable.wakeupDurationSeconds],
            wakeupCount = row[SleepSummariesTable.wakeupCount],
            wasoSeconds = row[SleepSummariesTable.wasoSeconds],
            sleepScore = row[SleepSummariesTable.sleepScore],
            remEpisodeCount = row[SleepSummariesTable.remEpisodesCount],
            outOfBedCount = row[SleepSummariesTable.outOfBedCount],
            awakeDurationSeconds = row[SleepSummariesTable.awakeDurationSeconds],
            overnightHrvRmssdMs = row[SleepSummariesTable.overnightHrvRmssd],
            avgWellnessRespiratoryRateBreathsPerMinute = row[SleepSummariesTable.respiratoryRhythm],
            breathingQuality = row[SleepSummariesTable.breathingQuality],
            snoringDurationSeconds = row[SleepSummariesTable.snoringDurationSeconds],
            apneaHypopneaIndex = row[SleepSummariesTable.apneaHypopneaIndex],
            movementScore = row[SleepSummariesTable.movementScore],
            snoringEpisodeCount = row[SleepSummariesTable.snoringEpisodeCount],
            avgHeartRateBpm = row[SleepSummariesTable.hrAverageBpm],
            minHeartRateBpm = row[SleepSummariesTable.hrMinBpm],
            maxHeartRateBpm = row[SleepSummariesTable.hrMaxBpm],
            avgRespiratoryRateBreathsPerMinute = row[SleepSummariesTable.rrAverage],
            minRespiratoryRateBreathsPerMinute = row[SleepSummariesTable.rrMin],
            maxRespiratoryRateBreathsPerMinute = row[SleepSummariesTable.rrMax],
            source = source,
        )
}
