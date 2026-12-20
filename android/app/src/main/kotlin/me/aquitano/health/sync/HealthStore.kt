package me.aquitano.health.sync

import androidx.health.connect.client.HealthConnectClient
import androidx.health.connect.client.changes.DeletionChange
import androidx.health.connect.client.changes.UpsertionChange
import androidx.health.connect.client.records.Record
import androidx.health.connect.client.request.ChangesTokenRequest
import androidx.health.connect.client.request.ReadRecordsRequest
import androidx.health.connect.client.time.TimeRangeFilter
import java.time.Instant
import kotlin.time.Duration.Companion.minutes
import kotlinx.coroutines.withTimeoutOrNull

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
        answered { client.getChangesToken(ChangesTokenRequest(setOf(type.recordType))) }

    override suspend fun changes(token: String): RecordChanges {
        val response = answered { client.getChanges(token) }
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
            answered {
                client.readRecords(
                    ReadRecordsRequest(
                        recordType = type.recordType,
                        timeRangeFilter = TimeRangeFilter.after(Instant.EPOCH),
                        pageSize = PAGE_SIZE,
                        pageToken = pageToken,
                    ),
                )
            }
        return RecordPage(response.records.map { it.stored() }, response.pageToken)
    }

    private fun Record.stored() = StoredRecord(this, metadata.dataOrigin.packageName)

    // Some Android versions never answer a read that meets an invalid stored record. withTimeout would throw a
    // CancellationException, which reads as Android stopping the run.
    private suspend fun <T> answered(read: suspend () -> T): T =
        withTimeoutOrNull(READ_TIMEOUT) { read() } ?: throw IllegalStateException("Health Connect did not answer within 2 minutes")

    private companion object {
        const val PAGE_SIZE = 500
        val READ_TIMEOUT = 2.minutes
    }
}
