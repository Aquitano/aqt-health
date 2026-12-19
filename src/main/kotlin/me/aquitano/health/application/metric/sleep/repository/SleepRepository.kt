package me.aquitano.health.application.metric.sleep.repository

import me.aquitano.health.api.dto.SourceMetadataResponse
import me.aquitano.health.application.metric.common.keysetFetchLimit
import me.aquitano.health.application.metric.common.repository.*
import me.aquitano.health.application.metric.common.repository.BaseMetricReadRepository
import me.aquitano.health.application.metric.common.repository.LocalDayOf
import me.aquitano.health.infrastructure.database.tables.*
import org.jetbrains.exposed.v1.core.*
import org.jetbrains.exposed.v1.core.inList
import org.jetbrains.exposed.v1.jdbc.*
import java.time.LocalDate
import java.time.ZoneId
import kotlin.math.roundToLong

class SleepRepository : BaseMetricReadRepository() {
    internal fun sessionsByWakeTime(filters: ReadFilters): List<SleepSessionRow> {
        val table = SleepSessionsTable
        val where = timestampConditions(filters, table.sourceInstanceId, table.endAt) ?: return emptyList()
        return table
            .selectAll()
            .where(where)
            .orderBy(table.id)
            .map(::toSleepSessionRow)
    }

    /**
     * Sleep nights are not stored: a night is the canonical sleep session labelled with the
     * local date it ended on, so the label is computed in the requested timezone at read time
     * and the session id doubles as the night id for cursor pagination.
     */
    fun listCanonicalSleepNights(filters: ReadFilters): Triple<List<SleepNightRow>, Map<Int, List<SleepStageRow>>, Map<Int, SourceMetadataResponse>> {
        val sourceIds = filters.sourceInstanceIds()
        if (sourceIds.hasNoMatchingSources()) return emptyTripleReadResult()

        val nightDate = LocalDayOf(CanonicalSleepSessionsTable.endAt, filters.timezone)
        val conditions =
            listOfNotNull(
                filters.fromDate?.let { nightDate greaterEq it },
                filters.toDate?.let { nightDate lessEq it },
                sourceIds?.let { CanonicalSleepSessionsTable.sourceInstanceId inList it },
                dateKeyset(filters.cursor, filters.order, nightDate, CanonicalSleepSessionsTable.id),
            )

        val nights =
            CanonicalSleepSessionsTable
                .innerJoin(SleepSessionsTable)
                .select(SleepSessionsTable.columns + nightDate)
                .where { combineConditions(conditions) }
                .orderBy(
                    nightDate to filters.sortOrder(),
                    CanonicalSleepSessionsTable.id to filters.sortOrder(),
                ).limit(keysetFetchLimit(filters.limit))
                .map {
                    val session = toSleepSessionRow(it)
                    SleepNightRow(
                        id = session.id,
                        date = it[nightDate].toString(),
                        timezone = filters.timezone.id,
                        session = session,
                    )
                }
        val stagesBySession = stagesForSessions(nights.map { it.session.id })
        val metadata =
            sourceMetadata(
                nights.map { it.session.sourceInstanceId }.toSet(),
                filters.includeSource,
            )
        return Triple(nights, stagesBySession, metadata)
    }

    /** Average, over the nights in the range, of the summed duration of the sessions /sleep/nights returns for each night. */
    fun avgNightlySleepSeconds(
        fromDate: LocalDate,
        toDate: LocalDate,
        timezone: ZoneId,
    ): Long? {
        val nightDate = LocalDayOf(CanonicalSleepSessionsTable.endAt, timezone)
        val nightTotal = SleepSessionsTable.durationSeconds.sum()
        return CanonicalSleepSessionsTable
            .innerJoin(SleepSessionsTable)
            .select(nightDate, nightTotal)
            .where { (nightDate greaterEq fromDate) and (nightDate lessEq toDate) }
            .groupBy(nightDate)
            .mapNotNull { it[nightTotal] }
            .takeIf { it.isNotEmpty() }
            ?.average()
            ?.roundToLong()
    }

    private fun toSleepStageRow(row: ResultRow): SleepStageRow =
        SleepStageRow(
            stage = row[SleepStagesTable.stage],
            startAt = row[SleepStagesTable.startAt].toInstant(),
            endAt = row[SleepStagesTable.endAt].toInstant(),
            durationSeconds = row[SleepStagesTable.durationSeconds],
        )

    fun stagesForSessions(sessionIds: Collection<Int>): Map<Int, List<SleepStageRow>> {
        if (sessionIds.isEmpty()) return emptyMap()
        return SleepStagesTable
            .selectAll()
            .where { SleepStagesTable.sleepSessionId inList sessionIds }
            .orderBy(SleepStagesTable.startAt to SortOrder.ASC)
            .groupBy(
                keySelector = { it[SleepStagesTable.sleepSessionId] },
                valueTransform = ::toSleepStageRow,
            )
    }
}
