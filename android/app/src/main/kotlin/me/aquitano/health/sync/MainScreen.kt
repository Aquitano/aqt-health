package me.aquitano.health.sync

import androidx.compose.foundation.clickable
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.input.rememberTextFieldState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Button
import androidx.compose.material3.Card
import androidx.compose.material3.CardDefaults
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedSecureTextField
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.dynamicDarkColorScheme
import androidx.compose.material3.dynamicLightColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import java.time.Instant
import java.time.LocalDate
import java.time.ZoneId
import java.time.format.DateTimeFormatter

/** An attempt to connect to a server. */
sealed interface Connecting {
    data object Checking : Connecting

    data object Done : Connecting

    /** [retry] is there when trying the same again can help. */
    data class Failed(val message: String, val retry: ServerSettings? = null) : Connecting
}

sealed interface Access {
    data object Unavailable : Access

    data object Complete : Access

    data class Missing(val everything: Boolean, val background: Boolean, val history: Boolean) : Access
}

/** [SYNCED] means that everything stored was sent once. What came after the last sync follows with the next one. */
enum class TypeProgress { SYNCED, WAITING, NOT_ALLOWED }

data class TypeState(val type: SyncedType, val progress: TypeProgress, val latest: Latest?)

/** Everything the screen shows. */
data class ScreenState(
    /** The address of the connected server, without https. */
    val server: String?,
    val connecting: Connecting?,
    val status: SyncStatus,
    val report: SyncReport?,
    val types: List<TypeState>,
    val access: Access,
    val skipped: List<String>,
    val details: List<String>,
)

class ScreenActions(
    val scan: () -> Unit,
    val connect: (ServerSettings) -> Unit,
    val sync: () -> Unit,
    val grantAccess: () -> Unit,
    val openAccessSettings: () -> Unit,
    val clearSkipped: () -> Unit,
)

private val zone: ZoneId get() = ZoneId.systemDefault()
private val clock = DateTimeFormatter.ofPattern("HH:mm")
private val dayAndClock = DateTimeFormatter.ofPattern("d MMM, HH:mm")

internal fun Instant.local(): String {
    val here = atZone(zone)
    return (if (here.toLocalDate() == LocalDate.now(zone)) clock else dayAndClock).format(here)
}

internal fun String.local() = Instant.parse(this).local()

internal fun Long.local() = Instant.ofEpochMilli(this).local()

/** The colors of the phone, light or dark. */
@Composable
fun AppTheme(content: @Composable () -> Unit) {
    val context = LocalContext.current
    val colors = if (isSystemInDarkTheme()) dynamicDarkColorScheme(context) else dynamicLightColorScheme(context)
    MaterialTheme(colorScheme = colors) { Surface(Modifier.fillMaxSize(), content = content) }
}

@Composable
fun MainScreen(state: ScreenState, actions: ScreenActions) {
    Column(
        Modifier.verticalScroll(rememberScrollState()).safeDrawingPadding().padding(horizontal = 16.dp, vertical = 24.dp),
        verticalArrangement = Arrangement.spacedBy(16.dp),
    ) {
        if (state.server == null) {
            Welcome(state.connecting, actions)
            return@Column
        }
        val access = state.access
        if (access is Access.Missing && access.everything) {
            Text("One more step", style = MaterialTheme.typography.headlineMedium)
            AccessCard(access, actions)
        } else {
            Status(state, actions.sync)
            AccessCard(access, actions)
            if (access != Access.Unavailable) DataCard(state.types)
        }
        if (state.skipped.isNotEmpty()) SkippedCard(state.skipped, actions.clearSkipped)
        ServerCard(state.server, state.connecting, actions)
        Folded("Details") { state.details.forEach { Text(it, style = MaterialTheme.typography.bodyMedium) } }
    }
}

@Composable
private fun Welcome(connecting: Connecting?, actions: ScreenActions) {
    Text("Connect your server", style = MaterialTheme.typography.headlineMedium)
    Text("AQT Health Sync sends the health data of this phone to your own server, every hour.")
    Text("On your computer, run this and scan the code it shows:")
    Card(Modifier.fillMaxWidth()) {
        Text("aqt-health connect", Modifier.padding(16.dp), fontFamily = FontFamily.Monospace)
    }
    Connect(connecting, actions)
}

@Composable
private fun Connect(connecting: Connecting?, actions: ScreenActions) {
    val checking = connecting == Connecting.Checking
    Button(onClick = actions.scan, enabled = !checking, modifier = Modifier.fillMaxWidth().heightIn(min = 56.dp)) {
        Text(if (checking) "Connecting" else "Scan QR code")
    }
    if (checking) LinearProgressIndicator(Modifier.fillMaxWidth())
    if (connecting is Connecting.Failed) {
        Text(connecting.message, color = MaterialTheme.colorScheme.error)
        connecting.retry?.let { settings -> OutlinedButton(onClick = { actions.connect(settings) }) { Text("Try again") } }
    }
    Folded("Enter address and key instead") { ByHand(enabled = !checking, actions.connect) }
}

@Composable
private fun ByHand(enabled: Boolean, onConnect: (ServerSettings) -> Unit) {
    var url by rememberSaveable { mutableStateOf("") }
    val apiKey = rememberTextFieldState()
    OutlinedTextField(
        value = url,
        onValueChange = { url = it },
        label = { Text("Server address") },
        supportingText = { Text("HTTPS only, for example https://health.tailnet.ts.net") },
        singleLine = true,
        keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Uri),
        modifier = Modifier.fillMaxWidth(),
    )
    OutlinedSecureTextField(state = apiKey, label = { Text("Key") }, modifier = Modifier.fillMaxWidth())
    Button(
        onClick = { onConnect(ServerSettings(url.trim(), apiKey.text.toString().trim())) },
        enabled = enabled && url.isNotBlank() && apiKey.text.isNotBlank(),
    ) { Text("Connect") }
}

@Composable
private fun Status(state: ScreenState, onSync: () -> Unit) {
    val (status, report) = state.status to state.report
    val error = report?.error
    Text(
        when {
            status.running -> "Syncing"
            report == null -> "Ready to sync"
            error != null -> "The last sync failed"
            report.stopped -> "Not finished yet"
            else -> "Up to date"
        },
        style = MaterialTheme.typography.headlineMedium,
        color = if (error != null && !status.running) MaterialTheme.colorScheme.error else MaterialTheme.colorScheme.onSurface,
    )
    if (status.running) {
        val fraction = status.fraction
        if (fraction == null) {
            LinearProgressIndicator(Modifier.fillMaxWidth())
        } else {
            LinearProgressIndicator(progress = { fraction }, modifier = Modifier.fillMaxWidth())
        }
        Text(status.headline)
    } else {
        report?.let { Text(it.summary()) }
        error?.let { Text(it, Modifier.fillMaxWidth(), style = MaterialTheme.typography.bodySmall, fontFamily = FontFamily.Monospace) }
        Quiet(status.headline)
    }
    status.detail?.let { Quiet(it) }
    Button(onClick = onSync, enabled = state.access != Access.Unavailable && !status.running) { Text("Sync now") }
}

private fun SyncReport.summary(): String {
    val deleted = if (deletions > 0) ", $deletions deleted" else ""
    val left = if (skipped > 0) ", $skipped not sent" else ""
    val sent = if (uploadedRecords == 0 && deleted.isEmpty() && left.isEmpty()) "nothing new" else "$uploadedRecords records sent$deleted$left"
    return "Last sync ${finishedAt.local()}: $sent"
}

@Composable
private fun AccessCard(access: Access, actions: ScreenActions) {
    when (access) {
        Access.Complete -> Unit
        Access.Unavailable -> Text("Health Connect is not available on this phone.", color = MaterialTheme.colorScheme.error)
        is Access.Missing ->
            Section(if (access.everything) "Allow access to your health data" else "Some access is missing", highlighted = true) {
                if (access.everything) Text("The app only reads. Allow everything you want on your server, and also old data and background access.")
                if (!access.everything && access.background) Text("Without background access, the hourly sync cannot read anything.")
                if (!access.everything && access.history) Text("Without access to old data, only the last 30 days are sent.")
                Button(onClick = actions.grantAccess) { Text("Allow access") }
                TextButton(onClick = actions.openAccessSettings) {
                    Text("Open Health Connect settings", color = MaterialTheme.colorScheme.onPrimaryContainer)
                }
            }
    }
}

@Composable
private fun DataCard(types: List<TypeState>) {
    // Types that this phone has data of come first. The others would only push them off the screen.
    val (present, absent) = types.partition { it.latest != null }
    Section("On this phone") {
        present.forEachIndexed { index, state ->
            if (index > 0) HorizontalDivider()
            TypeRow(state)
        }
        if (present.isEmpty()) Text("Nothing to show yet.")
        val empty = absent.filter { it.progress != TypeProgress.NOT_ALLOWED }
        val refused = absent - empty.toSet()
        if (empty.isNotEmpty()) Quiet("No data: ${empty.joinToString { it.type.title }}")
        if (refused.isNotEmpty()) Quiet("Not allowed: ${refused.joinToString { it.type.title }}")
    }
}

@Composable
private fun TypeRow(state: TypeState) {
    Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceBetween, verticalAlignment = Alignment.CenterVertically) {
        Column {
            Text(state.type.title)
            if (state.progress != TypeProgress.SYNCED) Quiet("Not sent yet")
        }
        state.latest?.let {
            Column(Modifier.padding(start = 16.dp), horizontalAlignment = Alignment.End) {
                Text(it.value, fontWeight = FontWeight.SemiBold, textAlign = TextAlign.End)
                if (state.type != SyncedType.STEPS) Quiet(it.at.local())
            }
        }
    }
}

@Composable
private fun SkippedCard(skipped: List<String>, onClear: () -> Unit) {
    Folded("Not sent (${skipped.size})") {
        Text("The server cannot take these Health Connect records, so the sync leaves them out. Newest first.")
        Text(skipped.asReversed().joinToString("\n"), style = MaterialTheme.typography.bodySmall, fontFamily = FontFamily.Monospace)
        TextButton(onClick = onClear) { Text("Clear list") }
    }
}

@Composable
private fun ServerCard(server: String, connecting: Connecting?, actions: ScreenActions) {
    Folded("Server: $server", closeOn = connecting == Connecting.Done) {
        Text("To connect to another server or with a new key, run aqt-health connect on your computer.")
        Connect(connecting, actions)
    }
}

@Composable
private fun Quiet(text: String) =
    Text(text, style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)

@Composable
private fun Section(title: String, highlighted: Boolean = false, content: @Composable ColumnScope.() -> Unit) {
    val colors = if (highlighted) CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.primaryContainer) else CardDefaults.cardColors()
    Card(Modifier.fillMaxWidth(), colors = colors) {
        Column(Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
            Text(title, style = MaterialTheme.typography.titleMedium)
            content()
        }
    }
}

/** Content that opens with a tap on its title. */
@Composable
private fun Folded(title: String, closeOn: Boolean = false, content: @Composable ColumnScope.() -> Unit) {
    var open by rememberSaveable { mutableStateOf(false) }
    LaunchedEffect(closeOn) { if (closeOn) open = false }
    Column(Modifier.fillMaxWidth()) {
        Row(
            Modifier.fillMaxWidth().clickable(role = Role.Button, onClickLabel = if (open) "Close" else "Open") { open = !open }.heightIn(min = 48.dp),
            horizontalArrangement = Arrangement.SpaceBetween,
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text(title, Modifier.weight(1f), style = MaterialTheme.typography.titleSmall)
            Text(if (open) "−" else "+", style = MaterialTheme.typography.titleLarge)
        }
        if (open) Column(Modifier.padding(bottom = 8.dp), verticalArrangement = Arrangement.spacedBy(12.dp), content = content)
    }
}
