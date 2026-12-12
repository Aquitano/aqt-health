package me.aquitano.health.application.metric.common

import me.aquitano.health.application.metric.activity.repository.ActivitySummaryWriteRepository
import me.aquitano.health.application.metric.cardiovascular.repository.CardiovascularWriteRepository
import me.aquitano.health.application.metric.common.repository.ProviderRecordCorrections
import me.aquitano.health.application.metric.daily.repository.DailyMetricWriteRepository
import me.aquitano.health.application.metric.details.RecordDetailsRepository
import me.aquitano.health.application.metric.scalar.CanonicalScalarFlags
import me.aquitano.health.application.metric.scalar.ScalarSampleTouch
import me.aquitano.health.application.metric.scalar.ScalarSampleWrite
import me.aquitano.health.application.metric.scalar.ScalarSampleWriteRepository
import me.aquitano.health.application.metric.sleep.repository.SleepWriteRepository
import me.aquitano.health.application.metric.steps.repository.StepSampleWrite
import me.aquitano.health.application.metric.steps.repository.StepWriteRepository
import me.aquitano.health.application.stepRebuildDates
import me.aquitano.health.domain.ActivitySummaryRecord
import me.aquitano.health.domain.BloodPressureRecord
import me.aquitano.health.domain.DailyMetricRecord
import me.aquitano.health.domain.DetailedRecord
import me.aquitano.health.domain.HealthRecord
import me.aquitano.health.domain.MetricCreatedCounts
import me.aquitano.health.domain.RecordDeletion
import me.aquitano.health.domain.RecordTypes
import me.aquitano.health.domain.ScalarSampleRecord
import me.aquitano.health.domain.SleepSessionRecord
import me.aquitano.health.domain.SleepSummaryRecord
import me.aquitano.health.domain.StepIntervalRecord
import me.aquitano.health.domain.StructuralMetricKinds
import java.time.Instant
import java.time.LocalDate

data class MetricWrite(
    val ingestionRecordId: Int,
    val record: HealthRecord,
)

class MetricWriteService(
    private val stepWriteRepository: StepWriteRepository,
    private val sleepWriteRepository: SleepWriteRepository,
    private val activitySummaryWriteRepository: ActivitySummaryWriteRepository,
    private val cardiovascularWriteRepository: CardiovascularWriteRepository,
    private val scalarSampleWriteRepository: ScalarSampleWriteRepository,
    private val dailyMetricWriteRepository: DailyMetricWriteRepository,
    private val detailsRepository: RecordDetailsRepository,
) {
    private val corrections = ProviderRecordCorrections()

    /**
     * Writes a whole batch, bulk-inserting scalar and step samples in chunked multi-row statements
     * instead of one round trip per sample. The other structural records (sleep, summaries, ...)
     * keep the per-record path because they are low-volume and need per-record skip semantics.
     * With [refreshCanonical] false the caller must pass the result's touchedScalars to
     * CanonicalScalarFlags.refreshAround in the same transaction.
     */
    fun writeAll(
        provider: String,
        sourceInstanceId: Int,
        writes: List<MetricWrite>,
        now: Instant,
        refreshCanonical: Boolean = true,
    ): MetricWriteResult {
        val prepared = corrections.prepare(provider, sourceInstanceId, writes)
        var created = MetricCreatedCounts()
        var duplicateSkipped = writes.size - prepared.writes.size
        val affectedStepDates =
            prepared.replacedSpans.flatMapTo(linkedSetOf()) { stepRebuildDates(it.recordType, it.startAt, it.endAt) }
        val scalarWrites = mutableListOf<ScalarSampleWrite>()
        val stepWrites = mutableListOf<StepSampleWrite>()
        val details = mutableListOf<Pair<Int, DetailedRecord>>()
        val googleStepDecisions = prepared.googleStepDecisions.toMutableMap()

        prepared.writes.forEach { (ingestionRecordId, record) ->
            val inserted =
                when (record) {
                    is RecordDeletion -> {
                        return@forEach
                    }

                    is DetailedRecord -> {
                        details += ingestionRecordId to record
                        record.samples.mapTo(scalarWrites) { ScalarSampleWrite(ingestionRecordId, it) }
                        return@forEach
                    }

                    is ScalarSampleRecord -> {
                        scalarWrites += ScalarSampleWrite(ingestionRecordId, record)
                        return@forEach
                    }

                    is StepIntervalRecord -> {
                        stepWrites += StepSampleWrite(ingestionRecordId, record)
                        return@forEach
                    }

                    is SleepSessionRecord -> {
                        sleepWriteRepository.insertSleepSession(sourceInstanceId, ingestionRecordId, record, now)?.let {
                            MetricCreatedCounts.of(
                                StructuralMetricKinds.SLEEP_SESSIONS to 1,
                                StructuralMetricKinds.SLEEP_STAGES to record.stages.size,
                            )
                        }
                    }

                    is ActivitySummaryRecord -> {
                        MetricCreatedCounts.of(StructuralMetricKinds.ACTIVITY_SUMMARIES to 1).takeIf {
                            activitySummaryWriteRepository.insertActivitySummary(sourceInstanceId, ingestionRecordId, record, now)
                        }
                    }

                    is SleepSummaryRecord -> {
                        MetricCreatedCounts.of(StructuralMetricKinds.SLEEP_SUMMARIES to 1).takeIf {
                            sleepWriteRepository.insertSleepSummary(sourceInstanceId, ingestionRecordId, record, now)
                        }
                    }

                    is DailyMetricRecord -> {
                        MetricCreatedCounts.of(StructuralMetricKinds.DAILY_METRIC_VALUES to 1).takeIf {
                            dailyMetricWriteRepository.insertDailyMetric(sourceInstanceId, ingestionRecordId, record, now)
                        }
                    }

                    is BloodPressureRecord -> {
                        MetricCreatedCounts.of(StructuralMetricKinds.BLOOD_PRESSURE_MEASUREMENTS to 1).takeIf {
                            cardiovascularWriteRepository.insertBloodPressure(sourceInstanceId, ingestionRecordId, record, now)
                        }
                    }
                }
            if (inserted == null) {
                duplicateSkipped++
                return@forEach
            }
            created += inserted
        }

        if (details.isNotEmpty()) {
            detailsRepository.insert(sourceInstanceId, details)
            created +=
                MetricCreatedCounts(
                    details
                        .groupingBy { (_, record) ->
                            if (record.recordType == RecordTypes.WORKOUT) StructuralMetricKinds.WORKOUTS else StructuralMetricKinds.DATA_POINTS
                        }.eachCount(),
                )
        }

        if (stepWrites.isNotEmpty()) {
            val insertedIds =
                stepWriteRepository.insertStepSamples(provider, sourceInstanceId, stepWrites, now, prepared.acceptedGoogleStepIds)
            stepWrites.forEach { (ingestionRecordId, record) ->
                if (ingestionRecordId in prepared.googleStepRecordIds) {
                    googleStepDecisions[ingestionRecordId] =
                        ingestionRecordId in prepared.acceptedGoogleStepIds || ingestionRecordId in insertedIds
                }
                if (ingestionRecordId in insertedIds) {
                    affectedStepDates += stepRebuildDates(record.recordType, record.startAt, record.endAt)
                }
            }
            if (insertedIds.isNotEmpty()) created += MetricCreatedCounts.of(StructuralMetricKinds.STEP_SAMPLES to insertedIds.size)
            duplicateSkipped += stepWrites.size - insertedIds.size
        }

        val touchedScalars = prepared.replacedScalars.toMutableList()

        fun writeSamples(samples: List<ScalarSampleWrite>): Int {
            if (samples.isEmpty()) return 0
            val inserted = scalarSampleWriteRepository.insertScalarSamples(sourceInstanceId, samples, now)
            inserted.mapTo(touchedScalars) { ScalarSampleTouch(it.record.value.metricType, it.record.measuredAt) }
            // inserted is the repository's in-memory dedup decision and is authoritative for
            // these counts: created = rows that passed dedup, duplicateSkipped = the rest. The
            // insert's ignore=true can additionally drop a concurrent writer's row after the
            // pre-check; that rare case is counted as created here because a multi-row statement
            // can't distinguish inserted from conflict-ignored rows without an extra round trip.
            created += MetricCreatedCounts(inserted.groupingBy { it.record.value.metricType }.eachCount())
            return inserted.size
        }
        duplicateSkipped += scalarWrites.size - writeSamples(scalarWrites)
        writeSamples(prepared.retainedSamples)
        if (refreshCanonical) CanonicalScalarFlags.refreshAround(touchedScalars)

        corrections.recordGoogleStepDecisions(googleStepDecisions, prepared.googleStepPriorities)
        return MetricWriteResult(
            created = created,
            duplicateSkipped = duplicateSkipped,
            affectedStepDates = affectedStepDates,
            touchedScalars = touchedScalars,
        )
    }
}

data class MetricWriteResult(
    val created: MetricCreatedCounts = MetricCreatedCounts(),
    val duplicateSkipped: Int = 0,
    val affectedStepDates: Set<LocalDate> = emptySet(),
    val touchedScalars: List<ScalarSampleTouch> = emptyList(),
)
