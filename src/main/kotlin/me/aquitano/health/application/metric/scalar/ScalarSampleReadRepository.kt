package me.aquitano.health.application.metric.scalar

import me.aquitano.health.api.dto.SourceMetadataResponse
import me.aquitano.health.application.metric.common.keysetFetchLimit
import me.aquitano.health.application.metric.common.repository.BaseMetricReadRepository
import me.aquitano.health.application.metric.common.repository.LocalDayOf
import me.aquitano.health.application.metric.common.repository.ReadFilters
import me.aquitano.health.application.metric.common.repository.TimeFilterMode
import me.aquitano.health.application.metric.common.repository.TrendDay
import me.aquitano.health.domain.ScalarMetricTypes
import me.aquitano.health.infrastructure.database.tables.CanonicalScalarSamplesView
import me.aquitano.health.infrastructure.database.tables.MetricCatalogTable
import me.aquitano.health.infrastructure.database.tables.ScalarSamplesTable
import org.jetbrains.exposed.v1.core.JoinType
import org.jetbrains.exposed.v1.core.Op
import org.jetbrains.exposed.v1.core.ResultRow
import org.jetbrains.exposed.v1.core.SortOrder
import org.jetbrains.exposed.v1.core.and
import org.jetbrains.exposed.v1.core.avg
import org.jetbrains.exposed.v1.core.count
import org.jetbrains.exposed.v1.core.eq
import org.jetbrains.exposed.v1.core.inList
import org.jetbrains.exposed.v1.core.max
import org.jetbrains.exposed.v1.core.min
import org.jetbrains.exposed.v1.core.sum
import org.jetbrains.exposed.v1.jdbc.select
import org.jetbrains.exposed.v1.jdbc.selectAll
import java.time.ZoneId

/**
 * Reads for all point-in-time scalar metrics. `canonical = true` reads through the
 * canonical_scalar_samples view (cross-provider dedup, see V37 and V44); `canonical = false`
 * reads every stored sample.
 */
class ScalarSampleReadRepository : BaseMetricReadRepository() {
    fun list(
        filters: ReadFilters,
        metricTypes: Set<String>,
        canonical: Boolean,
    ): Pair<List<ScalarSampleRow>, Map<Int, SourceMetadataResponse>> {
        val table = source(canonical)
        val where =
            timestampConditions(
                filters = filters,
                sourceInstanceIdColumn = table.sourceInstanceId,
                fromColumn = table.measuredAt,
            ) ?: return emptyReadResult()

        val keyset = timestampKeyset(filters.cursor, filters.order, table.measuredAt, table.idColumn)
        val rows =
            table.query
                .selectAll()
                .where(where and (table.metricType inList metricTypes) and (keyset ?: Op.TRUE))
                .orderBy(
                    table.measuredAt to filters.sortOrder(),
                    table.idColumn to filters.sortOrder(),
                ).limit(keysetFetchLimit(filters.limit))
                .map(table::toRow)
        return rows to
            sourceMetadata(
                rows.map { it.sourceInstanceId }.toSet(),
                filters.includeSource,
            )
    }

    fun latest(
        filters: ReadFilters,
        metricTypes: Set<String>,
        canonical: Boolean,
        mode: TimeFilterMode = TimeFilterMode.StartAtInRange,
    ): Pair<ScalarSampleRow?, Map<Int, SourceMetadataResponse>> {
        val table = source(canonical)
        val where =
            timestampConditions(
                filters = filters,
                sourceInstanceIdColumn = table.sourceInstanceId,
                fromColumn = table.measuredAt,
                mode = mode,
            ) ?: return emptyLatestResult()

        val row =
            table.query
                .selectAll()
                .where(where and (table.metricType inList metricTypes))
                .orderBy(
                    table.measuredAt to SortOrder.DESC,
                    table.idColumn to SortOrder.DESC,
                ).limit(1)
                .map(table::toRow)
                .singleOrNull()
        return row to
            sourceMetadata(
                listOfNotNull(row?.sourceInstanceId).toSet(),
                filters.includeSource,
            )
    }

    fun latestBefore(
        filters: ReadFilters,
        metricTypes: Set<String>,
        canonical: Boolean,
    ): Pair<ScalarSampleRow?, Map<Int, SourceMetadataResponse>> = latest(filters, metricTypes, canonical, mode = TimeFilterMode.BeforeFrom)

    fun summarize(
        filters: ReadFilters,
        metricTypes: Set<String>,
        canonical: Boolean,
    ): ScalarSummaryRow {
        val table = source(canonical)
        val where =
            timestampConditions(
                filters = filters,
                sourceInstanceIdColumn = table.sourceInstanceId,
                fromColumn = table.measuredAt,
            ) ?: return ScalarSummaryRow(0, null, null, null)

        val countExpression = table.valueColumn.count()
        val minExpression = table.valueColumn.min()
        val maxExpression = table.valueColumn.max()
        val avgExpression = table.valueColumn.avg()
        return table.query
            .select(countExpression, minExpression, maxExpression, avgExpression)
            .where(where and (table.metricType inList metricTypes))
            .single()
            .let {
                ScalarSummaryRow(
                    count = it[countExpression].toInt(),
                    minValue = it[minExpression],
                    maxValue = it[maxExpression],
                    avgValue = it[avgExpression]?.toDouble(),
                )
            }
    }

    internal fun heartRateTrendDays(filters: ReadFilters): List<TrendDay> {
        val table = CanonicalScalarSamplesView
        val where = timestampConditions(filters, table.sourceInstanceId, table.measuredAt) ?: return emptyList()
        val day = LocalDayOf(table.measuredAt, filters.timezone)
        val total = table.value.sum()
        val latest = table.measuredAt.max()
        val count = table.value.count()
        return table
            .select(day, table.sourceInstanceId, total, latest, count)
            .where(where and (table.metricType eq ScalarMetricTypes.HEART_RATE))
            .groupBy(day, table.sourceInstanceId)
            .map { TrendDay(it[day], it[table.sourceInstanceId], it[latest]!!.toInstant(), it[total]!!, it[count]) }
    }

    /** Per-day min/max/avg/count for the range, bucketed by the calendar day of [zone]. */
    fun summarizeDaily(
        filters: ReadFilters,
        metricTypes: Set<String>,
        canonical: Boolean,
        zone: ZoneId,
    ): List<ScalarDailySummaryRow> {
        val table = source(canonical)
        val where =
            timestampConditions(
                filters = filters,
                sourceInstanceIdColumn = table.sourceInstanceId,
                fromColumn = table.measuredAt,
            ) ?: return emptyList()

        val dayExpression = LocalDayOf(table.measuredAt, zone)
        val countExpression = table.valueColumn.count()
        val minExpression = table.valueColumn.min()
        val maxExpression = table.valueColumn.max()
        val avgExpression = table.valueColumn.avg()
        return table.query
            .select(dayExpression, countExpression, minExpression, maxExpression, avgExpression)
            .where(where and (table.metricType inList metricTypes))
            .groupBy(dayExpression)
            .orderBy(dayExpression to SortOrder.ASC)
            .map {
                ScalarDailySummaryRow(
                    date = it[dayExpression],
                    count = it[countExpression].toInt(),
                    minValue = it[minExpression],
                    maxValue = it[maxExpression],
                    avgValue = it[avgExpression]?.toDouble(),
                )
            }
    }

    private fun source(canonical: Boolean): ScalarSource = if (canonical) canonicalSource else rawSource

    /** Adapts the raw table and the canonical view to one column vocabulary. */
    private interface ScalarSource {
        val query: org.jetbrains.exposed.v1.core.ColumnSet
        val sourceInstanceId: org.jetbrains.exposed.v1.core.Column<Int>
        val measuredAt: org.jetbrains.exposed.v1.core.Column<java.time.OffsetDateTime>
        val metricType: org.jetbrains.exposed.v1.core.Column<String>
        val valueColumn: org.jetbrains.exposed.v1.core.Column<Double>
        val idColumn: org.jetbrains.exposed.v1.core.Expression<*>

        fun toRow(row: ResultRow): ScalarSampleRow
    }

    // The unit lives only in metric_catalog (see V22), so raw reads join it to expose the
    // same shape the canonical view already does.
    private val rawScalarSamples =
        ScalarSamplesTable.join(
            MetricCatalogTable,
            JoinType.INNER,
            onColumn = ScalarSamplesTable.metricType,
            otherColumn = MetricCatalogTable.metricType,
        )

    private val rawSource =
        object : ScalarSource {
            override val query get() = rawScalarSamples
            override val sourceInstanceId get() = ScalarSamplesTable.sourceInstanceId
            override val measuredAt get() = ScalarSamplesTable.measuredAt
            override val metricType get() = ScalarSamplesTable.metricType
            override val valueColumn get() = ScalarSamplesTable.value
            override val idColumn get() = ScalarSamplesTable.id

            override fun toRow(row: ResultRow): ScalarSampleRow =
                ScalarSampleRow(
                    id = row[ScalarSamplesTable.id].value,
                    sourceInstanceId = row[ScalarSamplesTable.sourceInstanceId],
                    measuredAt = row[ScalarSamplesTable.measuredAt].toInstant(),
                    metricType = row[ScalarSamplesTable.metricType],
                    value = row[ScalarSamplesTable.value],
                    unit = row[MetricCatalogTable.unit],
                    context = row[ScalarSamplesTable.context],
                    segment = row[ScalarSamplesTable.segment],
                )
        }

    private val canonicalSource =
        object : ScalarSource {
            override val query get() = CanonicalScalarSamplesView
            override val sourceInstanceId get() = CanonicalScalarSamplesView.sourceInstanceId
            override val measuredAt get() = CanonicalScalarSamplesView.measuredAt
            override val metricType get() = CanonicalScalarSamplesView.metricType
            override val valueColumn get() = CanonicalScalarSamplesView.value
            override val idColumn get() = CanonicalScalarSamplesView.id

            override fun toRow(row: ResultRow): ScalarSampleRow =
                ScalarSampleRow(
                    id = row[CanonicalScalarSamplesView.id],
                    sourceInstanceId = row[CanonicalScalarSamplesView.sourceInstanceId],
                    measuredAt = row[CanonicalScalarSamplesView.measuredAt].toInstant(),
                    metricType = row[CanonicalScalarSamplesView.metricType],
                    value = row[CanonicalScalarSamplesView.value],
                    unit = row[CanonicalScalarSamplesView.unit],
                    context = row[CanonicalScalarSamplesView.context],
                    segment = row[CanonicalScalarSamplesView.segment],
                )
        }
}
