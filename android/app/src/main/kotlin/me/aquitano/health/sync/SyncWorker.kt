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
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock

// The periodic sync and "Sync now" share one cursor per type, so they never run at once.
private val syncLock = Mutex()

class SyncWorker(context: Context, params: WorkerParameters) : CoroutineWorker(context, params) {
    override suspend fun doWork(): Result {
        val state = AppState(applicationContext)
        val outcome =
            syncLock.withLock {
                val settings = state.settings.first() ?: return Result.success()
                sync(state, settings)
            }
        val report =
            when (outcome) {
                is SyncOutcome.Done -> SyncReport(Instant.now().iso(), outcome.uploadedRecords, outcome.deletions)
                is SyncOutcome.Failed -> SyncReport(Instant.now().iso(), 0, 0, outcome.reason)
            }
        state.saveReport(report)
        return when {
            outcome is SyncOutcome.Failed && outcome.retryable -> Result.retry()
            outcome is SyncOutcome.Failed -> Result.failure()
            else -> Result.success()
        }
    }

    private suspend fun sync(state: AppState, settings: ServerSettings): SyncOutcome {
        val url = parseServerUrl(settings.url) ?: return SyncOutcome.Failed("The server URL is not valid", retryable = false)
        if (HealthConnectClient.getSdkStatus(applicationContext) != HealthConnectClient.SDK_AVAILABLE) {
            return SyncOutcome.Failed("Health Connect is not available on this phone", retryable = false)
        }
        val client = HealthConnectClient.getOrCreate(applicationContext)
        val granted = client.permissionController.getGrantedPermissions()
        val types = SyncedType.entries.filter { it.readPermission in granted }
        if (types.isEmpty()) return SyncOutcome.Failed("Grant Health Connect access in the app first", retryable = false)
        val progress = state.progress(url, history = HealthPermission.PERMISSION_READ_HEALTH_DATA_HISTORY in granted)
        return try {
            SyncEngine(HealthConnectStore(client), progress, AqtHealthClient(url, settings.apiKey)).sync(types)
        } catch (denied: SecurityException) {
            SyncOutcome.Failed("Health Connect refused a read. Allow background access in the app. ${denied.message}", retryable = false)
        } catch (error: Exception) {
            if (error is CancellationException) throw error
            SyncOutcome.Failed("${error::class.simpleName}: ${error.message}", retryable = true)
        }
    }
}

object SyncSchedule {
    private const val PERIODIC = "health-connect-sync"
    const val NOW = "health-connect-sync-now"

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

    fun now(context: Context) {
        val request =
            OneTimeWorkRequestBuilder<SyncWorker>()
                .setConstraints(online)
                .setExpedited(OutOfQuotaPolicy.RUN_AS_NON_EXPEDITED_WORK_REQUEST)
                .build()
        WorkManager.getInstance(context).enqueueUniqueWork(NOW, ExistingWorkPolicy.KEEP, request)
    }
}
