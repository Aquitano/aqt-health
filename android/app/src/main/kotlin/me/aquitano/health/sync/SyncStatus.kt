package me.aquitano.health.sync

import androidx.work.Data
import androidx.work.WorkInfo
import androidx.work.workDataOf

/** [at] tells an active run's progress from what an interrupted attempt left on its work. */
fun SyncProgress.toData(at: Long): Data =
    workDataOf(
        "at" to at,
        "type" to type.name,
        "typeNumber" to typeNumber,
        "typeCount" to typeCount,
        "fullRead" to fullRead,
        "uploadedRecords" to uploadedRecords,
        "deletions" to deletions,
        "skipped" to skipped,
    )

private fun Data.toSyncProgress(): SyncProgress? {
    val type = SyncedType.entries.firstOrNull { it.name == getString("type") } ?: return null
    return SyncProgress(
        type,
        typeNumber = getInt("typeNumber", 0),
        typeCount = getInt("typeCount", 0),
        fullRead = getBoolean("fullRead", false),
        uploadedRecords = getInt("uploadedRecords", 0),
        deletions = getInt("deletions", 0),
        skipped = getInt("skipped", 0),
    )
}

/** What the screen says about the sync work. [fraction] is the share of record types a running sync has finished. */
data class SyncStatus(val running: Boolean, val headline: String, val detail: String? = null, val fraction: Float? = null)

private val batterySaving =
    setOf(
        WorkInfo.STOP_REASON_QUOTA,
        WorkInfo.STOP_REASON_APP_STANDBY,
        WorkInfo.STOP_REASON_BACKGROUND_RESTRICTION,
    )

/** Describes the hourly and on-demand sync work. [time] formats epoch milliseconds for the screen. */
fun syncStatus(works: List<WorkInfo>, nowMillis: Long, time: (Long) -> String): SyncStatus {
    // Both works can be running while one waits for the other's lock, so follow the one that reported last.
    works.filter { it.state == WorkInfo.State.RUNNING }.maxByOrNull { it.progress.getLong("at", 0) }?.let { running ->
        val progress = running.progress.toSyncProgress() ?: return SyncStatus(running = true, "Starting sync")
        val step = if (progress.fullRead) "Reading every stored record" else "Reading changes since the last sync"
        val deletions = if (progress.deletions > 0) ", ${progress.deletions} deletions" else ""
        val skipped = if (progress.skipped > 0) ", ${progress.skipped} skipped" else ""
        return SyncStatus(
            running = true,
            headline = "Syncing ${progress.type.label}, type ${progress.typeNumber} of ${progress.typeCount}",
            detail = "$step. ${progress.uploadedRecords} records sent$deletions$skipped so far.",
            fraction = (progress.typeNumber - 1).toFloat() / progress.typeCount,
        )
    }
    val next =
        works.filter { it.state == WorkInfo.State.ENQUEUED }.minByOrNull { it.nextScheduleTimeMillis }
            ?: return SyncStatus(running = false, "Hourly sync is off", "Save the server settings to turn it on.")
    val at = next.nextScheduleTimeMillis
    val start = if (at <= nowMillis) "once the phone is online and Android allows it" else "after ${time(at)}, once the phone is online"
    val resume = "It continues where it stopped, $start."
    // A stopped or failed run counts as an attempt. A finished hourly run resets the count.
    val stopped = if (next.runAttemptCount > 0) next.stopReason else WorkInfo.STOP_REASON_NOT_STOPPED
    return when (stopped) {
        WorkInfo.STOP_REASON_NOT_STOPPED ->
            if (next.runAttemptCount > 0) SyncStatus(running = false, "The last run did not finish", "Trying again $start.") else SyncStatus(running = false, "Next sync $start")
        WorkInfo.STOP_REASON_TIMEOUT, WorkInfo.STOP_REASON_FOREGROUND_SERVICE_TIMEOUT ->
            SyncStatus(running = false, "Android stopped the last run at its time limit", resume)
        WorkInfo.STOP_REASON_CONSTRAINT_CONNECTIVITY -> SyncStatus(running = false, "The last run stopped when the network dropped", resume)
        in batterySaving -> SyncStatus(running = false, "Android paused the last run to save battery", resume)
        else -> SyncStatus(running = false, "Android stopped the last run", resume)
    }
}
