package me.aquitano.health.infrastructure.repositories

import me.aquitano.health.application.metric.details.belongsToSeries
import me.aquitano.health.application.metric.details.deleteSeriesSamples
import me.aquitano.health.application.metric.scalar.ScalarSampleTouch
import me.aquitano.health.domain.RecordTypes
import me.aquitano.health.domain.ScalarMetricRegistry
import me.aquitano.health.infrastructure.database.tables.ActivitySummariesTable
import me.aquitano.health.infrastructure.database.tables.BloodPressureMeasurementsTable
import me.aquitano.health.infrastructure.database.tables.DailyMetricValuesTable
import me.aquitano.health.infrastructure.database.tables.RecordDetails
import me.aquitano.health.infrastructure.database.tables.ScalarSamplesTable
import me.aquitano.health.infrastructure.database.tables.SleepSessionsTable
import me.aquitano.health.infrastructure.database.tables.SleepSummariesTable
import me.aquitano.health.infrastructure.database.tables.StepSamplesTable
import me.aquitano.health.infrastructure.database.toDbTimestamp
import org.jetbrains.exposed.v1.core.and
import org.jetbrains.exposed.v1.core.eq
import org.jetbrains.exposed.v1.core.greaterEq
import org.jetbrains.exposed.v1.core.inList
import org.jetbrains.exposed.v1.core.less
import org.jetbrains.exposed.v1.core.not
import org.jetbrains.exposed.v1.jdbc.deleteWhere
import java.time.Instant
import java.time.LocalDate

/**
 * Deletes raw metric projection rows for one replay day so the day can be rebuilt from
 * ingestion_records. Rows are keyed by their primary timestamp (start_at / measured_at / date),
 * matching how replay selects records by record_start_at; canonical and derived rows cascade.
 * Must run inside the replay day transaction.
 */
class ProjectionWipeRepository {
    fun wipeDay(
        day: LocalDate,
        dayStart: Instant,
        dayEnd: Instant,
        recordTypes: Set<String>,
    ): List<ScalarSampleTouch> {
        val start = dayStart.toDbTimestamp()
        val end = dayEnd.toDbTimestamp()
        val wipedScalars = mutableListOf<ScalarSampleTouch>()
        recordTypes.forEach { recordType ->
            when (recordType) {
                RecordTypes.WORKOUT, RecordTypes.DATA_POINT -> {
                    val filter =
                        with(RecordDetails) {
                            (RecordDetails.recordType eq recordType) and (startAt greaterEq start) and (startAt less end)
                        }
                    if (recordType == RecordTypes.DATA_POINT) wipedScalars += deleteSeriesSamples(filter)
                    RecordDetails.deleteWhere { filter }
                }

                RecordTypes.STEP_INTERVAL -> {
                    StepSamplesTable.deleteWhere {
                        (startAt greaterEq start) and (startAt less end)
                    }
                }

                RecordTypes.SLEEP_SESSION -> {
                    SleepSessionsTable.deleteWhere {
                        (startAt greaterEq start) and (startAt less end)
                    }
                }

                RecordTypes.ACTIVITY_SUMMARY -> {
                    ActivitySummariesTable.deleteWhere {
                        date eq day
                    }
                }

                RecordTypes.DAILY_METRIC -> {
                    DailyMetricValuesTable.deleteWhere {
                        date eq day
                    }
                }

                RecordTypes.SLEEP_SUMMARY -> {
                    SleepSummariesTable.deleteWhere {
                        (startAt greaterEq start) and (startAt less end)
                    }
                }

                RecordTypes.BLOOD_PRESSURE -> {
                    BloodPressureMeasurementsTable.deleteWhere {
                        (measuredAt greaterEq start) and (measuredAt less end)
                    }
                }

                RecordTypes.SCALAR -> {
                    ScalarSamplesTable.deleteWhere {
                        (measuredAt greaterEq start) and
                            (measuredAt less end) and
                            (metricType inList ScalarMetricRegistry.metricTypes) and
                            not(belongsToSeries())
                    }
                    ScalarMetricRegistry.metricTypes.mapTo(wipedScalars) { ScalarSampleTouch(it, dayStart, dayEnd) }
                }

                else -> {}
            }
        }
        return wipedScalars
    }
}
