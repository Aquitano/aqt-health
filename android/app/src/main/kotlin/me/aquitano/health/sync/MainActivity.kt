package me.aquitano.health.sync

import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.compose.setContent
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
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
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedSecureTextField
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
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
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.unit.dp
import androidx.health.connect.client.HealthConnectClient
import androidx.health.connect.client.HealthConnectFeatures
import androidx.health.connect.client.PermissionController
import androidx.health.connect.client.permission.HealthPermission
import androidx.work.WorkInfo
import androidx.work.WorkManager
import java.time.Instant
import java.time.ZoneId
import java.time.format.DateTimeFormatter
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.map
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

@Composable
private fun SyncScreen(state: AppState) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    val report by state.report.collectAsState(initial = null)
    val hevy by state.hevy.collectAsState(initial = null)
    val saved by state.settings.collectAsState(initial = null)
    var url by rememberSaveable { mutableStateOf("") }
    val apiKey = rememberTextFieldState()
    var message by remember { mutableStateOf<String?>(null) }
    LaunchedEffect(Unit) {
        state.settings.first()?.let {
            url = it.url
            apiKey.setTextAndPlaceCursorAtEnd(it.apiKey)
            SyncSchedule.ensurePeriodic(context)
        }
    }

    val available = remember { HealthConnectClient.getSdkStatus(context) == HealthConnectClient.SDK_AVAILABLE }
    val client = remember { if (available) HealthConnectClient.getOrCreate(context) else null }
    val featureAvailable = { feature: Int ->
        client?.features?.getFeatureStatus(feature) == HealthConnectFeatures.FEATURE_STATUS_AVAILABLE
    }
    val requested =
        remember {
            SyncedType.entries.map { it.readPermission }.toSet() +
                listOfNotNull(
                    HealthPermission.PERMISSION_READ_HEALTH_DATA_IN_BACKGROUND
                        .takeIf { featureAvailable(HealthConnectFeatures.FEATURE_READ_HEALTH_DATA_IN_BACKGROUND) },
                    HealthPermission.PERMISSION_READ_HEALTH_DATA_HISTORY
                        .takeIf { featureAvailable(HealthConnectFeatures.FEATURE_READ_HEALTH_DATA_HISTORY) },
                )
        }
    var granted by remember { mutableStateOf(emptySet<String>()) }
    val permissions =
        rememberLauncherForActivityResult(PermissionController.createRequestPermissionResultContract()) { granted = it }
    LaunchedEffect(client) { client?.let { granted = it.permissionController.getGrantedPermissions() } }
    val syncing by remember {
        WorkManager.getInstance(context).getWorkInfosForUniqueWorkFlow(SyncSchedule.NOW)
            .map { infos -> infos.any { it.state == WorkInfo.State.RUNNING || it.state == WorkInfo.State.ENQUEUED } }
    }.collectAsState(initial = false)

    Column(
        Modifier.safeDrawingPadding().padding(20.dp).verticalScroll(rememberScrollState()),
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        Text("AQT Health Sync", style = MaterialTheme.typography.headlineSmall)
        Text("Sends Health Connect data to your AQT Health server every hour.")

        OutlinedTextField(
            value = url,
            onValueChange = { url = it },
            label = { Text("Server URL") },
            supportingText = { Text("HTTPS, or HTTP to a Tailscale host such as http://health.tailnet.ts.net:8080") },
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
                    parsed == null -> "Use an https:// URL, or http:// to a Tailscale host."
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

        if (client == null) {
            Text("Health Connect is not available on this phone.", color = MaterialTheme.colorScheme.error)
        } else {
            val readable = SyncedType.entries.count { it.readPermission in granted }
            val background = HealthPermission.PERMISSION_READ_HEALTH_DATA_IN_BACKGROUND in granted
            val history = HealthPermission.PERMISSION_READ_HEALTH_DATA_HISTORY in granted
            Text("Health Connect access: $readable of ${SyncedType.entries.size} data types")
            Text("Background reads: ${yesNo(background)}. Older than 30 days: ${yesNo(history)}.")
            OutlinedButton(onClick = { permissions.launch(requested) }) { Text("Grant Health Connect access") }
            val setWeight = featureAvailable(HealthConnectFeatures.FEATURE_EXERCISE_SESSION_IMPROVEMENTS)
            Text("This phone can store set weight: ${yesNo(setWeight)}")
        }

        Button(onClick = { SyncSchedule.now(context) }, enabled = saved != null && !syncing) {
            Text(if (syncing) "Syncing" else "Sync now")
        }
        report?.let {
            Text("Last sync ${it.finishedAt.local()}: ${it.uploadedRecords} records sent, ${it.deletions} deletions")
            it.error?.let { error -> Text(error, color = MaterialTheme.colorScheme.error) }
        }
        Text(
            hevy?.let {
                "Latest Hevy workout, ${it.title.ifBlank { "untitled" }} on ${it.startAt.local()}: " +
                    "${it.segments} sets, ${it.withReps} with reps, ${it.withWeight} with weight"
            } ?: "No Hevy workout synced yet",
        )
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
