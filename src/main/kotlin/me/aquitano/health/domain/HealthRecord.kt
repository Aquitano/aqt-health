package me.aquitano.health.domain

import java.time.Instant
import java.time.LocalDate
import java.time.ZoneOffset

sealed interface HealthRecord {
    val providerRecordId: String?
    val recordType: String
    val recordStartAt: Instant?
    val recordEndAt: Instant?
}

/** Search fields for records whose complete contents stay in the ingestion log. */
data class DetailedRecord(
    override val providerRecordId: String,
    override val recordType: String,
    override val recordStartAt: Instant,
    override val recordEndAt: Instant?,
    val dataType: String,
    val samples: List<ScalarSampleRecord> = emptyList(),
) : HealthRecord

/** Uses the original record type and ID so replay cannot restore an older version. */
data class RecordDeletion(
    override val providerRecordId: String,
    override val recordType: String,
    override val recordStartAt: Instant,
) : HealthRecord {
    override val recordEndAt: Instant? = null
}

data class StepIntervalRecord(
    override val providerRecordId: String?,
    val startAt: Instant,
    val endAt: Instant,
    val steps: Int,
) : HealthRecord {
    override val recordType: String = RecordTypes.STEP_INTERVAL
    override val recordStartAt: Instant = startAt
    override val recordEndAt: Instant = endAt
}

data class SleepSessionRecord(
    override val providerRecordId: String?,
    val startAt: Instant,
    val endAt: Instant,
    val stages: List<SleepStageRecord>,
) : HealthRecord {
    override val recordType: String = RecordTypes.SLEEP_SESSION
    override val recordStartAt: Instant = startAt
    override val recordEndAt: Instant = endAt
}

data class SleepStageRecord(
    val stage: String,
    val startAt: Instant,
    val endAt: Instant,
)

/** One point-in-time scalar metric record destined for scalar_samples. */
data class ScalarSampleRecord(
    override val providerRecordId: String?,
    val measuredAt: Instant,
    val value: ScalarValue,
) : HealthRecord {
    override val recordType: String = RecordTypes.SCALAR
    override val recordStartAt: Instant = measuredAt
    override val recordEndAt: Instant? = null
}

data class ScalarValue(
    val metricType: String,
    val value: Double,
    val context: String? = null,
    val segment: String? = null,
)

data class ActivitySummaryRecord(
    override val providerRecordId: String?,
    val date: LocalDate,
    val distanceMeters: Double?,
    val activeEnergyKcal: Double?,
    val totalEnergyKcal: Double?,
    val elevationMeters: Double?,
    val softMinutes: Int?,
    val moderateMinutes: Int?,
    val intenseMinutes: Int?,
    val activeMinutes: Int?,
    val averageHeartRateBpm: Int?,
    val minHeartRateBpm: Int?,
    val maxHeartRateBpm: Int?,
) : HealthRecord {
    override val recordType: String = RecordTypes.ACTIVITY_SUMMARY

    // Day window in UTC so date-ranged replay can find activity summaries.
    override val recordStartAt: Instant = date.atStartOfDay(ZoneOffset.UTC).toInstant()
    override val recordEndAt: Instant = date.plusDays(1).atStartOfDay(ZoneOffset.UTC).toInstant()
}

data class DailyMetricRecord(
    override val providerRecordId: String?,
    val date: LocalDate,
    val metricType: String,
    val value: Double,
) : HealthRecord {
    override val recordType: String = RecordTypes.DAILY_METRIC

    // Day window in UTC so date-ranged replay can find daily metrics, as for activity summaries.
    override val recordStartAt: Instant = date.atStartOfDay(ZoneOffset.UTC).toInstant()
    override val recordEndAt: Instant = date.plusDays(1).atStartOfDay(ZoneOffset.UTC).toInstant()
}

data class SleepSummaryRecord(
    override val providerRecordId: String?,
    val startAt: Instant,
    val endAt: Instant,
    val timeInBedSeconds: Long?,
    val totalSleepSeconds: Long?,
    val lightSleepSeconds: Long?,
    val deepSleepSeconds: Long?,
    val remSleepSeconds: Long?,
    val sleepEfficiencyPercent: Double?,
    val sleepLatencySeconds: Long?,
    val wakeupLatencySeconds: Long?,
    val wakeupDurationSeconds: Long?,
    val wakeupCount: Int?,
    val wasoSeconds: Long?,
    val sleepScore: Int?,
    val remEpisodesCount: Int?,
    val outOfBedCount: Int?,
    val awakeDurationSeconds: Long?,
    val overnightHrvRmssd: Double?,
    val respiratoryRhythm: Double?,
    val breathingQuality: Int?,
    val snoringDurationSeconds: Long?,
    val apneaHypopneaIndex: Double?,
    val movementScore: Double?,
    val snoringEpisodeCount: Int?,
    val hrAverageBpm: Int?,
    val hrMinBpm: Int?,
    val hrMaxBpm: Int?,
    val rrAverage: Double?,
    val rrMin: Double?,
    val rrMax: Double?,
) : HealthRecord {
    override val recordType: String = RecordTypes.SLEEP_SUMMARY
    override val recordStartAt: Instant = startAt
    override val recordEndAt: Instant = endAt
}

data class BloodPressureRecord(
    override val providerRecordId: String?,
    val measuredAt: Instant,
    val systolicMmhg: Int,
    val diastolicMmhg: Int,
    val heartRateBpm: Int?,
) : HealthRecord {
    override val recordType: String = RecordTypes.BLOOD_PRESSURE
    override val recordStartAt: Instant = measuredAt
    override val recordEndAt: Instant? = null
}
