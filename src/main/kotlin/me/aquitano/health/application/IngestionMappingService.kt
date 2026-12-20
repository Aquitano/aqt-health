package me.aquitano.health.application

import kotlinx.serialization.json.*
import me.aquitano.health.api.dto.*
import me.aquitano.health.domain.*
import me.aquitano.health.shared.AppJson

/**
 * Validates an incoming ingestion batch and maps each record DTO to its domain
 * [HealthRecord]. Per-record mapping rules live in IngestionStructuralRecordMappers
 * and IngestionScalarRecordMappers; shared field validation in IngestionMappingSupport.
 */
class IngestionMappingService {
    /**
     * [allowEmptyRecords] is for provider sync only: an upstream window that returned nothing is
     * still stored as an empty processed batch so the window dedupes on the next run. The public
     * ingestion API keeps rejecting empty batches.
     *
     * With [skipInvalidRecords], a record with validation issues is left out and returned in
     * [ValidatedIngestionBatch.rejectedRecords] instead of failing the batch. A client that cannot
     * change its source data, such as a phone app reading Health Connect, uses it to move past a
     * bad record. Issues with the batch itself still fail it.
     */
    fun validateAndMap(
        request: IngestionBatchRequest,
        allowEmptyRecords: Boolean = false,
        skipInvalidRecords: Boolean = false,
    ): ValidatedIngestionBatch {
        val issues = mutableListOf<ValidationIssue>()
        val provider = normalizeProvider(request.provider, issues)
        val providerInstanceId =
            requiredNonBlank(
                request.providerInstanceId,
                "providerInstanceId",
                issues,
            )
        val batchExternalId =
            optionalNonBlank(request.batchExternalId, "batchExternalId", issues)
        val ingestedAt = parseInstant(request.ingestedAt, "ingestedAt", issues)
        val sourcePayload =
            request.sourcePayload ?: JsonNull.also {
                issues.add(ValidationIssue("sourcePayload"))
            }
        val inputRecords = request.records
        if (inputRecords == null) {
            issues.add(ValidationIssue("records"))
        } else if (inputRecords.isEmpty() && !allowEmptyRecords) {
            issues.add(
                ValidationIssue(
                    field = "records",
                    code = ValidationIssueCodes.InvalidState,
                    message = "must not be empty",
                ),
            )
        }

        val rejectedRecords = mutableListOf<RejectedRecord>()
        val records =
            inputRecords
                ?.mapIndexedNotNull { index, dto ->
                    // A mapper can return a record and still report issues, so the issues decide.
                    val recordIssues = mutableListOf<ValidationIssue>()
                    val record = mapRecord(index, dto, recordIssues)
                    val traced = recordIssues.map { it.copy(providerRecordId = dto.providerRecordId) }
                    when {
                        traced.isEmpty() -> record?.let { NewIngestionRecord(it, AppJson.encodeToString(IngestionRecord.serializer(), dto)) }
                        skipInvalidRecords -> null.also { rejectedRecords += RejectedRecord(index, dto.providerRecordId, traced) }
                        else -> null.also { issues += traced }
                    }
                }.orEmpty()

        // A rejected record still claims its ID, so skipping it cannot hide a duplicate.
        val duplicateProviderIds =
            (records.mapNotNull { it.record.providerRecordId } + rejectedRecords.mapNotNull { it.providerRecordId })
                .groupingBy { it }
                .eachCount()
                .filterValues { it > 1 }
                .keys
        duplicateProviderIds.mapTo(issues) {
            ValidationIssue(
                field = "records",
                code = ValidationIssueCodes.InvalidState,
                message = "providerRecordId '$it' is duplicated in this batch",
            )
        }

        if (issues.isNotEmpty() || provider == null || providerInstanceId == null || ingestedAt == null) {
            throw RequestValidationException(issues)
        }

        return ValidatedIngestionBatch(
            provider = provider,
            providerInstanceId = providerInstanceId,
            batchExternalId = batchExternalId,
            ingestedAt = ingestedAt,
            sourcePayload = sourcePayload,
            records = records,
            rejectedRecords = rejectedRecords,
        )
    }

    /**
     * Maps a single already-stored normalized record back to a HealthRecord, for replay.
     * Returns null when the record no longer passes current validation rules.
     */
    fun mapRecord(dto: IngestionRecord): HealthRecord? {
        val issues = mutableListOf<ValidationIssue>()
        val record = mapRecord(index = 0, dto = dto, issues = issues)
        return record.takeIf { issues.isEmpty() }
    }

    private fun mapRecord(
        index: Int,
        dto: IngestionRecord,
        issues: MutableList<ValidationIssue>,
    ): HealthRecord? {
        val field = "records[$index]"
        return when (dto) {
            is StepInterval -> {
                mapStepInterval(field, dto, issues)
            }

            is StepIntervalDeletion -> {
                mapDeletion(field, dto.providerRecordId, RecordTypes.STEP_INTERVAL, dto.deletedAt, issues)
            }

            is SleepSession -> {
                mapSleepSession(field, dto, issues)
            }

            is ActivitySummary -> {
                mapActivitySummary(field, dto, issues)
            }

            is SleepSummary -> {
                mapSleepSummary(field, dto, issues)
            }

            is BloodPressure -> {
                mapBloodPressure(field, dto, issues)
            }

            is ScalarSample -> {
                mapScalarSample(field, dto, issues)
            }

            is DailyMetric -> {
                mapDailyMetric(field, dto, issues)
            }

            is Workout -> {
                mapWorkout(field, dto, issues)
            }

            is WorkoutDeletion -> {
                mapDeletion(field, dto.providerRecordId, RecordTypes.WORKOUT, dto.deletedAt, issues)
            }

            is SleepSessionDeletion -> {
                mapDeletion(field, dto.providerRecordId, RecordTypes.SLEEP_SESSION, dto.deletedAt, issues)
            }

            is BloodPressureDeletion -> {
                mapDeletion(field, dto.providerRecordId, RecordTypes.BLOOD_PRESSURE, dto.deletedAt, issues)
            }

            is DataPointDeletion -> {
                requiredNonBlank(dto.dataType, "$field.dataType", issues)
                mapDeletion(field, dto.providerRecordId, RecordTypes.DATA_POINT, dto.deletedAt, issues)
            }

            is ScalarDeletion -> {
                if (ScalarMetricRegistry.find(dto.metricType) == null) {
                    issues.add(ValidationIssue("$field.metricType", ValidationIssueCodes.UnsupportedValue, "unsupported scalar metric type"))
                }
                mapDeletion(field, dto.providerRecordId, RecordTypes.SCALAR, dto.deletedAt, issues)
            }

            is DataPoint -> {
                mapDataPoint(field, dto, issues)
            }
        }
    }
}
