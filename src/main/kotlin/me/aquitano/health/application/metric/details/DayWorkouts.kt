package me.aquitano.health.application.metric.details

import me.aquitano.health.api.dto.DayWorkoutSummary
import me.aquitano.health.api.dto.HealthDayResponse
import me.aquitano.health.api.dto.SourceMetadataResponse
import me.aquitano.health.api.dto.WorkoutResponse
import java.time.Instant

private data class Window(
    val start: Instant,
    val end: Instant,
)

private class Recording(
    row: DetailRow,
) {
    val window = Window(row.startAt, requireNotNull(row.endAt))
    val source = requireNotNull(row.source)
    val workout = row.toWorkout()
    private val label = workout.title.trim().lowercase()
    private val type =
        workout.activityType
            ?.trim()
            ?.lowercase()
            ?.takeIf(String::isNotEmpty)
    private val labelType = label.replace(' ', '_')
    val activity = type?.let { healthConnectTypes[it] ?: it } ?: labelType.takeIf { it in healthConnectTypes.values }
    val title = label.takeUnless { it in genericTitles || labelType == activity }
    val loggedSets = workout.exercises.flatMap { it.sets }.filter { it.type != "segment" }
    val weightedSets = loggedSets.count { it.weightKg != null && it.reps != null }
    val repSets = loggedSets.count { it.reps != null }
    val exercises =
        workout.exercises
            .filter { exercise -> exercise.sets.any { it.type != "segment" } }
            .map { it.title.trim().lowercase() }
            .takeIf { it.isNotEmpty() }
}

private val genericTitles = setOf("workout", "exercise session", "gym")
private val liftingTypes = setOf("weightlifting", "strength_training")

// Health Connect exports ExerciseSessionRecord constants. Unmapped codes remain distinct from Google exercise types.
private val healthConnectTypes =
    mapOf(
        "health-connect:8" to "biking",
        "health-connect:56" to "running",
        "health-connect:70" to "strength_training",
        "health-connect:79" to "walking",
        "health-connect:81" to "weightlifting",
    )

private val preference =
    compareByDescending<Recording> { it.weightedSets }
        .thenByDescending { it.repSets }
        .thenByDescending { it.loggedSets.size }
        .thenByDescending { it.workout.setCount }
        .thenByDescending { it.workout.exercises.size }
        .thenBy { it.source.provider }
        .thenBy { it.source.providerInstanceId }

private data class Selection(
    val record: Recording,
    val copies: List<SourceMetadataResponse> = emptyList(),
)

private fun selectRecords(group: List<Recording>): List<Selection> {
    val window = group.first().window
    if (group.size == 1) return listOf(Selection(group.first()))
    val activities = group.mapNotNull { it.activity }.toSet()
    val conflicts =
        window.start == window.end ||
            group.distinctBy { it.source }.size != group.size ||
            activities.size > 1 ||
            (activities.any { it !in liftingTypes } && group.any { it.activity == null && it.loggedSets.isNotEmpty() }) ||
            group.mapNotNull { it.title }.distinct().size > 1 ||
            group.mapNotNull { it.exercises }.distinct().size > 1 ||
            group.filter { it.loggedSets.isNotEmpty() }.distinctBy { it.loggedSets }.size > 1
    if (conflicts) return group.map { Selection(it) }
    val ordered = group.sortedWith(preference)
    return listOf(Selection(ordered.first(), ordered.drop(1).map { it.source }))
}

internal fun HealthDayResponse.withDayWorkouts(
    rows: List<DetailRow>,
    includeSource: Boolean,
): HealthDayResponse {
    val sessions =
        rows
            .map(::Recording)
            .groupBy { it.window }
            .values
            .flatMap(::selectRecords)
            .sortedBy { it.record.window.start }
    var latestEnd = Instant.MIN
    val workouts =
        sessions.mapIndexed { index, selection ->
            val recording = selection.record
            val window = recording.window
            val next = sessions.getOrNull(index + 1)
            val nextStart = if (next == null) Instant.MAX else next.record.window.start
            val overlaps = window.start < latestEnd || nextStart < window.end
            latestEnd = maxOf(latestEnd, window.end)
            recording.workout.copy(
                source = recording.source.takeIf { includeSource },
                alsoRecordedBy = selection.copies.takeIf { includeSource && it.isNotEmpty() },
                possibleDuplicate = true.takeIf { overlaps },
            )
        }
    val duration = workouts.takeIf { it.isNotEmpty() && it.none { row -> row.possibleDuplicate == true } }?.sumOf(WorkoutResponse::durationSeconds)
    return copy(workouts = workouts, workoutSummary = DayWorkoutSummary(rows.size, workouts.size, duration))
}
