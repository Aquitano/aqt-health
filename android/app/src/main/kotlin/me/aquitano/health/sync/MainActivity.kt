package me.aquitano.health.sync

import android.app.usage.UsageStatsManager
import android.content.Context
import android.content.Intent
import android.os.Bundle
import android.os.PowerManager
import androidx.activity.ComponentActivity
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.dp
import androidx.health.connect.client.HealthConnectClient
import androidx.health.connect.client.HealthConnectFeatures
import androidx.health.connect.client.PermissionController
import androidx.health.connect.client.permission.HealthPermission
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.repeatOnLifecycle
import androidx.work.WorkManager
import androidx.work.WorkQuery
import com.google.mlkit.common.MlKitException
import com.google.mlkit.vision.barcode.common.Barcode
import com.google.mlkit.vision.codescanner.GmsBarcodeScannerOptions
import com.google.mlkit.vision.codescanner.GmsBarcodeScanning
import kotlin.coroutines.cancellation.CancellationException
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.flowOf
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.launch

class MainActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        val state = AppState(this)
        setContent { AppTheme { SyncScreen(state) } }
    }
}

private const val BACKGROUND = HealthPermission.PERMISSION_READ_HEALTH_DATA_IN_BACKGROUND
private const val HISTORY = HealthPermission.PERMISSION_READ_HEALTH_DATA_HISTORY

@Composable
private fun SyncScreen(state: AppState) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    val report by state.report.collectAsState(initial = null)
    val hevy by state.hevy.collectAsState(initial = null)
    val skipped by state.skipped.collectAsState(initial = emptyList())
    // Unknown until the settings are read, so the welcome does not flash up on a phone that is connected.
    val saved by remember { state.settings.map { Loaded(it) } }.collectAsState(initial = null)
    val server = (saved ?: return).value
    val cursors by remember(server?.url) { server?.url?.let(state::cursors) ?: flowOf(emptyMap()) }.collectAsState(initial = emptyMap())
    val works by remember {
        WorkManager.getInstance(context).getWorkInfosFlow(WorkQuery.fromUniqueWorkNames(SyncSchedule.names))
    }.collectAsState(initial = emptyList())
    val status = syncStatus(works, System.currentTimeMillis()) { it.local() }
    LaunchedEffect(Unit) { if (state.settings.first() != null) SyncSchedule.ensurePeriodic(context) }

    val available = remember { HealthConnectClient.getSdkStatus(context) == HealthConnectClient.SDK_AVAILABLE }
    val client = remember { if (available) HealthConnectClient.getOrCreate(context) else null }
    val featureAvailable = { feature: Int ->
        client?.features?.getFeatureStatus(feature) == HealthConnectFeatures.FEATURE_STATUS_AVAILABLE
    }
    val requested =
        remember {
            SyncedType.entries.map { it.readPermission }.toSet() +
                listOfNotNull(
                    BACKGROUND.takeIf { featureAvailable(HealthConnectFeatures.FEATURE_READ_HEALTH_DATA_IN_BACKGROUND) },
                    HISTORY.takeIf { featureAvailable(HealthConnectFeatures.FEATURE_READ_HEALTH_DATA_HISTORY) },
                )
        }
    var granted by remember { mutableStateOf<Set<String>?>(null) }
    val permissions =
        rememberLauncherForActivityResult(PermissionController.createRequestPermissionResultContract()) {
            granted = it
            if (server != null && it.isNotEmpty()) SyncSchedule.now(context)
        }
    var limit by remember { mutableStateOf<String?>(null) }
    var latest by remember { mutableStateOf(emptyMap<SyncedType, Latest>()) }
    // Access can change in the Health Connect settings while the app is in the background, and so can the data.
    val lifecycle = LocalLifecycleOwner.current.lifecycle
    LaunchedEffect(client, lifecycle, report?.finishedAt) {
        lifecycle.repeatOnLifecycle(Lifecycle.State.RESUMED) {
            limit = backgroundLimit(context)
            val healthConnect = client ?: return@repeatOnLifecycle
            val access = healthConnect.permissionController.getGrantedPermissions()
            granted = access
            latest = latest.filterKeys { it.readPermission in access }
            SyncedType.entries.filter { it.readPermission in access }.forEach { type ->
                val value = healthConnect.latestOrNull(type)
                latest = if (value == null) latest - type else latest + (type to value)
            }
        }
    }

    var connecting by remember { mutableStateOf<Connecting?>(null) }
    val connect = { settings: ServerSettings ->
        connecting = Connecting.Checking
        scope.launch {
            val url = parseServerUrl(settings.url)
            val problem =
                when {
                    url == null -> "Use an https:// address."
                    !isKey(settings.apiKey) -> "A key has only letters, digits and signs, without spaces."
                    else -> AqtHealthClient(url, settings.apiKey).problem()
                }
            if (url == null || problem != null) {
                connecting = Connecting.Failed(problem.orEmpty(), retry = settings)
                return@launch
            }
            state.saveSettings(settings.copy(url = "$url"))
            SyncSchedule.ensurePeriodic(context)
            if (granted.orEmpty().isNotEmpty()) SyncSchedule.now(context)
            connecting = Connecting.Done
        }
        Unit
    }

    // A type read without history access still needs its backfill once that access is granted.
    val history = HISTORY in granted.orEmpty()
    val missing = granted?.let { requested - it }.orEmpty()
    MainScreen(
        ScreenState(
            server = server?.url?.removePrefix("https://")?.trimEnd('/'),
            connecting = connecting,
            status = status,
            report = report,
            types =
                SyncedType.entries.map { type ->
                    val progress =
                        when {
                            type.readPermission in missing -> TypeProgress.NOT_ALLOWED
                            cursors[type].let { it is Cursor.Incremental && (it.history || !history) } -> TypeProgress.SYNCED
                            else -> TypeProgress.WAITING
                        }
                    TypeState(type, progress, latest[type])
                },
            access =
                when {
                    client == null -> Access.Unavailable
                    granted == null || missing.isEmpty() -> Access.Complete
                    else -> Access.Missing(everything = missing == requested, background = BACKGROUND in missing, history = HISTORY in missing)
                },
            skipped = skipped,
            details =
                listOfNotNull(
                    limit,
                    hevy?.let {
                        "Latest Hevy workout: ${it.title.ifBlank { "untitled" }} on ${it.startAt.local()} with ${it.segments} sets, " +
                            "${it.withReps} with reps and ${it.withWeight} with weight."
                    },
                    "This phone ${if (featureAvailable(HealthConnectFeatures.FEATURE_EXERCISE_SESSION_IMPROVEMENTS)) "can" else "cannot"} store the weight of sets.",
                    "Version ${remember { context.packageManager.getPackageInfo(context.packageName, 0).versionName }}",
                ),
        ),
        ScreenActions(
            scan = {
                val options = GmsBarcodeScannerOptions.Builder().setBarcodeFormats(Barcode.FORMAT_QR_CODE).enableAutoZoom().build()
                GmsBarcodeScanning
                    .getClient(context, options)
                    .startScan()
                    .addOnSuccessListener { code ->
                        val settings = parsePairingCode(code.rawValue.orEmpty())
                        if (settings == null) connecting = Connecting.Failed("This is not a code of aqt-health connect.") else connect(settings)
                    }.addOnFailureListener { error ->
                        if ((error as? MlKitException)?.errorCode != MlKitException.CODE_SCANNER_CANCELLED) {
                            connecting = Connecting.Failed("The scanner did not start: ${error.message}")
                        }
                    }
            },
            connect = connect,
            sync = { SyncSchedule.now(context) },
            grantAccess = { permissions.launch(requested) },
            // After two denials Android stops showing the permission dialog, so offer the settings page too.
            openAccessSettings = { context.startActivity(Intent(HealthConnectClient.ACTION_HEALTH_CONNECT_SETTINGS)) },
            clearSkipped = { scope.launch { state.clearSkipped() } },
        ),
    )
}

private class Loaded<T>(val value: T)

/** One type that Health Connect cannot read should not hide the others. */
private suspend fun HealthConnectClient.latestOrNull(type: SyncedType): Latest? =
    try {
        latest(type)
    } catch (error: Exception) {
        if (error is CancellationException) throw error
        null
    }

// Android runs background work less often the less an app is opened, which is the usual cause of long gaps.
private fun backgroundLimit(context: Context): String {
    val bucket = context.getSystemService(UsageStatsManager::class.java).appStandbyBucket
    val name =
        when (bucket) {
            UsageStatsManager.STANDBY_BUCKET_ACTIVE -> return "Android runs the hourly sync on time while the app is in use."
            UsageStatsManager.STANDBY_BUCKET_WORKING_SET -> "working set"
            UsageStatsManager.STANDBY_BUCKET_FREQUENT -> "frequent"
            UsageStatsManager.STANDBY_BUCKET_RARE -> "rare"
            UsageStatsManager.STANDBY_BUCKET_RESTRICTED -> "restricted"
            else -> return "Android does not limit this app's background work."
        }
    val unrestricted =
        if (context.getSystemService(PowerManager::class.java).isIgnoringBatteryOptimizations(context.packageName)) {
            ""
        } else {
            " Setting the app's battery use to Unrestricted in Android settings should lift the limit, and this line shows whether it did."
        }
    return "Android limits this app's background work (standby bucket: $name), so syncs can be hours apart.$unrestricted"
}

class PermissionsRationaleActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        setContent {
            AppTheme {
                Text(
                    "AQT Health Sync reads the Health Connect data you allow and sends it only to the AQT Health " +
                        "server you configure. It does not write to Health Connect or share data with anyone else.",
                    Modifier.safeDrawingPadding().padding(20.dp),
                )
            }
        }
    }
}
