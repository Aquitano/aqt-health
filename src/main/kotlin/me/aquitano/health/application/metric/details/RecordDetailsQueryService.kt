package me.aquitano.health.application.metric.details

import me.aquitano.health.api.dto.*
import me.aquitano.health.application.metric.common.*
import me.aquitano.health.domain.roundToScalarPrecision
import me.aquitano.health.infrastructure.database.suspendDbTransaction
import me.aquitano.health.shared.AppJson
import org.jetbrains.exposed.v1.jdbc.Database
import java.time.Duration

class RecordDetailsQueryService(
    private val database: Database,
    private val repository: RecordDetailsRepository,
) {
    suspend fun workouts(params: QueryParams): WorkoutsResponse {
        val filters = params.readFilters()
        val exercise = params.optional("exercise")
        val templateId = params.optional("exerciseTemplateId")
        return pagedRead(database, filters, SortFields.START_AT, { it.startAt.toString() }, { it.id.toLong() }, { rows: List<DetailRow>, meta ->
            WorkoutsResponse(rows.map { it.toWorkout() }, meta)
        }) {
            repository.workouts(filters, exercise, templateId)
        }
    }

    suspend fun dataPoints(params: QueryParams): DataPointsResponse {
        val filters = params.readFilters()
        val dataType = params.required("dataType")
        return pagedRead(database, filters, SortFields.START_AT, { it.startAt.toString() }, { it.id.toLong() }, { rows: List<DetailRow>, meta ->
            DataPointsResponse(rows.map { it.toDataPoint() }, meta)
        }) {
            repository.dataPoints(filters, dataType)
        }
    }

    suspend fun exerciseSummaries(params: QueryParams): ExerciseSummariesResponse {
        val filters = params.summaryFilters()
        val exercise = params.optional("exercise")
        val templateId = params.optional("exerciseTemplateId")
        return ExerciseSummariesResponse(suspendDbTransaction(db = database) { repository.exerciseSummaries(filters, exercise, templateId) })
    }

    suspend fun progress(params: QueryParams): ExerciseProgressResponse {
        val filters = params.summaryFilters()
        val exercise = params.optional("exercise")
        val templateId = params.optional("exerciseTemplateId")
        val limit = params.int(QueryParamSpecs.progressLimit)
        val rows =
            suspendDbTransaction(db = database) {
                repository.workouts(filters.copy(limit = limit, includeSource = true), exercise, templateId, requireExercise = true)
            }
        return exerciseProgress(rows, limit, exercise, templateId, filters.includeSource)
    }

    suspend fun catalog(): DataPointCatalogResponse = DataPointCatalogResponse(suspendDbTransaction(db = database) { repository.catalog() })
}

internal fun DetailRow.toWorkout(): WorkoutResponse {
    val workout = AppJson.decodeFromString<IngestionRecord>(json) as Workout
    var setCount = 0
    var reps = 0L
    var volume: Double? = null
    workout.exercises.forEach { exercise ->
        setCount += exercise.sets.size
        exercise.sets.forEach { set ->
            reps += set.reps ?: 0
            if (set.weightKg != null && set.weightKg >= 0 && set.reps != null) {
                volume = (volume ?: 0.0) + set.weightKg * set.reps
            }
        }
    }
    return WorkoutResponse(
        id = id,
        providerRecordId = workout.providerRecordId,
        startAt = startAt.toString(),
        endAt = requireNotNull(endAt).toString(),
        durationSeconds = Duration.between(startAt, endAt).seconds,
        title = workout.title,
        activityType = workout.activityType,
        notes = workout.notes,
        routineId = workout.routineId,
        setCount = setCount,
        repCount = reps,
        volumeKg = volume?.roundToScalarPrecision(),
        exercises = workout.exercises,
        details = workout.details,
        source = source,
    )
}

private fun DetailRow.toDataPoint(): DataPointResponse {
    val point = AppJson.decodeFromString<IngestionRecord>(json) as DataPoint
    return DataPointResponse(id, point.providerRecordId, point.dataType, startAt.toString(), endAt?.toString(), point.data, source)
}
