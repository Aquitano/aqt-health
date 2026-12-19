package me.aquitano.health.api.dto

import kotlinx.serialization.SerialName
import kotlinx.serialization.Serializable

@Serializable
data class MorningBriefResponse(
    val date: String,
    val timezone: String,
    val baselineDays: Int,
    val sleep: BriefSleep,
    val dailyMetrics: List<BriefDailyMetric>,
)

@Serializable
data class BriefSleep(
    val mainSession: BriefSession?,
    val otherSessions: List<BriefSession>,
    val latestWakeDate: String?,
    val comparableNights: Int,
    val previousAvgSleepSeconds: Long?,
    val deltaSeconds: Long?,
)

@Serializable
enum class SleepBasis {
    @SerialName("summary")
    Summary,

    @SerialName("stages")
    Stages,

    @SerialName("interval")
    Interval,

    @SerialName("inconsistent")
    Inconsistent,
}

@Serializable
data class BriefSession(
    val startAt: String,
    val endAt: String,
    val intervalSeconds: Long,
    val timeInBedSeconds: Long?,
    val totalSleepSeconds: Long?,
    val basis: SleepBasis,
    val overnightHrvRmssdMs: Double?,
    val source: SourceMetadataResponse,
)

@Serializable
data class BriefDailyMetric(
    val metricType: String,
    val value: Double,
    val unit: String,
    val comparableDays: Int,
    val previousAvgValue: Double?,
    val source: SourceMetadataResponse,
)
