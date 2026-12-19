package me.aquitano.health.api.dto

import kotlinx.serialization.Serializable

@Serializable
data class DashboardTrendsResponse(
    val periodDays: Int,
    val toDate: String,
    val timezone: String,
    val steps: StepsTrend? = null,
    val heartRate: HeartRateTrend? = null,
    val sleep: SleepTrend? = null,
    val weight: WeightTrend? = null,
)

@Serializable
data class TrendCoverage(
    val observedDays: Int,
    val observationCount: Long,
    val periodEnded: Boolean,
    val latestDate: String?,
    val latestAt: String?,
    val sources: List<SourceMetadataResponse>,
)

@Serializable
data class StepsTrend(
    val currentSteps: Int?,
    val previousSteps: Int?,
    val percentChange: Double?,
    val avgDailySteps: Int?,
    val currentCoverage: TrendCoverage,
    val previousCoverage: TrendCoverage,
)

@Serializable
data class HeartRateTrend(
    val currentAvgBpm: Double?,
    val previousAvgBpm: Double?,
    val percentChange: Double?,
    val currentCoverage: TrendCoverage,
    val previousCoverage: TrendCoverage,
)

@Serializable
data class SleepTrend(
    val currentAvgSeconds: Long?,
    val previousAvgSeconds: Long?,
    val percentChange: Double?,
    val currentCoverage: TrendCoverage,
    val previousCoverage: TrendCoverage,
)

@Serializable
data class WeightTrend(
    val latest: ScalarSampleResponse? = null,
    val previous: ScalarSampleResponse? = null,
    val delta: Double? = null,
    val percentChange: Double? = null,
)
