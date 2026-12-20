package me.aquitano.health.sync

import android.content.Context
import androidx.health.connect.client.HealthConnectClient
import androidx.health.connect.client.permission.HealthPermission
import androidx.work.BackoffPolicy
import androidx.work.Constraints
import androidx.work.CoroutineWorker
import androidx.work.ExistingPeriodicWorkPolicy
import androidx.work.ExistingWorkPolicy
import androidx.work.NetworkType
import androidx.work.OneTimeWorkRequestBuilder
import androidx.work.OutOfQuotaPolicy
import androidx.work.PeriodicWorkRequestBuilder
import androidx.work.WorkManager
import androidx.work.WorkerParameters
import java.time.Instant
import java.util.concurrent.TimeUnit
import kotlin.coroutines.cancellation.CancellationException
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext

// The periodic sync and "Sync now" share one cursor per type, so they never run at once.
private val syncLock = Mutex()

class SyncWorker(context: Context, params: WorkerParameters) : CoroutineWorker(context, params) {
    override suspend fun doWork(): Result {
        val state = AppState(applicationContext)
        return syncLock.withLock {
            val settings = state.settings.first() ?: return Result.success()
            var sent: SyncProgress? = null
            val outcome =
                try {
                    sync(state, settings) { progress ->
                        sent = progress
                        setProgress(progress.toData(System.currentTimeMillis()))
                    }
                } catch (stopped: CancellationException) {
                    sent?.let { withContext(NonCancellable) { state.saveReport(it.report(error = null, stopped = true)) } }
                    throw stopped
                }
            val report = sent.report(error = (outcome as? SyncOutcome.Failed)?.reason)
            // Written under the lock and to the end, so a stop cannot leave an older run's report on screen.
            withContext(NonCancellable) { state.saveReport(report) }
            when {
                outcome is SyncOutcome.Failed && outcome.retryable -> Result.retry()
                outcome is SyncOutcome.Failed -> Result.failure()
                else -> Result.success()
            }
        }
    }

    private suspend fun sync(state: AppState, settings: ServerSettings, onProgress: suspend (SyncProgress) -> Unit): SyncOutcome {
        val url = parseServerUrl(settings.url) ?: return SyncOutcome.Failed("The server URL is not valid", retryable = false)
        if (HealthConnectClient.getSdkStatus(applicationContext) != HealthConnectClient.SDK_AVAILABLE) {
            return SyncOutcome.Failed("Health Connect is not available on this phone", retryable = false)
        }
        val client = HealthConnectClient.getOrCreate(applicationContext)
        val granted = client.permissionController.getGrantedPermissions()
        val types = SyncedType.entries.filter { it.readPermission in granted }
        if (types.isEmpty()) return SyncOutcome.Failed("Grant Health Connect access in the app first", retryable = false)
        val history = HealthPermission.PERMISSION_READ_HEALTH_DATA_HISTORY in granted
        return try {
            val api = AqtHealthClient(url, settings.apiKey)
            SyncEngine(HealthConnectStore(client), state.progress(url), api, onProgress = onProgress).sync(types, history)
        } catch (denied: SecurityException) {
            SyncOutcome.Failed("Health Connect refused a read. Allow background access in the app. ${denied.message}", retryable = false)
        } catch (error: Exception) {
            if (error is CancellationException) throw error
            SyncOutcome.Failed("${error::class.simpleName}: ${error.message}", retryable = true)
        }
    }
}

private fun SyncProgress?.report(error: String?, stopped: Boolean = false) =
    SyncReport(
        finishedAt = Instant.now().iso(),
        uploadedRecords = this?.uploadedRecords ?: 0,
        deletions = this?.deletions ?: 0,
        error = error,
        stopped = stopped,
        skipped = this?.skipped ?: 0,
        skippedRecords = this?.skippedRecords.orEmpty(),
    )

object SyncSchedule {
    private const val PERIODIC = "health-connect-sync"
    private const val NOW = "health-connect-sync-now"

    /** The unique work names of the hourly and the on-demand sync. */
    val names = listOf(PERIODIC, NOW)

    private val online = Constraints.Builder().setRequiredNetworkType(NetworkType.CONNECTED).build()

    /** Syncs every hour. A run with no new records sends nothing, so it does not wake the server. */
    fun ensurePeriodic(context: Context) {
        val request =
            PeriodicWorkRequestBuilder<SyncWorker>(1, TimeUnit.HOURS)
                .setConstraints(online)
                .setBackoffCriteria(BackoffPolicy.EXPONENTIAL, 5, TimeUnit.MINUTES)
                .build()
        WorkManager.getInstance(context).enqueueUniquePeriodicWork(PERIODIC, ExistingPeriodicWorkPolicy.KEEP, request)
    }

    /** Replaces an on-demand run still waiting, for example in a retry backoff. The screen disables this while one runs. */
    fun now(context: Context) {
        val request =
            OneTimeWorkRequestBuilder<SyncWorker>()
                .setConstraints(online)
                .setExpedited(OutOfQuotaPolicy.RUN_AS_NON_EXPEDITED_WORK_REQUEST)
                .build()
        WorkManager.getInstance(context).enqueueUniqueWork(NOW, ExistingWorkPolicy.REPLACE, request)
    }
}
