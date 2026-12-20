package me.aquitano.health.application

import me.aquitano.health.api.dto.ScalarDeletion
import me.aquitano.health.api.dto.ScalarSample
import me.aquitano.health.domain.BodySegments
import me.aquitano.health.domain.RecordDeletion
import me.aquitano.health.domain.RecordTypes
import me.aquitano.health.domain.ScalarMetricDescriptor
import me.aquitano.health.domain.ScalarMetricRegistry
import me.aquitano.health.domain.ScalarSampleRecord
import me.aquitano.health.domain.ScalarValue
import me.aquitano.health.domain.ValidationIssue
import me.aquitano.health.domain.ValidationIssueCodes
import me.aquitano.health.domain.roundToScalarPrecision

/**
 * Maps the single wire record for point-in-time scalar metrics. Ranges, units, contexts,
 * and segment support all come from the [ScalarMetricRegistry] descriptor.
 */
internal fun mapScalarSample(
    field: String,
    dto: ScalarSample,
    issues: MutableList<ValidationIssue>,
): ScalarSampleRecord? {
    val measuredAt = parseInstant(dto.measuredAt, "$field.measuredAt", issues)
    val descriptor = scalarDescriptor(field, dto.metricType, issues) ?: return null
    if (dto.unit != null && dto.unit != descriptor.unit) {
        issues.add(
            ValidationIssue(
                field = "$field.unit",
                code = ValidationIssueCodes.UnsupportedValue,
                message = "must be ${descriptor.unit}",
            ),
        )
    }
    if (!descriptor.valueIsValid(dto.value)) {
        issues.add(
            ValidationIssue(
                field = "$field.value",
                code = ValidationIssueCodes.OutOfRange,
                message = "out of range for ${descriptor.metricType}",
            ),
        )
    }
    val context = descriptor.storedContext(dto.context)
    val identityValid = checkScalarIdentity(field, descriptor, context, dto.segment, issues)

    val valid =
        measuredAt != null &&
            (dto.unit == null || dto.unit == descriptor.unit) &&
            descriptor.valueIsValid(dto.value) &&
            identityValid
    return if (valid) {
        ScalarSampleRecord(
            providerRecordId = dto.providerRecordId,
            measuredAt = measuredAt,
            value =
                ScalarValue(
                    metricType = descriptor.metricType,
                    value = dto.value.roundToScalarPrecision(),
                    context = context,
                    segment = dto.segment,
                ),
        )
    } else {
        null
    }
}

/**
 * Maps a scalar deletion. A context or segment that no stored sample of the metric can carry
 * would match nothing, so it is refused like it is on a sample.
 */
internal fun mapScalarDeletion(
    field: String,
    dto: ScalarDeletion,
    issues: MutableList<ValidationIssue>,
): RecordDeletion? {
    scalarDescriptor(field, dto.metricType, issues)?.let {
        checkScalarIdentity(field, it, it.storedContext(dto.context), dto.segment, issues)
    }
    return mapDeletion(field, dto.providerRecordId, RecordTypes.SCALAR, dto.deletedAt, issues)
}

private fun scalarDescriptor(
    field: String,
    metricType: String,
    issues: MutableList<ValidationIssue>,
): ScalarMetricDescriptor? =
    ScalarMetricRegistry.find(metricType) ?: run {
        issues.add(
            ValidationIssue(
                field = "$field.metricType",
                code = ValidationIssueCodes.UnsupportedValue,
                message = "unsupported scalar metric type",
            ),
        )
        null
    }

private fun ScalarMetricDescriptor.storedContext(context: String?): String? = context ?: if (allowedContexts != null) "unknown" else null

private fun checkScalarIdentity(
    field: String,
    descriptor: ScalarMetricDescriptor,
    context: String?,
    segment: String?,
    issues: MutableList<ValidationIssue>,
): Boolean {
    val issuesBefore = issues.size
    val allowedContexts = descriptor.allowedContexts
    if (allowedContexts != null && context !in allowedContexts) {
        issues.add(
            ValidationIssue(
                field = "$field.context",
                code = ValidationIssueCodes.UnsupportedValue,
                message = "unsupported context for ${descriptor.metricType}",
            ),
        )
    }
    if (allowedContexts == null && context != null) {
        issues.add(
            ValidationIssue(
                field = "$field.context",
                code = ValidationIssueCodes.UnsupportedValue,
                message = "${descriptor.metricType} does not support a context",
            ),
        )
    }
    if (segment != null && !descriptor.supportsSegment) {
        issues.add(
            ValidationIssue(
                field = "$field.segment",
                code = ValidationIssueCodes.UnsupportedValue,
                message = "${descriptor.metricType} does not support a segment",
            ),
        )
    }
    if (segment != null && segment !in BodySegments.supported) {
        issues.add(
            ValidationIssue(
                field = "$field.segment",
                code = ValidationIssueCodes.UnsupportedValue,
                message = "unsupported body segment",
            ),
        )
    }
    return issues.size == issuesBefore
}
