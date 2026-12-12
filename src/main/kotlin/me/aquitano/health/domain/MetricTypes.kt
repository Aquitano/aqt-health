package me.aquitano.health.domain

object RecordTypes {
    const val STEP_INTERVAL = "step_interval"
    const val SLEEP_SESSION = "sleep_session"
    const val ACTIVITY_SUMMARY = "activity_summary"
    const val SLEEP_SUMMARY = "sleep_summary"
    const val BLOOD_PRESSURE = "blood_pressure"
    const val DAILY_METRIC = "daily_metric"
    const val WORKOUT = "workout"
    const val DATA_POINT = "data_point"

    /** Every point-in-time scalar metric; the metric type comes from the scalar registry. */
    const val SCALAR = "scalar"
}

object SleepStages {
    val supported =
        setOf("awake", "restless", "asleep", "light", "deep", "rem", "unknown")
}

object BodyMetricTypes {
    const val HEIGHT = "height"
    const val WEIGHT = "weight"
    const val BODY_FAT = "body_fat"
    const val MUSCLE = "muscle"
    const val WATER = "water"
    const val VISCERAL_FAT = "visceral_fat"
    const val FAT_MASS = "fat_mass"
    const val FAT_FREE_MASS = "fat_free_mass"
    const val BONE_MASS = "bone_mass"
    const val INTRACELLULAR_WATER = "intracellular_water"
    const val EXTRACELLULAR_WATER = "extracellular_water"
    const val BASAL_METABOLIC_RATE = "basal_metabolic_rate"
    const val SEGMENTAL_FAT_MASS = "segmental_fat_mass"
    const val SEGMENTAL_MUSCLE_MASS = "segmental_muscle_mass"
    const val SEGMENTAL_FAT_FREE_MASS = "segmental_fat_free_mass"
}

object BodySegments {
    val supported =
        setOf("left_arm", "right_arm", "left_leg", "right_leg", "trunk")
}

object CardiovascularMetricTypes {
    const val PULSE_WAVE_VELOCITY = "pulse_wave_velocity"
    const val VASCULAR_AGE = "vascular_age"
    const val STANDING_HEART_RATE = "standing_heart_rate"
}

object HeartRateContexts {
    val supported =
        setOf("resting", "active", "workout", "sleep", "general", "unknown", "standing")
}

object RespiratoryRateContexts {
    val supported =
        setOf("sleep", "resting", "general", "unknown")
}

object HrvContexts {
    val supported =
        setOf("sleep", "resting", "general", "unknown")
}
