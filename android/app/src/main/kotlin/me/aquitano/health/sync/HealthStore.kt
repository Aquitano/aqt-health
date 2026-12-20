package me.aquitano.health.sync

import androidx.health.connect.client.HealthConnectClient
import androidx.health.connect.client.changes.DeletionChange
import androidx.health.connect.client.changes.UpsertionChange
import androidx.health.connect.client.records.Record
import androidx.health.connect.client.request.ChangesTokenRequest
import androidx.health.connect.client.request.ReadRecordsRequest
import androidx.health.connect.client.time.TimeRangeFilter
import java.time.Instant

/** A record and the package of the app that wrote it. */
data class StoredRecord(val record: Record, val packageName: String)

data class RecordPage(val records: List<StoredRecord>, val nextPageToken: String?)

data class RecordChanges(
    val upserted: List<StoredRecord>,
    val deletedIds: List<String>,
    val nextToken: String,
    val hasMore: Boolean,
    val tokenExpired: Boolean,
)

/** The Health Connect reads the sync needs, so the sync logic can be tested without a phone. */
interface HealthStore {
    suspend fun changesToken(type: SyncedType): String

    suspend fun changes(token: String): RecordChanges

    suspend fun readPage(type: SyncedType, pageToken: String?): RecordPage
}

class HealthConnectStore(private val client: HealthConnectClient) : HealthStore {
    override suspend fun changesToken(type: SyncedType) =
        client.getChangesToken(ChangesTokenRequest(setOf(type.recordType)))

    override suspend fun changes(token: String): RecordChanges {
        val response = client.getChanges(token)
        return RecordChanges(
            upserted = response.changes.filterIsInstance<UpsertionChange>().map { it.record.stored() },
            deletedIds = response.changes.filterIsInstance<DeletionChange>().map { it.recordId },
            nextToken = response.nextChangesToken,
            hasMore = response.hasMore,
            tokenExpired = response.changesTokenExpired,
        )
    }

    override suspend fun readPage(type: SyncedType, pageToken: String?): RecordPage {
        val response =
            client.readRecords(
                ReadRecordsRequest(
                    recordType = type.recordType,
                    timeRangeFilter = TimeRangeFilter.after(Instant.EPOCH),
                    pageSize = PAGE_SIZE,
                    pageToken = pageToken,
                ),
            )
        return RecordPage(response.records.map { it.stored() }, response.pageToken)
    }

    private fun Record.stored() = StoredRecord(this, metadata.dataOrigin.packageName)

    private companion object {
        const val PAGE_SIZE = 500
    }
}
