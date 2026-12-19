package me.aquitano.health.api.dto

import kotlinx.serialization.Serializable

@Serializable
data class ExerciseProgressResponse(
    val items: List<ExerciseProgress>,
    val workoutsConsidered: Int,
    val hasMoreWorkouts: Boolean,
)

@Serializable
data class ExerciseProgress(
    val title: String,
    val exerciseTemplateId: String?,
    val source: SourceMetadataResponse?,
    val sessions: List<ExerciseSession>,
    val comparisons: List<ExerciseComparison>,
)

@Serializable
data class ExerciseSession(
    val startAt: String,
    val workingSets: List<WorkoutSet>,
    val warmupSets: List<WorkoutSet>,
    val assistedSets: List<WorkoutSet>,
    val workingVolumeKg: Double?,
)

@Serializable
data class ExerciseComparison(
    val startAt: String,
    val previousStartAt: String,
    val changes: List<SetComparison>,
)

@Serializable
data class SetComparison(
    val type: String,
    val rpe: Double?,
    val effortRecorded: Boolean,
    val weightKg: Double,
    val reps: Int,
    val repDelta: Int?,
    val weightDeltaKg: Double?,
)
