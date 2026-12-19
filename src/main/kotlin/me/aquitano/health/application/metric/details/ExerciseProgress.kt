package me.aquitano.health.application.metric.details

import me.aquitano.health.api.dto.*
import me.aquitano.health.domain.roundToScalarPrecision
import me.aquitano.health.shared.AppJson

private data class ExerciseKey(
    val source: SourceMetadataResponse,
    val templateId: String?,
    val fallbackTitle: String?,
)

internal fun exerciseProgress(
    rows: List<DetailRow>,
    limit: Int,
    exercise: String?,
    templateId: String?,
    includeSource: Boolean,
): ExerciseProgressResponse {
    val histories = linkedMapOf<ExerciseKey, MutableList<Training>>()
    for (row in rows.take(limit)) {
        val workout = AppJson.decodeFromString<IngestionRecord>(row.json) as Workout
        val source = requireNotNull(row.source)
        val startAt = row.startAt.toString()
        val variants =
            workout.exercises
                .filter { (exercise == null || it.title.contains(exercise, ignoreCase = true)) && (templateId == null || it.exerciseTemplateId == templateId) }
                .groupBy {
                    val template = it.exerciseTemplateId?.takeIf(String::isNotBlank)
                    ExerciseKey(source, template, if (template == null) it.title.trim().lowercase() else null)
                }
        for ((key, entries) in variants) {
            histories.getOrPut(key) { mutableListOf() }.add(Training(startAt, entries))
        }
    }
    val items =
        histories.map { (key, history) ->
            ExerciseProgress(
                title = history.first().title,
                exerciseTemplateId = key.templateId,
                source = key.source.takeIf { includeSource },
                sessions = history.map { it.session },
                comparisons = history.zipWithNext { current, previous -> current.compare(previous) },
            )
        }
    return ExerciseProgressResponse(items, minOf(limit, rows.size), rows.size > limit)
}

private data class SetKey<T>(
    val type: String,
    val rpe: Double?,
    val value: T,
)

private class Training(
    startAt: String,
    exercises: List<WorkoutExercise>,
) {
    val title = exercises.first().title
    val session: ExerciseSession
    private val bestReps = mutableMapOf<SetKey<Double>, Int>()
    private val bestWeight = mutableMapOf<SetKey<Int>, Double>()

    init {
        val warmups = mutableListOf<WorkoutSet>()
        val assisted = mutableListOf<WorkoutSet>()
        val working = mutableListOf<WorkoutSet>()
        var volume = 0.0
        var measured = 0
        for (exercise in exercises) {
            for (set in exercise.sets) {
                val weight = set.weightKg
                val reps = set.reps
                val type = set.type.lowercase()
                if (type == "warmup") {
                    warmups.add(set)
                    continue
                }
                if (weight != null && weight < 0) {
                    assisted.add(set)
                    continue
                }
                working.add(set)
                if (weight == null || reps == null) continue
                volume += weight * reps
                measured++
                bestReps.merge(SetKey(type, set.rpe, weight), reps, ::maxOf)
                bestWeight.merge(SetKey(type, set.rpe, reps), weight, ::maxOf)
            }
        }
        session =
            ExerciseSession(
                startAt,
                working,
                warmups,
                assisted,
                volume.takeIf { measured > 0 && measured == working.size }?.roundToScalarPrecision(),
            )
    }

    fun compare(previous: Training): ExerciseComparison {
        val changes = mutableListOf<SetComparison>()
        for ((key, reps) in bestReps) {
            val prior = previous.bestReps[key] ?: continue
            changes.add(SetComparison(key.type, key.rpe, key.rpe != null, key.value, reps, repDelta = reps - prior, weightDeltaKg = null))
        }
        for ((key, weight) in bestWeight) {
            val prior = previous.bestWeight[key] ?: continue
            changes.add(
                SetComparison(key.type, key.rpe, key.rpe != null, weight, key.value, repDelta = null, weightDeltaKg = (weight - prior).roundToScalarPrecision()),
            )
        }
        return ExerciseComparison(session.startAt, previous.session.startAt, changes)
    }
}
