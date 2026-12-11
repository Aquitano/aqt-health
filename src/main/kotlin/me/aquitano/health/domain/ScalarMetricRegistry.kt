package me.aquitano.health.domain

import java.math.BigDecimal
import java.math.RoundingMode

/** Rank family keys shared between provider_ranks, metric_catalog, and the canonical view. */
object MetricFamilies {
    const val STEPS = "steps"
    const val ACTIVITY = "activity"
    const val SLEEP = "sleep"
    const val SLEEP_SUMMARY = "sleep_summary"
    const val BODY_MEASUREMENT = "body_measurement"
    const val HEART_RATE = "heart_rate"
    const val RESPIRATORY_RATE = "respiratory_rate"
    const val HRV = "hrv"
    const val CARDIOVASCULAR = "cardiovascular"
    const val DAILY_METRIC = "daily_metric"
}

object ScalarMetricTypes {
    const val BLOOD_GLUCOSE = "blood_glucose"
    const val CORE_BODY_TEMPERATURE = "core_body_temperature"
    const val OXYGEN_SATURATION = "oxygen_saturation"
    const val VO2_MAX = "vo2_max"
    const val RUN_VO2_MAX = "run_vo2_max"
    const val HEART_RATE = "heart_rate"
    const val RESPIRATORY_RATE = "respiratory_rate"
    const val HRV_RMSSD = "hrv_rmssd"
}

data class ScalarValueRange(
    val min: Double,
    val max: Double?,
    val minInclusive: Boolean = true,
) {
    operator fun contains(value: Double): Boolean {
        val aboveMin = if (minInclusive) value >= min else value > min
        return aboveMin && (max == null || value <= max)
    }
}

private const val SCALAR_DECIMALS = 6

/** Six decimal places hold every health metric's real precision and drop binary floating-point noise such as 62.861000000000004. */
fun Double.roundToScalarPrecision(): Double = BigDecimal.valueOf(this).setScale(SCALAR_DECIMALS, RoundingMode.HALF_EVEN).toDouble()

/**
 * One scalar metric the system can store in scalar_samples. Adding a new scalar metric is
 * one entry here: the metric_catalog row is upserted at startup, ingestion validation,
 * counting, and the read catalog all derive from the descriptor.
 */
data class ScalarMetricDescriptor(
    val metricType: String,
    val family: String,
    val unit: String,
    val valueRange: ScalarValueRange,
    val allowedContexts: Set<String>? = null,
    val supportsSegment: Boolean = false,
) {
    fun valueIsValid(value: Double): Boolean = value in valueRange
}

object ScalarMetricRegistry {
    val descriptors: List<ScalarMetricDescriptor> =
        buildList {
            add(
                ScalarMetricDescriptor(
                    metricType = ScalarMetricTypes.HEART_RATE,
                    family = MetricFamilies.HEART_RATE,
                    unit = "bpm",
                    valueRange = ScalarValueRange(25.0, 250.0),
                    allowedContexts = HeartRateContexts.supported,
                ),
            )
            add(
                ScalarMetricDescriptor(
                    metricType = ScalarMetricTypes.RESPIRATORY_RATE,
                    family = MetricFamilies.RESPIRATORY_RATE,
                    unit = "breaths_per_minute",
                    valueRange = ScalarValueRange(5.0, 80.0),
                    allowedContexts = RespiratoryRateContexts.supported,
                ),
            )
            add(
                ScalarMetricDescriptor(
                    metricType = ScalarMetricTypes.HRV_RMSSD,
                    family = MetricFamilies.HRV,
                    unit = "ms",
                    valueRange = ScalarValueRange(0.0, 500.0, minInclusive = false),
                    allowedContexts = HrvContexts.supported,
                ),
            )

            fun body(
                metricType: String,
                unit: String,
                range: ScalarValueRange,
            ) = add(
                ScalarMetricDescriptor(
                    metricType = metricType,
                    family = MetricFamilies.BODY_MEASUREMENT,
                    unit = unit,
                    valueRange = range,
                ),
            )
            body(BodyMetricTypes.HEIGHT, "cm", ScalarValueRange(0.0, null, minInclusive = false))
            body(ScalarMetricTypes.BLOOD_GLUCOSE, "mg/dL", ScalarValueRange(0.0, null))
            body(ScalarMetricTypes.CORE_BODY_TEMPERATURE, "celsius", ScalarValueRange(0.0, null))
            body(ScalarMetricTypes.OXYGEN_SATURATION, "percent", ScalarValueRange(0.0, 100.0))
            body(BodyMetricTypes.WEIGHT, "kg", ScalarValueRange(0.0, null, minInclusive = false))
            body(BodyMetricTypes.BODY_FAT, "percent", ScalarValueRange(0.0, 100.0))
            body(BodyMetricTypes.MUSCLE, "kg", ScalarValueRange(0.0, null, minInclusive = false))
            body(BodyMetricTypes.WATER, "percent", ScalarValueRange(0.0, 100.0))
            body(BodyMetricTypes.VISCERAL_FAT, "rating", ScalarValueRange(0.0, null, minInclusive = false))

            fun extendedBody(
                metricType: String,
                unit: String,
                range: ScalarValueRange,
                supportsSegment: Boolean = false,
            ) = add(
                ScalarMetricDescriptor(
                    metricType = metricType,
                    family = MetricFamilies.BODY_MEASUREMENT,
                    unit = unit,
                    valueRange = range,
                    supportsSegment = supportsSegment,
                ),
            )
            extendedBody(BodyMetricTypes.FAT_MASS, "kg", ScalarValueRange(0.0, null, minInclusive = false))
            extendedBody(BodyMetricTypes.FAT_FREE_MASS, "kg", ScalarValueRange(0.0, null, minInclusive = false))
            extendedBody(BodyMetricTypes.BONE_MASS, "kg", ScalarValueRange(0.0, null, minInclusive = false))
            extendedBody(BodyMetricTypes.INTRACELLULAR_WATER, "kg", ScalarValueRange(0.0, null))
            extendedBody(BodyMetricTypes.EXTRACELLULAR_WATER, "kg", ScalarValueRange(0.0, null))
            extendedBody(BodyMetricTypes.BASAL_METABOLIC_RATE, "kcal", ScalarValueRange(0.0, null, minInclusive = false))
            extendedBody(
                BodyMetricTypes.SEGMENTAL_FAT_MASS,
                "kg",
                ScalarValueRange(0.0, null, minInclusive = false),
                supportsSegment = true,
            )
            extendedBody(
                BodyMetricTypes.SEGMENTAL_MUSCLE_MASS,
                "kg",
                ScalarValueRange(0.0, null, minInclusive = false),
                supportsSegment = true,
            )
            extendedBody(
                BodyMetricTypes.SEGMENTAL_FAT_FREE_MASS,
                "kg",
                ScalarValueRange(0.0, null, minInclusive = false),
                supportsSegment = true,
            )

            fun cardiovascular(
                metricType: String,
                unit: String,
            ) = add(
                ScalarMetricDescriptor(
                    metricType = metricType,
                    family = MetricFamilies.CARDIOVASCULAR,
                    unit = unit,
                    valueRange = ScalarValueRange(0.0, null, minInclusive = false),
                ),
            )
            cardiovascular(CardiovascularMetricTypes.PULSE_WAVE_VELOCITY, "m/s")
            cardiovascular(CardiovascularMetricTypes.VASCULAR_AGE, "years")
            cardiovascular(CardiovascularMetricTypes.STANDING_HEART_RATE, "bpm")
            cardiovascular(ScalarMetricTypes.VO2_MAX, "mL/kg/min")
            cardiovascular(ScalarMetricTypes.RUN_VO2_MAX, "mL/kg/min")
        }

    private val byType: Map<String, ScalarMetricDescriptor> =
        descriptors.associateBy { it.metricType }

    init {
        require(byType.size == descriptors.size) {
            "Duplicate scalar metric types in ScalarMetricRegistry"
        }
    }

    fun find(metricType: String): ScalarMetricDescriptor? = byType[metricType]

    val metricTypes: Set<String> = byType.keys
}
