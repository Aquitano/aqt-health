package me.aquitano.health.application.metric.details

import me.aquitano.health.api.dto.DataPointCoverage
import me.aquitano.health.api.dto.ExerciseSummary
import me.aquitano.health.api.dto.SourceMetadataResponse
import me.aquitano.health.application.metric.common.keysetFetchLimit
import me.aquitano.health.application.metric.common.repository.BaseMetricReadRepository
import me.aquitano.health.application.metric.common.repository.ReadFilters
import me.aquitano.health.application.metric.scalar.ScalarSampleTouch
import me.aquitano.health.domain.DetailedRecord
import me.aquitano.health.domain.RecordTypes
import me.aquitano.health.domain.roundToScalarPrecision
import me.aquitano.health.infrastructure.database.tables.*
import me.aquitano.health.infrastructure.database.toApiString
import me.aquitano.health.infrastructure.database.toDbTimestamp
import org.jetbrains.exposed.v1.core.*
import org.jetbrains.exposed.v1.jdbc.*
import java.time.Instant

// A series owns all its samples, even when it crosses midnight or an edit removes a timestamp.
internal fun belongsToSeries(filter: Op<Boolean> = Op.TRUE): Op<Boolean> =
    exists(
        RecordDetails.select(RecordDetails.id).where {
            (RecordDetails.ingestionRecordId eq ScalarSamplesTable.ingestionRecordId) and
                (RecordDetails.dataType eq "heart-rate") and filter
        },
    )

internal fun deleteSeriesSamples(filter: Op<Boolean>): List<ScalarSampleTouch> =
    with(ScalarSamplesTable) {
        deleteReturning(listOf(metricType, measuredAt)) { belongsToSeries(filter) }
            .map { ScalarSampleTouch(it[metricType], it[measuredAt].toInstant()) }
    }

internal data class DetailRow(
    val id: Int,
    val startAt: Instant,
    val endAt: Instant?,
    val json: String,
    val source: SourceMetadataResponse?,
)

class RecordDetailsRepository : BaseMetricReadRepository() {
    fun insert(
        sourceInstanceId: Int,
        records: List<Pair<Int, DetailedRecord>>,
    ) {
        records.chunked(1000).forEach { chunk ->
            RecordDetails.batchInsert(chunk, useMultiRowValues = true, shouldReturnGeneratedValues = false) { (id, record) ->
                this[RecordDetails.ingestionRecordId] = id
                this[RecordDetails.sourceInstanceId] = sourceInstanceId
                this[RecordDetails.providerRecordId] = record.providerRecordId
                this[RecordDetails.recordType] = record.recordType
                this[RecordDetails.dataType] = record.dataType
                this[RecordDetails.startAt] = record.recordStartAt.toDbTimestamp()
                this[RecordDetails.endAt] = record.recordEndAt?.toDbTimestamp()
            }
        }
    }

    internal fun workouts(
        filters: ReadFilters,
        exercise: String? = null,
        templateId: String? = null,
        requireExercise: Boolean = false,
    ): List<DetailRow> {
        val match =
            if (!requireExercise && exercise == null && templateId == null) {
                Op.TRUE
            } else {
                val conditions = exerciseMatch(WorkoutExercises.title, WorkoutExercises.templateId, exercise, templateId)
                RecordDetails.id inSubQuery WorkoutExercises.select(WorkoutExercises.workoutId).where(conditions)
            }
        return list(filters, (RecordDetails.recordType eq RecordTypes.WORKOUT) and match)
    }

    private fun exerciseMatch(
        title: Column<String>,
        template: Column<String?>,
        exercise: String?,
        templateId: String?,
    ): Op<Boolean> =
        combineConditions(
            listOfNotNull(
                exercise?.let {
                    val literal = LikePattern.ofLiteral(it.lowercase())
                    title.lowerCase() like literal.copy(pattern = "%${literal.pattern}%")
                },
                templateId?.let { template eq it },
            ),
        )

    internal fun exerciseSummaries(
        filters: ReadFilters,
        exercise: String?,
        exerciseTemplateId: String?,
    ): List<ExerciseSummary> =
        with(WorkoutSets) {
            val where = timestampConditions(filters, sourceInstanceId, startAt) ?: return emptyList()
            val match = exerciseMatch(title, templateId, exercise, exerciseTemplateId)
            val workouts = workoutId.countDistinct()
            val sets = workoutId.count()
            val totalReps = reps.sum()
            val maxWeight = weightKg.max()
            val volume = volumeKg.sum()
            val lastAt = startAt.max()
            select(sourceInstanceId, title, templateId, workouts, sets, totalReps, maxWeight, volume, lastAt)
                .where(where and match)
                .groupBy(sourceInstanceId, title, templateId)
                .orderBy(lastAt to SortOrder.DESC, title to SortOrder.ASC)
                .toList()
                .mapWithSource(sourceInstanceId, filters.includeSource) { row, source ->
                    ExerciseSummary(
                        title = row[title],
                        exerciseTemplateId = row[templateId],
                        workoutCount = row[workouts],
                        setCount = row[sets],
                        repCount = row[totalReps] ?: 0,
                        maxWeightKg = row[maxWeight],
                        volumeKg = row[volume]?.roundToScalarPrecision(),
                        lastAt = row[lastAt]!!.toApiString(),
                        source = source,
                    )
                }
        }

    internal fun dataPoints(
        filters: ReadFilters,
        dataType: String,
    ): List<DetailRow> = list(filters, (RecordDetails.recordType eq RecordTypes.DATA_POINT) and (RecordDetails.dataType eq dataType))

    private fun list(
        filters: ReadFilters,
        condition: Op<Boolean>,
    ): List<DetailRow> {
        val table = RecordDetails
        val where = timestampConditions(filters, table.sourceInstanceId, table.startAt) ?: return emptyList()
        val keyset = timestampKeyset(filters.cursor, filters.order, table.startAt, table.id)
        return table
            .innerJoin(IngestionRecordsTable)
            .select(table.id, table.sourceInstanceId, table.startAt, table.endAt, IngestionRecordsTable.normalizedRecordJson)
            .where(where and condition and (keyset ?: Op.TRUE))
            .orderBy(table.startAt to filters.sortOrder(), table.id to filters.sortOrder())
            .limit(keysetFetchLimit(filters.limit))
            .toList()
            .mapWithSource(table.sourceInstanceId, filters.includeSource) { row, source ->
                DetailRow(
                    row[table.id].value,
                    row[table.startAt].toInstant(),
                    row[table.endAt]?.toInstant(),
                    row[IngestionRecordsTable.normalizedRecordJson],
                    source,
                )
            }
    }

    fun catalog(): List<DataPointCoverage> =
        with(RecordDetails) {
            val count = id.count()
            val first = startAt.min()
            val last = startAt.max()
            val rows =
                select(sourceInstanceId, dataType, count, first, last)
                    .where { recordType eq RecordTypes.DATA_POINT }
                    .groupBy(dataType, sourceInstanceId)
                    .orderBy(dataType to SortOrder.ASC, sourceInstanceId to SortOrder.ASC)
                    .toList()
            val sources = sourceMetadataFor(rows.mapTo(hashSetOf()) { it[sourceInstanceId] })
            rows.map {
                DataPointCoverage(it[dataType], sources.getValue(it[sourceInstanceId]), it[count], it[first]!!.toApiString(), it[last]!!.toApiString())
            }
        }
}
