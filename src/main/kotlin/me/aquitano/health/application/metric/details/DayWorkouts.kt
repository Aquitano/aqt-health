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

    // Google generates localized display names for every exercise type except OTHER.
    val title =
        when {
            labelType == activity -> null
            source.provider == "google_health" && type != null -> label.takeIf { type == "other" }
            else -> label.takeUnless { it in genericTitles }
        }
    private val exercises = workout.exercises.map { it.title.trim().lowercase() to it.sets }
    val setLog =
        exercises.mapNotNull { (name, sets) ->
            val logged = sets.filter { it.type != "segment" }
            if (logged.isEmpty()) null else name to logged
        }
    val segmentNames = if (setLog.isEmpty()) exercises.map { it.first }.distinct() else emptyList()
    val loggedSets = setLog.flatMap { it.second }
    val weightedSets = loggedSets.count { it.weightKg != null && it.reps != null }
    val repSets = loggedSets.count { it.reps != null }
}

private val genericTitles = setOf("workout", "exercise session", "gym")
private val liftingTypes = setOf("weightlifting", "strength_training")

// Backups store Android platform ExerciseSessionType values, which differ from the AndroidX constants.
private val healthConnectTypes =
    mapOf(
        "health-connect:4" to "biking",
        "health-connect:33" to "running",
        "health-connect:45" to "strength_training",
        "health-connect:53" to "walking",
        "health-connect:55" to "weightlifting",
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
            group.filter { it.segmentNames.isNotEmpty() }.distinctBy { it.segmentNames }.size > 1 ||
            group.filter { it.setLog.isNotEmpty() }.distinctBy { it.setLog }.size > 1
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
