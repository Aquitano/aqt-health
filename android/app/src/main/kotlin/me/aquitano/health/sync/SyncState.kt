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
}

private val Context.store: DataStore<Preferences> by preferencesDataStore("sync")

/** Settings, reports and sync progress in the app's private DataStore. Backups are off, so the API key stays on the phone. */
class AppState(context: Context) {
    private val store = context.applicationContext.store

    val settings: Flow<ServerSettings?> = store.data.map { it.decode(SETTINGS, ServerSettings.serializer()) }
    val report: Flow<SyncReport?> = store.data.map { it.decode(REPORT, SyncReport.serializer()) }
    val hevy: Flow<HevyWorkout?> = store.data.map { it.decode(HEVY, HevyWorkout.serializer()) }

    suspend fun saveSettings(settings: ServerSettings) = put(SETTINGS, ServerSettings.serializer(), settings)

    suspend fun saveReport(report: SyncReport) = put(REPORT, SyncReport.serializer(), report)

    /** Progress records what [server] has stored, so another URL starts over. */
    fun progress(server: HttpUrl): SyncState = ServerProgress("$server")

    private inner class ServerProgress(private val server: String) : SyncState {
        override suspend fun cursor(type: SyncedType) = store.data.first().decode(cursorKey(type), Cursor.serializer())

        override suspend fun saveCursor(type: SyncedType, cursor: Cursor?) {
            if (cursor == null) store.edit { it.remove(cursorKey(type)) } else put(cursorKey(type), Cursor.serializer(), cursor)
        }

        override suspend fun packages(type: SyncedType) = store.data.first()[packagesKey(type)].orEmpty()

        override suspend fun addPackages(type: SyncedType, packages: Set<String>) {
            if (packages.isEmpty()) return
            store.edit { it[packagesKey(type)] = it[packagesKey(type)].orEmpty() + packages }
        }

        override suspend fun hevyWorkout() = hevy.first()

        override suspend fun saveHevyWorkout(workout: HevyWorkout) = put(HEVY, HevyWorkout.serializer(), workout)

        private fun cursorKey(type: SyncedType) = stringPreferencesKey("cursor.${type.dataType}.$server")

        private fun packagesKey(type: SyncedType) = stringSetPreferencesKey("packages.${type.dataType}.$server")
    }

    private fun <T> Preferences.decode(key: Preferences.Key<String>, serializer: KSerializer<T>): T? =
        this[key]?.let { ingestionJson.decodeFromString(serializer, it) }

    private suspend fun <T> put(key: Preferences.Key<String>, serializer: KSerializer<T>, value: T) {
        store.edit { it[key] = ingestionJson.encodeToString(serializer, value) }
    }

    private companion object {
        val SETTINGS = stringPreferencesKey("settings")
        val REPORT = stringPreferencesKey("report")
        val HEVY = stringPreferencesKey("hevy")
    }
}
