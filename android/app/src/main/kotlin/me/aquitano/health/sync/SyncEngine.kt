package me.aquitano.health.sync

import android.util.Log
import kotlin.coroutines.cancellation.CancellationException
import androidx.health.connect.client.records.ExerciseSessionRecord
import java.security.MessageDigest
import java.time.Clock
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.put

sealed interface SyncOutcome {
    data class Done(val uploadedRecords: Int, val deletions: Int) : SyncOutcome

    /** [serverUnreachable] ends the run, since the remaining types could not be sent either. */
    data class Failed(val reason: String, val serverUnreachable: Boolean = false) : SyncOutcome
}

/** Where a running sync stands. Health Connect has no record counts, so there is no total. */
data class SyncProgress(
    val type: SyncedType,
    val typeNumber: Int,
    val typeCount: Int,
    val fullRead: Boolean,
    val uploadedRecords: Int,
    val deletions: Int,
    /** Records left out because the server cannot take them. [SyncState.addSkipped] keeps them. */
    val skipped: Int = 0,
)

private const val HEVY_PACKAGE = "com.hevy"
private const val LOG_TAG = "AqtHealthSync"

/**
 * Sends Health Connect records to the server. Each type first reads everything stored, then follows
 * the changes API. A cursor only moves after the server has stored the records it covers, so an
 * interrupted run repeats work instead of losing it, and the server skips what it already has.
 */
class SyncEngine(
    private val store: HealthStore,
    private val state: SyncState,
    private val api: IngestionApi,
    private val clock: Clock = Clock.systemUTC(),
    private val onProgress: suspend (SyncProgress) -> Unit = {},
) {
    private var uploaded = 0
    private var deletions = 0
    private var history = false
    private var typeNumber = 0
    private var typeCount = 0
    private var fullRead = false
    private var skipped = 0

    /** [history] says whether Health Connect lets this app read records older than 30 days. */
    suspend fun sync(types: Collection<SyncedType>, history: Boolean): SyncOutcome {
        uploaded = 0
        deletions = 0
        skipped = 0
        this.history = history
        typeCount = types.size
        val failed = mutableListOf<Pair<SyncedType, SyncOutcome.Failed>>()
        types.forEachIndexed { index, type ->
            typeNumber = index + 1
            val failure = syncTypeOrFail(type) ?: return@forEachIndexed
            if (failure.serverUnreachable) return failure
            // A failed type keeps its cursor and is tried again next run, but must not hold back the others.
            failed += type to failure
        }
        val (_, first) = failed.firstOrNull() ?: return SyncOutcome.Done(uploaded, deletions)
        val others = failed.drop(1).joinToString { it.first.label }
        return if (others.isEmpty()) first else first.copy(reason = "${first.reason}\nAlso not synced: $others")
    }

    // A record Health Connect cannot convert makes every read of its page throw, so the type stops there.
    // A missing permission applies to every type and keeps the worker's own message.
    private suspend fun syncTypeOrFail(type: SyncedType): SyncOutcome.Failed? =
        try {
            syncType(type)
        } catch (error: Exception) {
            if (error is CancellationException || error is SecurityException) throw error
            Log.w(LOG_TAG, "Reading ${type.label} failed", error)
            SyncOutcome.Failed("Reading ${type.label} from Health Connect failed: ${error::class.simpleName}: ${error.message}")
        }

    private suspend fun syncType(type: SyncedType): SyncOutcome.Failed? {
        val cursor = state.cursor(type)
        if (cursor != null && history && !cursor.history) {
            // Keeping the old changes token means deletions made before the grant still reach the server.
            return readAll(type, Cursor.Initial(cursor.changesToken, pageToken = null, history = true))
        }
        return when (cursor) {
            null -> readAll(type, Cursor.Initial(store.changesToken(type), pageToken = null, history))
            is Cursor.Initial -> readAll(type, cursor)
            is Cursor.Incremental -> followChanges(type, cursor)
        }
    }

    private suspend fun readAll(type: SyncedType, start: Cursor.Initial): SyncOutcome.Failed? {
        // Without history access a read can miss older records, so the cursor stops claiming it saw them.
        var cursor = start.copy(history = start.history && history)
        state.saveCursor(type, cursor)
        fullRead = true
        report(type)
        while (true) {
            val page = store.readPage(type, cursor.pageToken)
            send(type, page.records, deletedIds = emptyList())?.let { return it }
            val next = page.nextPageToken
            if (next == null) {
                state.saveCursor(type, Cursor.Incremental(cursor.changesToken, cursor.history))
                return null
            }
            cursor = cursor.copy(pageToken = next)
            state.saveCursor(type, cursor)
        }
    }

    private suspend fun followChanges(type: SyncedType, start: Cursor.Incremental): SyncOutcome.Failed? {
        var token = start.changesToken
        fullRead = false
        report(type)
        while (true) {
            val changes = store.changes(token)
            if (changes.tokenExpired) {
                state.saveCursor(type, null)
                return syncType(type)
            }
            // A record deleted and written again under the same ID within one page is listed as both, and exists now.
            val upserted = changes.upserted.mapTo(hashSetOf()) { it.record.metadata.id }
            send(type, changes.upserted, changes.deletedIds.distinct().filterNot { it in upserted })?.let { return it }
            token = changes.nextToken
            state.saveCursor(type, Cursor.Incremental(token, start.history && history))
            if (!changes.hasMore) return null
        }
    }

    private suspend fun report(type: SyncedType) =
        onProgress(SyncProgress(type, typeNumber, typeCount, fullRead, uploaded, deletions, skipped))

    private suspend fun send(type: SyncedType, stored: List<StoredRecord>, deletedIds: List<String>): SyncOutcome.Failed? {
        val (records, unusable) = stored.partition { it.record.rangeAccepted() }
        if (unusable.isNotEmpty()) {
            val described = unusable.map { "${type.label} from ${it.packageName}: ${it.record.rangeText()}, id ${it.record.metadata.id}" }
            described.forEach { Log.w(LOG_TAG, "Skipped, the server cannot take its time range: $it") }
            state.addSkipped(described)
            skipped += unusable.size
            report(type)
        }
        val byPackage = records.groupBy { it.packageName }
        // Recorded before the upload, so a deletion after an interrupted run still reaches this package's account.
        state.addPackages(type, byPackage.keys)
        for ((packageName, group) in byPackage) {
            val encoded = group.flatMap { it.record.toIngestion(type, packageName) }.map { it.encode() }
            post(type, packageName, encoded)?.let { return it }
            uploaded += group.size
            report(type)
        }
        if (type == SyncedType.EXERCISE) rememberLatestHevyWorkout(byPackage[HEVY_PACKAGE].orEmpty())
        val now = clock.instant()
        val tombstones = deletedIds.flatMap { type.deletions(it, now) }.map { it.encode() }
        if (tombstones.isEmpty()) return null
        // Health Connect reports only the ID of a deleted record, so tell every app's account that wrote this type.
        // The server ignores a deletion for a record it does not have.
        for (packageName in state.packages(type)) {
            post(type, packageName, tombstones)?.let { return it }
        }
        deletions += deletedIds.size
        report(type)
        return null
    }

    private suspend fun post(type: SyncedType, packageName: String, encoded: List<String>): SyncOutcome.Failed? {
        for (records in encoded.chunkedBySize()) {
            val header =
                BatchHeader(
                    providerInstanceId = providerInstanceId(packageName),
                    batchExternalId = "health-connect-android:${type.dataType}:${digest(records)}",
                    ingestedAt = clock.instant().iso(),
                    sourcePayload =
                        buildJsonObject {
                            put("format", "health_connect_api")
                            put("dataType", type.dataType)
                        },
                )
            when (val result = api.upload(IngestionBatch(header, records))) {
                is UploadResult.Stored -> {
                    val described = result.rejected.map { "${type.label} from $packageName, refused by the server: $it" }
                    described.forEach { Log.w(LOG_TAG, "Skipped: $it") }
                    state.addSkipped(described)
                    skipped += described.size
                }
                is UploadResult.Rejected -> {
                    val summary = result.summary ?: "HTTP ${result.status}"
                    return SyncOutcome.Failed("The server did not store ${type.label}: $summary\nHTTP ${result.status}: ${result.body}")
                }
                is UploadResult.Unreachable -> return SyncOutcome.Failed(result.reason, serverUnreachable = true)
            }
        }
        return null
    }

    private suspend fun rememberLatestHevyWorkout(records: List<StoredRecord>) {
        val latest = records.map { it.record as ExerciseSessionRecord }.maxByOrNull { it.startTime } ?: return
        val known = state.hevyWorkout()
        if (known != null && known.startAt >= latest.startTime.iso()) return
        state.saveHevyWorkout(
            HevyWorkout(
                startAt = latest.startTime.iso(),
                title = latest.title.orEmpty(),
                segments = latest.segments.size,
                withReps = latest.segments.count { it.repetitions > 0 },
                withWeight = latest.segments.count { (it.weight?.inGrams ?: 0.0) > 0 },
            ),
        )
    }

    private companion object {
        const val MAX_RECORDS = 500
        const val MAX_BYTES = 4_000_000

        /** Same limits as the CLI's backup import, well under the server's default 32 MiB request limit. */
        fun List<String>.chunkedBySize(): List<List<String>> {
            val chunks = mutableListOf<MutableList<String>>()
            var bytes = 0
            for (record in this) {
                val size = record.length
                val current = chunks.lastOrNull()
                if (current == null || current.size >= MAX_RECORDS || bytes + size > MAX_BYTES) {
                    chunks += mutableListOf(record)
                    bytes = size
                } else {
                    current += record
                    bytes += size
                }
            }
            return chunks
        }

        fun digest(records: List<String>): String {
            val sha = MessageDigest.getInstance("SHA-256")
            records.forEach { sha.update(it.toByteArray()) }
            return sha.digest().take(16).joinToString("") { "%02x".format(it) }
        }
    }
}
