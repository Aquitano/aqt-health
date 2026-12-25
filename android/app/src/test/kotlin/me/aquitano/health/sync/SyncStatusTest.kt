package me.aquitano.health.sync

import androidx.work.WorkInfo
import java.util.UUID
import org.junit.Assert.assertEquals
import org.junit.Test

class SyncStatusTest {
    private val now = 1_000_000L
    private val time = { millis: Long -> "t+${(millis - now) / 60_000}m" }

    private fun work(state: WorkInfo.State, progress: SyncProgress? = null, attempts: Int = 0, next: Long = now + 3_600_000, stopReason: Int = WorkInfo.STOP_REASON_NOT_STOPPED) =
        WorkInfo(
            UUID.randomUUID(),
            state,
            emptySet(),
            progress = progress?.toData(at = now) ?: androidx.work.Data.EMPTY,
            runAttemptCount = attempts,
            nextScheduleTimeMillis = next,
            stopReason = stopReason,
        )

    @Test
    fun `the status says what the sync work is doing`() {
        val running = work(WorkInfo.State.RUNNING, SyncProgress(SyncedType.HEART_RATE, 4, 13, fullRead = true, uploadedRecords = 1500, deletions = 2))
        assertEquals(
            SyncStatus(true, "Syncing heart rate, type 4 of 13", "Reading every stored record. 1500 records sent, 2 deletions so far.", 3f / 13),
            syncStatus(listOf(work(WorkInfo.State.ENQUEUED), running), now, time),
        )

        val stopped = work(WorkInfo.State.ENQUEUED, attempts = 1, next = now + 300_000, stopReason = WorkInfo.STOP_REASON_TIMEOUT)
        assertEquals(
            SyncStatus(false, "Android stopped the last run at its time limit", "It continues where it stopped, after t+5m, once the phone is online."),
            syncStatus(listOf(work(WorkInfo.State.ENQUEUED), stopped), now, time),
        )

        val retrying = work(WorkInfo.State.ENQUEUED, attempts = 2, next = now - 1)
        assertEquals(
            SyncStatus(false, "The last run did not finish", "Trying again once the phone is online and Android allows it."),
            syncStatus(listOf(retrying), now, time),
        )

        assertEquals(SyncStatus(false, "Next sync after t+60m, once the phone is online"), syncStatus(listOf(work(WorkInfo.State.ENQUEUED), work(WorkInfo.State.SUCCEEDED)), now, time))
        assertEquals("Hourly sync is off", syncStatus(emptyList(), now, time).headline)
    }
}
