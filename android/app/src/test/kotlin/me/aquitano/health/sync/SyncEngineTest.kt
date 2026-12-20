package me.aquitano.health.sync

import androidx.health.connect.client.records.StepsRecord
import androidx.health.connect.client.records.WeightRecord
import androidx.health.connect.client.records.metadata.Metadata
import androidx.health.connect.client.units.Mass
import java.time.Clock
import java.time.Instant
import java.time.ZoneOffset
import kotlinx.coroutines.test.runTest
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import org.junit.Assert.assertEquals
import org.junit.Test

class SyncEngineTest {
    private val clock = Clock.fixed(Instant.parse("2026-12-20T09:00:00Z"), ZoneOffset.UTC)
    private val state = MemoryState()
    private val api = RecordingApi()

    private fun weight(id: String, packageName: String) =
        StoredRecord(
            WeightRecord(Instant.parse("2026-12-19T07:00:00Z"), ZoneOffset.UTC, Mass.kilograms(80.0), Metadata.manualEntryWithId(id)),
            packageName,
        )

    @Test
    fun `a first sync resumes from the last stored page after a failed upload`() =
        runTest {
            val store = FakeStore(pages = listOf(listOf(weight("a", "com.withings.wiscale2"), weight("b", "com.fitbit")), listOf(weight("c", "com.fitbit"))))
            api.failAfter = 2
            val progress = mutableListOf<SyncProgress>()

            val failed = SyncEngine(store, state, api, clock) { progress += it }.sync(listOf(SyncedType.WEIGHT), history = false)

            assertEquals(SyncOutcome.Failed("offline", serverUnreachable = true), failed)
            assertEquals(SyncProgress(SyncedType.WEIGHT, 1, 1, fullRead = true, uploadedRecords = 2, deletions = 0), progress.last())
            assertEquals(listOf("health-connect:com.withings.wiscale2", "health-connect:com.fitbit"), api.accounts())
            assertEquals(Cursor.Initial("token-0", pageToken = "1"), state.cursors[SyncedType.WEIGHT])

            api.failAfter = null
            val done = SyncEngine(store, state, api, clock).sync(listOf(SyncedType.WEIGHT), history = false)

            assertEquals(SyncOutcome.Done(uploadedRecords = 1, deletions = 0), done)
            assertEquals(listOf("weight:c", "weight:c:metric"), api.batches.last().recordIds())
            assertEquals(Cursor.Incremental("token-0"), state.cursors[SyncedType.WEIGHT])
        }

    @Test
    fun `no changes sends nothing and a deletion reaches every account that wrote the type`() =
        runTest {
            state.cursors[SyncedType.EXERCISE] = Cursor.Incremental("token-1")
            state.packageSets[SyncedType.EXERCISE] = setOf("com.hevy", "com.google.android.apps.fitness")
            val store = FakeStore(pages = emptyList())
            store.changes["token-1"] = RecordChanges(emptyList(), emptyList(), "token-2", hasMore = false, tokenExpired = false)
            store.changes["token-2"] = RecordChanges(emptyList(), listOf("dead-beef"), "token-3", hasMore = false, tokenExpired = false)

            SyncEngine(store, state, api, clock).sync(listOf(SyncedType.EXERCISE), history = false)
            assertEquals(0, api.batches.size)

            val done = SyncEngine(store, state, api, clock).sync(listOf(SyncedType.EXERCISE), history = false)

            assertEquals(SyncOutcome.Done(uploadedRecords = 0, deletions = 1), done)
            assertEquals(listOf("health-connect:com.hevy", "health-connect:com.google.android.apps.fitness"), api.accounts())
            assertEquals(listOf("exercise-session:deadbeef"), api.batches.first().recordIds())
            assertEquals(Cursor.Incremental("token-3"), state.cursors[SyncedType.EXERCISE])
        }

    @Test
    fun `granting history access reads everything again and still sends deletions made before it`() =
        runTest {
            state.cursors[SyncedType.STEPS] = Cursor.Incremental("token-1")
            state.packageSets[SyncedType.STEPS] = setOf("com.sec.android.app.shealth")
            val steps = StepsRecord(Instant.parse("2025-01-01T08:00:00Z"), ZoneOffset.UTC, Instant.parse("2025-01-01T09:00:00Z"), ZoneOffset.UTC, 500, Metadata.manualEntryWithId("a"))
            val store = FakeStore(pages = listOf(listOf(StoredRecord(steps, "com.fitbit"))))
            store.changes["token-1"] = RecordChanges(emptyList(), listOf("dead-beef"), "token-2", hasMore = false, tokenExpired = false)

            SyncEngine(store, state, api, clock).sync(listOf(SyncedType.STEPS), history = true)
            SyncEngine(store, state, api, clock).sync(listOf(SyncedType.STEPS), history = true)

            val deletion = listOf("steps:deadbeef", "steps:deadbeef:metric")
            assertEquals(listOf(listOf("steps:a", "steps:a:metric"), deletion, deletion), api.batches.map { it.recordIds() })
            assertEquals(listOf("health-connect:com.fitbit", "health-connect:com.sec.android.app.shealth", "health-connect:com.fitbit"), api.accounts())
            assertEquals(Cursor.Incremental("token-2", history = true), state.cursors[SyncedType.STEPS])
        }

    @Test
    fun `a type the server refuses or Health Connect cannot read does not hold back the others`() =
        runTest {
            val store = FakeStore(pages = listOf(listOf(weight("a", "com.fitbit"))), unreadable = SyncedType.HEIGHT)
            api.refuse = "weight"

            val outcome = SyncEngine(store, state, api, clock).sync(listOf(SyncedType.WEIGHT, SyncedType.HEIGHT, SyncedType.BODY_FAT), history = false)

            assertEquals(
                SyncOutcome.Failed("The server did not store weight: HTTP 400\nHTTP 400: \nAlso not synced: height"),
                outcome,
            )
            assertEquals(Cursor.Initial("token-0", pageToken = null), state.cursors[SyncedType.WEIGHT])
            assertEquals(Cursor.Initial("token-1", pageToken = null), state.cursors[SyncedType.HEIGHT])
            assertEquals(Cursor.Incremental("token-2"), state.cursors[SyncedType.BODY_FAT])
        }

    @Test
    fun `a changes page sends each deletion once and none for a record written again`() =
        runTest {
            state.cursors[SyncedType.STEPS] = Cursor.Incremental("token-1")
            state.packageSets[SyncedType.STEPS] = setOf("com.fitbit")
            val steps = StepsRecord(Instant.parse("2026-12-19T08:00:00Z"), ZoneOffset.UTC, Instant.parse("2026-12-19T09:00:00Z"), ZoneOffset.UTC, 500, Metadata.manualEntryWithId("again"))
            val store = FakeStore(pages = emptyList())
            store.changes["token-1"] = RecordChanges(listOf(StoredRecord(steps, "com.fitbit")), listOf("again", "gone", "gone"), "token-2", hasMore = false, tokenExpired = false)

            SyncEngine(store, state, api, clock).sync(listOf(SyncedType.STEPS), history = false)

            assertEquals(listOf(listOf("steps:again", "steps:again:metric"), listOf("steps:gone", "steps:gone:metric")), api.batches.map { it.recordIds() })
        }

    @Test
    fun `an expired changes token reads everything again`() =
        runTest {
            state.cursors[SyncedType.WEIGHT] = Cursor.Incremental("stale")
            val store = FakeStore(pages = listOf(listOf(weight("a", "com.fitbit"))))
            store.changes["stale"] = RecordChanges(emptyList(), emptyList(), "unused", hasMore = false, tokenExpired = true)

            val done = SyncEngine(store, state, api, clock).sync(listOf(SyncedType.WEIGHT), history = false)

            assertEquals(SyncOutcome.Done(uploadedRecords = 1, deletions = 0), done)
            assertEquals(Cursor.Incremental("token-0"), state.cursors[SyncedType.WEIGHT])
        }

    private class FakeStore(private val pages: List<List<StoredRecord>>, private val unreadable: SyncedType? = null) : HealthStore {
        val changes = mutableMapOf<String, RecordChanges>()
        private var tokens = 0

        override suspend fun changesToken(type: SyncedType) = "token-${tokens++}"

        override suspend fun changes(token: String) = changes.getValue(token)

        override suspend fun readPage(type: SyncedType, pageToken: String?): RecordPage {
            if (type == unreadable) throw IllegalArgumentException("invalid stored record")
            val index = pageToken?.toInt() ?: 0
            return RecordPage(pages.getOrElse(index) { emptyList() }, (index + 1).takeIf { it < pages.size }?.toString())
        }
    }

    private class RecordingApi : IngestionApi {
        val batches = mutableListOf<IngestionBatch>()
        var failAfter: Int? = null
        var refuse: String? = null

        override suspend fun upload(batch: IngestionBatch): UploadResult {
            if (batches.size == failAfter) return UploadResult.Unreachable("offline")
            if (batch.header.sourcePayload["dataType"]?.jsonPrimitive?.content == refuse) return UploadResult.Rejected(400, "")
            batches += batch
            return UploadResult.Stored()
        }

        fun accounts() = batches.map { it.header.providerInstanceId }
    }

    private fun IngestionBatch.recordIds() =
        records.map { Json.parseToJsonElement(it).jsonObject.getValue("providerRecordId").jsonPrimitive.content }

    private class MemoryState : SyncState {
        val cursors = mutableMapOf<SyncedType, Cursor>()
        val packageSets = mutableMapOf<SyncedType, Set<String>>()
        private var hevy: HevyWorkout? = null

        override suspend fun cursor(type: SyncedType) = cursors[type]

        override suspend fun saveCursor(type: SyncedType, cursor: Cursor?) {
            if (cursor == null) cursors.remove(type) else cursors[type] = cursor
        }

        override suspend fun packages(type: SyncedType) = packageSets[type].orEmpty()

        override suspend fun addPackages(type: SyncedType, packages: Set<String>) {
            packageSets[type] = packages(type) + packages
        }

        override suspend fun hevyWorkout() = hevy

        override suspend fun saveHevyWorkout(workout: HevyWorkout) {
            hevy = workout
        }

        override suspend fun addSkipped(descriptions: List<String>) = Unit
    }
}
