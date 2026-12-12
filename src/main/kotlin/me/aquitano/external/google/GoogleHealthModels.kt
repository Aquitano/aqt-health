package me.aquitano.external.google

import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.put
import java.time.Instant
import java.time.LocalDate
import java.time.ZoneOffset

const val GOOGLE_HEALTH_PROVIDER_CODE = "google_health"

const val GOOGLE_HEALTH_DISPLAY_NAME = "Google Health"

private const val FITNESS = "activity_and_fitness"
private const val MEASUREMENTS = "health_metrics_and_measurements"
private const val NUTRITION = "nutrition"

enum class GoogleHealthFetch(
    val timeField: String,
    val byDate: Boolean = false,
) {
    Interval("interval.start_time"),
    Sample("sample_time.physical_time"),
    Session("interval.civil_start_time", byDate = true),
    Sleep("interval.end_time"),
    Daily("date", byDate = true),
    ActivityRollUp("", byDate = true),
    Current(""),
}

enum class GoogleHealthEndpoint {
    Reconcile,
    List,
    BetaList,
    BetaReconcile,
    Account,
    ExerciseTcx,
}

val activityRollUpTypes = listOf("distance", "total-calories", "active-minutes", "heart-rate", "active-energy-burned", "altitude", "calories-in-heart-rate-zone")

enum class GoogleHealthDataType(
    val code: String,
    scope: String,
    val fetch: GoogleHealthFetch,
    val endpoint: GoogleHealthEndpoint = GoogleHealthEndpoint.Reconcile,
    val maxPageSize: Int = 10_000,
) {
    Steps("steps", FITNESS, GoogleHealthFetch.Interval),
    Sleep("sleep", "sleep", GoogleHealthFetch.Sleep, maxPageSize = 25),
    HeartRate("heart-rate", MEASUREMENTS, GoogleHealthFetch.Sample),
    Weight("weight", MEASUREMENTS, GoogleHealthFetch.Sample),
    BodyFat("body-fat", MEASUREMENTS, GoogleHealthFetch.Sample),
    HeartRateVariability("heart-rate-variability", MEASUREMENTS, GoogleHealthFetch.Sample),
    RespiratoryRateSleepSummary("respiratory-rate-sleep-summary", MEASUREMENTS, GoogleHealthFetch.Sample),
    DailyRestingHeartRate("daily-resting-heart-rate", MEASUREMENTS, GoogleHealthFetch.Daily),
    DailyHeartRateVariability("daily-heart-rate-variability", MEASUREMENTS, GoogleHealthFetch.Daily),
    DailyOxygenSaturation("daily-oxygen-saturation", MEASUREMENTS, GoogleHealthFetch.Daily),
    DailyRespiratoryRate("daily-respiratory-rate", MEASUREMENTS, GoogleHealthFetch.Daily),
    DailySleepTemperature("daily-sleep-temperature-derivations", MEASUREMENTS, GoogleHealthFetch.Daily),
    Activity("activity", FITNESS, GoogleHealthFetch.ActivityRollUp),
    Exercise("exercise", FITNESS, GoogleHealthFetch.Session, maxPageSize = 25),
    Height("height", MEASUREMENTS, GoogleHealthFetch.Sample),
    BloodGlucose("blood-glucose", MEASUREMENTS, GoogleHealthFetch.Sample),
    CoreBodyTemperature("core-body-temperature", MEASUREMENTS, GoogleHealthFetch.Sample),
    OxygenSaturation("oxygen-saturation", MEASUREMENTS, GoogleHealthFetch.Sample),
    Vo2Max("vo2-max", FITNESS, GoogleHealthFetch.Sample),
    RunVo2Max("run-vo2-max", FITNESS, GoogleHealthFetch.Sample),
    DailyVo2Max("daily-vo2-max", FITNESS, GoogleHealthFetch.Daily),
    DailyHeartRateZones("daily-heart-rate-zones", MEASUREMENTS, GoogleHealthFetch.Daily),
    ActiveEnergyBurned("active-energy-burned", FITNESS, GoogleHealthFetch.Interval),
    BasalEnergyBurned("basal-energy-burned", FITNESS, GoogleHealthFetch.Interval),
    ActiveMinutes("active-minutes", FITNESS, GoogleHealthFetch.Interval),
    ActiveZoneMinutes("active-zone-minutes", FITNESS, GoogleHealthFetch.Interval),
    ActivityLevel("activity-level", FITNESS, GoogleHealthFetch.Interval),
    Altitude("altitude", FITNESS, GoogleHealthFetch.Interval),
    Distance("distance", FITNESS, GoogleHealthFetch.Interval),
    Floors("floors", FITNESS, GoogleHealthFetch.Interval),
    SedentaryPeriod("sedentary-period", FITNESS, GoogleHealthFetch.Interval),
    SwimLengthsData("swim-lengths-data", FITNESS, GoogleHealthFetch.Interval),
    TimeInHeartRateZone("time-in-heart-rate-zone", FITNESS, GoogleHealthFetch.Interval),
    NutritionLog("nutrition-log", NUTRITION, GoogleHealthFetch.Session),
    HydrationLog("hydration-log", NUTRITION, GoogleHealthFetch.Session),
    Electrocardiogram("electrocardiogram", "ecg", GoogleHealthFetch.Interval, GoogleHealthEndpoint.List, maxPageSize = 25),
    IrregularRhythmNotification("irregular-rhythm-notification", "irn", GoogleHealthFetch.Session, GoogleHealthEndpoint.List),
    HeartRateNotification("heart-rate-notification", MEASUREMENTS, GoogleHealthFetch.Interval, GoogleHealthEndpoint.BetaList),
    SkinTemperatureSensors("skin-temperature-sensors", MEASUREMENTS, GoogleHealthFetch.Sample, GoogleHealthEndpoint.BetaList),
    MindfulnessSession("mindfulness-session", "mindfulness", GoogleHealthFetch.Interval, GoogleHealthEndpoint.BetaReconcile),
    Speed("speed", FITNESS, GoogleHealthFetch.Sample, GoogleHealthEndpoint.BetaReconcile),
    StepCadence("step-cadence", FITNESS, GoogleHealthFetch.Sample, GoogleHealthEndpoint.BetaReconcile),
    StrideLength("stride-length", FITNESS, GoogleHealthFetch.Sample, GoogleHealthEndpoint.BetaReconcile),
    RunningVerticalOscillation("running-vertical-oscillation", FITNESS, GoogleHealthFetch.Sample, GoogleHealthEndpoint.BetaReconcile),
    ExerciseTcx("exercise-tcx", "location", GoogleHealthFetch.Session, GoogleHealthEndpoint.ExerciseTcx, maxPageSize = 25),
    Profile("profile", "profile", GoogleHealthFetch.Current, GoogleHealthEndpoint.Account),
    Settings("settings", "settings", GoogleHealthFetch.Current, GoogleHealthEndpoint.Account),
    PairedDevices("paired-devices", "settings", GoogleHealthFetch.Current, GoogleHealthEndpoint.Account, maxPageSize = 100),
    IrnProfile("irn-profile", "irn", GoogleHealthFetch.Current, GoogleHealthEndpoint.Account),
    ;

    val scope = "https://www.googleapis.com/auth/googlehealth.$scope.readonly"
    val field = code.split('-').mapIndexed { index, part -> if (index == 0) part else part.replaceFirstChar(Char::uppercase) }.joinToString("")
    val isReconciledSession = fetch == GoogleHealthFetch.Session && endpoint == GoogleHealthEndpoint.Reconcile
    private val filterField = "${code.replace('-', '_')}.${fetch.timeField}"

    fun filter(
        from: Instant,
        to: Instant,
    ): String {
        if (this == Electrocardiogram) return """$filterField >= "$from""""
        if (!fetch.byDate) return """$filterField >= "$from" AND $filterField < "$to""""
        val (start, end) = civilDates(from, to)
        // A UTC window can include session starts on either adjacent local date.
        if (isReconciledSession) return """$filterField >= "${start.minusDays(1)}" AND $filterField < "${end.plusDays(1)}""""
        return """$filterField >= "$start" AND $filterField < "$end""""
    }

    companion object {
        val codes: List<String> = entries.map { it.code }
        private val byCode = entries.associateBy { it.code }

        fun fromCode(code: String): GoogleHealthDataType = byCode.getValue(code)

        fun grantedCodes(scope: String): List<String> {
            val granted = scope.split(' ').toSet()
            return entries
                .filter { it.scope in granted }
                .filter { it != Activity || HeartRate.scope in granted }
                .filter { it != ExerciseTcx || Exercise.scope in granted }
                .map { it.code }
        }
    }
}

val GOOGLE_HEALTH_SCOPES = GoogleHealthDataType.entries.map { it.scope }.distinct()

/**
 * The UTC dates a sync window covers, end exclusive. Windows are UTC-day aligned; the still-open
 * day ends before midnight and still covers its whole date.
 */
internal fun civilDates(
    from: Instant,
    to: Instant,
): Pair<LocalDate, LocalDate> =
    from.atOffset(ZoneOffset.UTC).toLocalDate() to
        to
            .minusNanos(1)
            .atOffset(ZoneOffset.UTC)
            .toLocalDate()
            .plusDays(1)

data class GoogleHealthPage(
    val pageIndex: Int,
    val payload: JsonObject,
) {
    fun toJson(): JsonObject =
        buildJsonObject {
            put("pageIndex", pageIndex)
            put("payload", payload)
        }
}

data class GoogleHealthFetchResult(
    val dataType: GoogleHealthDataType,
    val pages: List<GoogleHealthPage>,
    val dataPoints: List<JsonObject>,
)

class GoogleHealthUnauthorizedException(
    message: String,
) : RuntimeException(message)

class GoogleHealthHttpException(
    val code: String,
    message: String,
    val oauthError: String? = null,
    cause: Throwable? = null,
) : RuntimeException(message, cause)
