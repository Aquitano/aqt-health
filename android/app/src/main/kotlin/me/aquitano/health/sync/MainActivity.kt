package me.aquitano.health.sync

import android.app.usage.UsageStatsManager
import android.content.Context
import android.content.Intent
import android.os.Bundle
import android.os.PowerManager
import androidx.activity.ComponentActivity
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.compose.setContent
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.input.rememberTextFieldState
import androidx.compose.foundation.text.input.setTextAndPlaceCursorAtEnd
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Button
import androidx.compose.material3.Card
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedSecureTextField
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.input.KeyboardType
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
import java.time.Instant
import java.time.ZoneId
import java.time.format.DateTimeFormatter
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.flowOf
import kotlinx.coroutines.launch

class MainActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        val state = AppState(this)
        setContent {
            MaterialTheme {
                Surface(Modifier.fillMaxSize()) { SyncScreen(state) }
            }
        }
    }
}

private val localTime = DateTimeFormatter.ofPattern("d MMM, HH:mm").withZone(ZoneId.systemDefault())

private fun String.local() = localTime.format(Instant.parse(this))

private fun Long.local() = localTime.format(Instant.ofEpochMilli(this))

private const val BACKGROUND = HealthPermission.PERMISSION_READ_HEALTH_DATA_IN_BACKGROUND
private const val HISTORY = HealthPermission.PERMISSION_READ_HEALTH_DATA_HISTORY

@Composable
private fun SyncScreen(state: AppState) {
    val context = LocalContext.current
    val report by state.report.collectAsState(initial = null)
    val hevy by state.hevy.collectAsState(initial = null)
    val skipped by state.skipped.collectAsState(initial = emptyList())
    val scope = rememberCoroutineScope()
    val saved by state.settings.collectAsState(initial = null)
    val cursors by remember(saved?.url) { saved?.url?.let(state::cursors) ?: flowOf(emptyMap()) }.collectAsState(initial = emptyMap())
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
        rememberLauncherForActivityResult(PermissionController.createRequestPermissionResultContract()) { granted = it }
    // Access can change in the Health Connect settings while the app is in the background.
    val lifecycle = LocalLifecycleOwner.current.lifecycle
    LaunchedEffect(client, lifecycle) {
        val healthConnect = client ?: return@LaunchedEffect
        lifecycle.repeatOnLifecycle(Lifecycle.State.RESUMED) { granted = healthConnect.permissionController.getGrantedPermissions() }
    }
    var limit by remember { mutableStateOf<String?>(null) }
    LaunchedEffect(lifecycle) { lifecycle.repeatOnLifecycle(Lifecycle.State.RESUMED) { limit = backgroundLimit(context) } }
    val allowed = SyncedType.entries.filter { it.readPermission in granted.orEmpty() }
    // A type read without history access still needs its backfill once that access is granted.
    val history = HISTORY in granted.orEmpty()
    val unread = allowed.filter { type -> cursors[type].let { it !is Cursor.Incremental || history && !it.history } }
    val version = remember { context.packageManager.getPackageInfo(context.packageName, 0).versionName }

    Column(
        Modifier.safeDrawingPadding().padding(16.dp).verticalScroll(rememberScrollState()),
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        Text("AQT Health Sync", style = MaterialTheme.typography.headlineSmall)
        Text("Sends Health Connect data to your AQT Health server every hour. Version $version.")
        SyncCard(status, report, limit, allowed.size, unread, canSync = saved != null && !status.running) { SyncSchedule.now(context) }
        if (skipped.isNotEmpty()) SkippedCard(skipped) { scope.launch { state.clearSkipped() } }
        if (client == null) {
            Text("Health Connect is not available on this phone.", color = MaterialTheme.colorScheme.error)
        } else {
            AccessCard(
                granted = granted,
                requested = requested,
                setWeight = featureAvailable(HealthConnectFeatures.FEATURE_EXERCISE_SESSION_IMPROVEMENTS),
                onGrant = { permissions.launch(requested) },
                // After two denials Android stops showing the permission dialog, so offer the settings page too.
                onOpenSettings = { context.startActivity(Intent(HealthConnectClient.ACTION_HEALTH_CONNECT_SETTINGS)) },
            )
        }
        ServerCard(state)
        Section("Hevy check") {
            Text(
                hevy?.let {
                    "Latest Hevy workout, ${it.title.ifBlank { "untitled" }} on ${it.startAt.local()}: " +
                        "${it.segments} sets, ${it.withReps} with reps, ${it.withWeight} with weight"
                } ?: "No Hevy workout synced yet",
            )
        }
    }
}

@Composable
private fun Section(title: String, content: @Composable ColumnScope.() -> Unit) {
    Card(Modifier.fillMaxWidth()) {
        Column(Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            Text(title, style = MaterialTheme.typography.titleMedium)
            content()
        }
    }
}

@Composable
private fun SyncCard(
    status: SyncStatus,
    report: SyncReport?,
    limit: String?,
    allowed: Int,
    unread: List<SyncedType>,
    canSync: Boolean,
    onSync: () -> Unit,
) {
    Section("Sync") {
        Text(status.headline, style = MaterialTheme.typography.bodyLarge)
        if (status.running) {
            val fraction = status.fraction
            if (fraction == null) {
                LinearProgressIndicator(Modifier.fillMaxWidth())
            } else {
                LinearProgressIndicator(progress = { fraction }, modifier = Modifier.fillMaxWidth())
            }
        }
        status.detail?.let { Text(it) }
        limit?.let { Text(it, color = MaterialTheme.colorScheme.onSurfaceVariant) }
        if (allowed > 0) {
            Text(
                if (unread.isEmpty()) {
                    "Full read finished for all $allowed allowed types."
                } else {
                    "Full read finished for ${allowed - unread.size} of $allowed allowed types. Still to read: ${unread.joinToString { it.label }}."
                },
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
        Button(onClick = onSync, enabled = canSync) { Text(if (status.running) "Syncing" else "Sync now") }
        report?.let { LastRun(it) }
    }
}

@Composable
private fun LastRun(report: SyncReport) {
    val deletions = if (report.deletions > 0) ", ${report.deletions} deletions" else ""
    Text("Last run ${report.finishedAt.local()}: ${report.uploadedRecords} records sent$deletions", style = MaterialTheme.typography.titleSmall)
    val error = report.error
    when {
        error != null -> {
            Text(error.substringBefore('\n'), color = MaterialTheme.colorScheme.error)
            val raw = error.substringAfter('\n', missingDelimiterValue = "")
            if (raw.isNotBlank()) {
                Text(raw, style = MaterialTheme.typography.bodySmall, fontFamily = FontFamily.Monospace, color = MaterialTheme.colorScheme.onSurfaceVariant)
            }
        }
        report.stopped -> Text("Android stopped it before it finished. The next run continues from there.")
        else -> Text("Finished without errors.")
    }
    if (report.skipped > 0) Text("${report.skipped} records left out, listed under Not sent.")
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

@Composable
private fun SkippedCard(skipped: List<String>, onClear: () -> Unit) {
    Section("Not sent") {
        Text("The server cannot take these Health Connect records, so the sync leaves them out. Newest first.")
        Text(
            skipped.asReversed().joinToString("\n"),
            style = MaterialTheme.typography.bodySmall,
            fontFamily = FontFamily.Monospace,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
        )
        TextButton(onClick = onClear) { Text("Clear list") }
    }
}

@Composable
private fun AccessCard(granted: Set<String>?, requested: Set<String>, setWeight: Boolean, onGrant: () -> Unit, onOpenSettings: () -> Unit) {
    Section("Health Connect access") {
        val missing = granted?.let { requested - it }
        when {
            missing == null -> Text("Checking access")
            missing.isEmpty() -> {
                Text("All ${requested.size} permissions the app asks for are granted.")
                OutlinedButton(onClick = {}, enabled = false) { Text("All access granted") }
            }
            else -> {
                val types = SyncedType.entries.filter { it.readPermission in missing }
                if (types.isNotEmpty()) Text("Not allowed: ${types.joinToString { it.label }}.")
                if (BACKGROUND in missing) {
                    Text("Background reads are off, so the hourly sync cannot read Health Connect.", color = MaterialTheme.colorScheme.error)
                }
                if (HISTORY in missing) Text("Data older than 30 days is not readable.")
                Button(onClick = onGrant) { Text("Grant access") }
                TextButton(onClick = onOpenSettings) { Text("Open Health Connect settings") }
                Text("There, open App permissions and choose AQT Health Sync.", color = MaterialTheme.colorScheme.onSurfaceVariant)
            }
        }
        Text("This phone can store set weight: ${yesNo(setWeight)}", color = MaterialTheme.colorScheme.onSurfaceVariant)
    }
}

@Composable
private fun ServerCard(state: AppState) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    var url by rememberSaveable { mutableStateOf("") }
    val apiKey = rememberTextFieldState()
    var message by remember { mutableStateOf<String?>(null) }
    LaunchedEffect(Unit) {
        state.settings.first()?.let {
            url = it.url
            apiKey.setTextAndPlaceCursorAtEnd(it.apiKey)
        }
    }
    Section("Server") {
        OutlinedTextField(
            value = url,
            onValueChange = { url = it },
            label = { Text("Server URL") },
            supportingText = { Text("HTTPS only, for example https://health.tailnet.ts.net") },
            singleLine = true,
            keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Uri),
            modifier = Modifier.fillMaxWidth(),
        )
        OutlinedSecureTextField(
            state = apiKey,
            label = { Text("API key") },
            modifier = Modifier.fillMaxWidth(),
        )
        Button(onClick = {
            val parsed = parseServerUrl(url)
            val key = apiKey.text.toString().trim()
            message =
                when {
                    parsed == null -> "Use an https:// URL."
                    key.isEmpty() -> "Enter the API key."
                    else -> {
                        scope.launch {
                            state.saveSettings(ServerSettings(parsed.toString(), key))
                            SyncSchedule.ensurePeriodic(context)
                        }
                        "Saved. Hourly sync is on."
                    }
                }
        }) { Text("Save") }
        message?.let { Text(it) }
    }
}

private fun yesNo(value: Boolean) = if (value) "yes" else "no"

class PermissionsRationaleActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        setContent {
            MaterialTheme {
                Surface(Modifier.fillMaxSize()) {
                    Text(
                        "AQT Health Sync reads the Health Connect data you allow and sends it only to the AQT Health " +
                            "server you configure. It does not write to Health Connect or share data with anyone else.",
                        Modifier.safeDrawingPadding().padding(20.dp),
                    )
                }
            }
        }
    }
}
