package me.aquitano.health.sync

import android.content.Context
import androidx.datastore.core.DataStore
import androidx.datastore.preferences.core.Preferences
import androidx.datastore.preferences.core.edit
import androidx.datastore.preferences.core.stringPreferencesKey
import androidx.datastore.preferences.core.stringSetPreferencesKey
import androidx.datastore.preferences.preferencesDataStore
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.map
import kotlinx.serialization.KSerializer
import kotlinx.serialization.SerialName
import kotlinx.serialization.Serializable
import kotlinx.serialization.json.Json
import kotlinx.serialization.builtins.ListSerializer
import kotlinx.serialization.builtins.serializer
import okhttp3.HttpUrl

/** Where the sync of one record type stands. */
@Serializable
sealed interface Cursor {
    val changesToken: String

    /** Whether the full read could see records older than 30 days. */
    val history: Boolean

    /** Reading all stored records page by page. [changesToken] was taken before the first page. */
    @Serializable
    @SerialName("initial")
    data class Initial(override val changesToken: String, val pageToken: String?, override val history: Boolean = false) : Cursor

    /** Following changes since [changesToken]. */
    @Serializable
    @SerialName("incremental")
    data class Incremental(override val changesToken: String, override val history: Boolean = false) : Cursor
}

/** The most recent Hevy workout the app has seen, to show whether Hevy writes sets to Health Connect. */
@Serializable
data class HevyWorkout(
    val startAt: String,
    val title: String,
    val segments: Int,
    val withReps: Int,
    val withWeight: Int,
)

@Serializable
data class SyncReport(
    val finishedAt: String,
    val uploadedRecords: Int,
    val deletions: Int,
    val error: String? = null,
    /** Android stopped the run before it finished. The next run continues from the saved position. */
    val stopped: Boolean = false,
    /** Records this run left out because the server cannot take them. */
    val skipped: Int = 0,
)

@Serializable
data class ServerSettings(val url: String, val apiKey: String)

/** Sync progress that must survive restarts. */
interface SyncState {
    suspend fun cursor(type: SyncedType): Cursor?

    suspend fun saveCursor(type: SyncedType, cursor: Cursor?)

    /** Packages that wrote records of [type], since a deletion names only the record ID. */
    suspend fun packages(type: SyncedType): Set<String>

    suspend fun addPackages(type: SyncedType, packages: Set<String>)

    suspend fun hevyWorkout(): HevyWorkout?

    suspend fun saveHevyWorkout(workout: HevyWorkout)

    /** Describes records left out of the sync, kept until the user clears them. */
    suspend fun addSkipped(descriptions: List<String>)
}

private val Context.store: DataStore<Preferences> by preferencesDataStore("sync")

/** Settings, reports and sync progress in the app's private DataStore. Backups are off, so the API key stays on the phone. */
class AppState(context: Context) {
    private val store = context.applicationContext.store

    val settings: Flow<ServerSettings?> = store.data.map { it.decode(SETTINGS, ServerSettings.serializer()) }
    val report: Flow<SyncReport?> = store.data.map { it.decode(REPORT, SyncReport.serializer()) }
    val hevy: Flow<HevyWorkout?> = store.data.map { it.decode(HEVY, HevyWorkout.serializer()) }
    val skipped: Flow<List<String>> = store.data.map { it.decode(SKIPPED, skippedSerializer).orEmpty() }

    suspend fun saveSettings(settings: ServerSettings) = put(SETTINGS, ServerSettings.serializer(), settings)

    suspend fun saveReport(report: SyncReport) = put(REPORT, SyncReport.serializer(), report)

    suspend fun clearSkipped() {
        store.edit { it.remove(SKIPPED) }
    }

    /** Progress records what [server] has stored, so another URL starts over. */
    fun progress(server: HttpUrl): SyncState = ServerProgress("$server")

    /** Where each record type stands with [server], the URL as saved in the settings. */
    fun cursors(server: String): Flow<Map<SyncedType, Cursor>> =
        store.data.map { prefs ->
            SyncedType.entries.mapNotNull { type -> prefs.decode(cursorKey(type, server), Cursor.serializer())?.let { type to it } }.toMap()
        }

    private inner class ServerProgress(private val server: String) : SyncState {
        override suspend fun cursor(type: SyncedType) = store.data.first().decode(cursorKey(type, server), Cursor.serializer())

        override suspend fun saveCursor(type: SyncedType, cursor: Cursor?) {
            val key = cursorKey(type, server)
            if (cursor == null) store.edit { it.remove(key) } else put(key, Cursor.serializer(), cursor)
        }

        override suspend fun packages(type: SyncedType) = store.data.first()[packagesKey(type, server)].orEmpty()

        override suspend fun addPackages(type: SyncedType, packages: Set<String>) {
            if (packages.isEmpty()) return
            val key = packagesKey(type, server)
            store.edit { it[key] = it[key].orEmpty() + packages }
        }

        override suspend fun hevyWorkout() = hevy.first()

        override suspend fun saveHevyWorkout(workout: HevyWorkout) = put(HEVY, HevyWorkout.serializer(), workout)

        // A full read that starts over meets the same records again, so the list only keeps the newest of each.
        override suspend fun addSkipped(descriptions: List<String>) {
            store.edit { prefs ->
                val kept = prefs.decode(SKIPPED, skippedSerializer).orEmpty()
                val all = (kept - descriptions.toSet() + descriptions).takeLast(MAX_SKIPPED)
                prefs[SKIPPED] = pushJson.encodeToString(skippedSerializer, all)
            }
        }
    }

    // Up to 0.2.3 these were "cursor" and "packages". The names changed with the API, so that a server which took
    // over the URL of an older one gets everything again.
    private fun cursorKey(type: SyncedType, server: String) = stringPreferencesKey("position.${type.code}.$server")

    private fun packagesKey(type: SyncedType, server: String) = stringSetPreferencesKey("apps.${type.code}.$server")

    private fun <T> Preferences.decode(key: Preferences.Key<String>, serializer: KSerializer<T>): T? =
        this[key]?.let { storedJson.decodeFromString(serializer, it) }

    private suspend fun <T> put(key: Preferences.Key<String>, serializer: KSerializer<T>, value: T) {
        store.edit { it[key] = pushJson.encodeToString(serializer, value) }
    }

    private companion object {
        val SETTINGS = stringPreferencesKey("settings")
        val REPORT = stringPreferencesKey("report")
        val HEVY = stringPreferencesKey("hevy")
        val SKIPPED = stringPreferencesKey("skipped")

        // State written by an older version can hold fields this one no longer has.
        val storedJson = Json(pushJson) { ignoreUnknownKeys = true }
        val skippedSerializer = ListSerializer(String.serializer())
        const val MAX_SKIPPED = 50
    }
}
