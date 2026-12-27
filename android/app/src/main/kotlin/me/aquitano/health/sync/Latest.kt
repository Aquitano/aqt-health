package me.aquitano.health.sync

import androidx.health.connect.client.HealthConnectClient
import androidx.health.connect.client.records.BloodPressureRecord
import androidx.health.connect.client.records.BodyFatRecord
import androidx.health.connect.client.records.BoneMassRecord
import androidx.health.connect.client.records.ExerciseSessionRecord
import androidx.health.connect.client.records.HeartRateRecord
import androidx.health.connect.client.records.HeightRecord
import androidx.health.connect.client.records.OxygenSaturationRecord
import androidx.health.connect.client.records.Record
import androidx.health.connect.client.records.RespiratoryRateRecord
import androidx.health.connect.client.records.RestingHeartRateRecord
import androidx.health.connect.client.records.SleepSessionRecord
import androidx.health.connect.client.records.StepsRecord
import androidx.health.connect.client.records.Vo2MaxRecord
import androidx.health.connect.client.records.WeightRecord
import androidx.health.connect.client.request.AggregateRequest
import androidx.health.connect.client.request.ReadRecordsRequest
import androidx.health.connect.client.time.TimeRangeFilter
import java.time.Duration
import java.time.Instant
import java.time.LocalDate
import java.time.ZoneId
import java.util.Locale

/** The newest value of a type on this phone, as the screen shows it. */
data class Latest(val value: String, val at: Instant)

/** Reads the newest value of [type]. Steps are the total of today, because a single record says little. */
suspend fun HealthConnectClient.latest(type: SyncedType, now: Instant = Instant.now()): Latest? {
    if (type == SyncedType.STEPS) {
        val today = LocalDate.now().atStartOfDay(ZoneId.systemDefault()).toInstant()
        val total = aggregate(AggregateRequest(setOf(StepsRecord.COUNT_TOTAL), TimeRangeFilter.between(today, now)))
        return total[StepsRecord.COUNT_TOTAL]?.let { Latest("%,d today".format(Locale.US, it), now) }
    }
    val newest = readRecords(ReadRecordsRequest(type.recordType, TimeRangeFilter.before(now), ascendingOrder = false, pageSize = 1))
    return newest.records.firstOrNull()?.latest()
}

internal fun Record.latest(): Latest? =
    when (this) {
        is ExerciseSessionRecord -> Latest(title?.takeIf { it.isNotBlank() } ?: duration(startTime, endTime), startTime)
        is SleepSessionRecord -> Latest(duration(startTime, endTime), endTime)
        is HeartRateRecord -> samples.maxByOrNull { it.time }?.let { Latest("${it.beatsPerMinute} bpm", it.time) }
        is RestingHeartRateRecord -> Latest("$beatsPerMinute bpm", time)
        is WeightRecord -> Latest("${weight.inKilograms.short()} kg", time)
        is HeightRecord -> Latest("${(height.inMeters * 100).short()} cm", time)
        is BodyFatRecord -> Latest("${percentage.value.short()} %", time)
        is BoneMassRecord -> Latest("${mass.inKilograms.short()} kg", time)
        is OxygenSaturationRecord -> Latest("${percentage.value.short()} %", time)
        is Vo2MaxRecord -> Latest(vo2MillilitersPerMinuteKilogram.short(), time)
        is RespiratoryRateRecord -> Latest("${rate.short()} per min", time)
        is BloodPressureRecord ->
            Latest("${systolic.inMillimetersOfMercury.short()}/${diastolic.inMillimetersOfMercury.short()} mmHg", time)
        else -> null
    }

private fun Double.short() = "%.1f".format(Locale.US, this).removeSuffix(".0")

private fun duration(start: Instant, end: Instant): String {
    val length = Duration.between(start, end)
    return if (length.toHours() > 0) "${length.toHours()} h ${length.toMinutesPart()} min" else "${length.toMinutes()} min"
}
