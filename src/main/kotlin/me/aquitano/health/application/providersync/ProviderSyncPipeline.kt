package me.aquitano.health.application.providersync

import io.github.oshai.kotlinlogging.KotlinLogging
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.delay
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.put
import me.aquitano.health.domain.*
import me.aquitano.health.infrastructure.logging.*
import java.time.Clock
import java.time.Duration
import java.time.Instant
import java.time.temporal.ChronoUnit
import java.util.concurrent.CancellationException
import java.util.concurrent.ConcurrentHashMap

private val logger = KotlinLogging.logger {}

class ProviderSyncPipeline(
    private val store: ProviderSyncStore,
    private val throttleDelay: suspend (Duration) -> Unit = { delay(it.toMillis()) },
    private val clock: Clock = Clock.systemUTC(),
) {
    // Serializes the token-refresh critical section per account so a manual + scheduled + sync-job
    // run for the same account can't interleave refreshAccessToken/saveRefreshedToken and invalidate
    // each other's rotating refresh token (Google), bricking the account into needs_reauth. Only the
    // short refresh window is guarded, not the whole sync, so one run never blocks another for the
    // length of a backfill. Process-local: the pipeline is a singleton shared by all
    // providers, so this covers every in-process sync path. Multi-instance deploys still need a
    // DB-backed claim (same gap noted on ScheduledSyncRunGuard).
    private val accountTokenLocks = ConcurrentHashMap<String, Mutex>()

    private fun accountTokenLock(
        providerCode: String,
        providerInstanceId: String,
    ): Mutex = accountTokenLocks.computeIfAbsent("$providerCode:$providerInstanceId") { Mutex() }

    private class WindowLock {
        val mutex = Mutex()
        var users = 0
    }

    private val windowLocks = mutableMapOf<String, WindowLock>()

    private suspend fun withWindowLock(
        windowKey: String,
        action: suspend () -> Unit,
    ) {
        // Count waiters too, so a backfill can release old days without splitting a queue across two mutexes.
        val lock = synchronized(windowLocks) { windowLocks.getOrPut(windowKey, ::WindowLock).apply { users++ } }
        try {
            lock.mutex.withLock { action() }
        } finally {
            synchronized(windowLocks) {
                lock.users--
                if (lock.users == 0) windowLocks.remove(windowKey)
            }
        }
    }

    suspend fun sync(
        adapter: ProviderSyncAdapter,
        request: ProviderSyncRequest,
        now: Instant,
        progress: ProviderSyncProgressSink = ProviderSyncProgressSink.None,
    ): ProviderSyncSummary {
        adapter.validateDataTypes(request)
        val account =
            store.selectForSync(
                adapter.providerCode,
                request.providerInstanceId,
            ) ?: throw adapter.accountUnavailable(
                request.providerInstanceId,
                store.findAnyForStatusHint(adapter.providerCode, request.providerInstanceId),
            )

        val items = adapter.plan(request, adapter.grantedDataTypes(account.scope))
        var token = freshAccessToken(adapter, account, clock.instant())
        var lastRequestAt: Long? = null

        suspend fun fetch(item: ProviderSyncItem): ProviderFetchedBatch {
            val result = throttledFetch(adapter, lastRequestAt, token.accessToken, item)
            lastRequestAt = result.completedAtNanos
            return result.batch
        }
        return sync(adapter, request, account.providerInstanceId, items, now, progress) { item ->
            try {
                fetch(item)
            } catch (exception: Exception) {
                if (exception is CancellationException || !adapter.isUnauthorized(exception)) throw exception
                token =
                    obtainAccessToken(
                        adapter = adapter,
                        providerInstanceId = account.providerInstanceId,
                        now = clock.instant(),
                        forceRefresh = true,
                        usedRefreshToken = token.refreshToken,
                    )
                fetch(item)
            }
        }
    }

    internal suspend fun sync(
        adapter: ProviderDataSource,
        request: ProviderSyncRequest,
        providerInstanceId: String,
        items: List<ProviderSyncItem>,
        now: Instant,
        progress: ProviderSyncProgressSink,
        fetch: suspend (ProviderSyncItem) -> ProviderFetchedBatch,
    ): ProviderSyncSummary {
        val sourceInstanceId = store.sourceInstanceId(adapter.providerCode, providerInstanceId, now)
        val runId =
            store.startRun(
                providerCode = adapter.providerCode,
                providerInstanceId = providerInstanceId,
                requestedFrom = request.from,
                requestedTo = request.to,
                startedAt = now,
            )
        logger.infoWithContext(
            "provider_sync_started",
            mapOf(
                "provider" to adapter.providerCode,
                "providerInstanceId" to providerInstanceId,
                "from" to request.from,
                "to" to request.to,
                "dataTypes" to items.map { it.dataType }.distinct(),
            ),
        )
        progress.started(items.size, providerInstanceId)

        val batches = mutableListOf<ProviderSyncBatch>()
        val errors = mutableListOf<ProviderSyncError>()
        val emptyDataTypes = mutableListOf<ProviderSyncEmptyDataType>()

        suspend fun syncWindow(
            item: ProviderSyncItem,
            windowKey: String,
        ) {
            val windowBatchExternalId = "$windowKey:${item.to}"
            val refresh = request.refresh || adapter.alwaysRefresh(item.dataType)
            val existingBatch =
                if (refresh) {
                    null
                } else {
                    store.findExistingBatch(sourceInstanceId, windowBatchExternalId)
                }
            if (existingBatch?.status == BatchStatus.Processed) {
                batches += cachedBatchResponse(item.dataType, existingBatch.id)
                logger.infoWithContext(
                    "provider_sync_cache_hit",
                    mapOf(
                        "provider" to adapter.providerCode,
                        "providerInstanceId" to providerInstanceId,
                        "dataType" to item.dataType,
                        "batchId" to existingBatch.id,
                        "from" to item.from,
                    ),
                )
                progress.itemCompleted(item)
                return
            }

            try {
                val fetched = fetch(item)
                if (fetched.hasDeferredRecords) {
                    store.invalidateManualWindow(sourceInstanceId, windowKey)
                }

                if (fetched.records.isEmpty() && adapter.recordEmptyDataTypes) {
                    emptyDataTypes +=
                        ProviderSyncEmptyDataType(
                            dataType = item.dataType,
                            pagesFetched = fetched.pages.size,
                            sourceRecordsReceived = fetched.sourceRecords.size,
                            normalizedRecords = 0,
                        )
                }

                // Empty windows can be reused by manual backfills. Scheduled refreshes still fetch
                // them and compare snapshots so late provider data is discovered.
                // A window where the provider *did* return records that normalization dropped is
                // left unmarked, so a provider correction or a normalizer fix is still picked up.
                // Caching it would hide those records for good: replay rebuilds from
                // ingestion_records, and a dropped record never got one.
                if (fetched.records.isEmpty() && fetched.sourceRecords.isNotEmpty()) {
                    logger.warnWithContext(
                        "provider_source_records_all_dropped",
                        mapOf(
                            "provider" to adapter.providerCode,
                            "dataType" to item.dataType,
                            "from" to item.from,
                            "to" to item.to,
                            "sourceRecords" to fetched.sourceRecords.size,
                        ),
                    )
                    progress.itemCompleted(item)
                    return
                }

                val records = fetched.records.collapseDuplicateProviderRecordIds()
                val snapshot =
                    IngestionSnapshot(
                        windowKey,
                        fetched.copy(records = records).contentHash(),
                        fetched.groupsByRecordId,
                        fetched.changesByRecordId,
                    )
                // A manual backfill must be able to retry a window that only yielded some of its records.
                val cacheWindow = !refresh && !fetched.hasDeferredRecords
                if (!cacheWindow) {
                    store
                        .reusableBatchId(sourceInstanceId, windowKey, snapshot.contentHash)
                        ?.let { batchId ->
                            batches += cachedBatchResponse(item.dataType, batchId)
                            progress.itemCompleted(item)
                            return
                        }
                }

                // A backfill runs for minutes, so `now` (captured when the run started) would
                // stamp every batch with the start time. Each batch records when it was ingested.
                val ingestedAt = clock.instant()
                val batch =
                    store.ingest(
                        ProviderIngestionCommand(
                            providerCode = adapter.providerCode,
                            providerInstanceId = providerInstanceId,
                            batchExternalId = if (cacheWindow) windowBatchExternalId else "$windowBatchExternalId:run:$runId",
                            dataType = item.dataType,
                            ingestedAt = ingestedAt,
                            sourcePayload =
                                buildJsonObject {
                                    put("provider", adapter.providerCode)
                                    put("providerInstanceId", providerInstanceId)
                                    put("requestedFrom", item.from.toString())
                                    put("requestedTo", item.to.toString())
                                    put("dataType", item.dataType)
                                    put("pages", fetched.pages)
                                },
                            records = records,
                            snapshot = snapshot,
                        ),
                        now = ingestedAt,
                    )
                batches += batch
                logger.infoWithContext(
                    "provider_data_type_synced",
                    mapOf(
                        "provider" to adapter.providerCode,
                        "dataType" to item.dataType,
                        "pages" to fetched.pages.size,
                        "records" to records.size,
                        "duplicateRecordsCollapsed" to (fetched.records.size - records.size),
                        "batchId" to batch.batchId,
                        "duplicateBatch" to batch.duplicateBatch,
                    ),
                )
                progress.itemCompleted(item)
            } catch (exception: Exception) {
                if (exception is CancellationException) throw exception
                val code = adapter.errorCode(exception)
                // Raw exception text stays in the server log only. The client-facing message is the
                // adapter's safe default keyed off the classified `code`, so internal/upstream
                // exception detail (DB errors, provider response bodies, stack hints) never reaches
                // the browser via the sync response or the thrown UpstreamProviderException below.
                val rawMessage = exception.message?.take(500)
                val clientMessage = adapter.syncFailureMessage(code)
                val providerAttributes = adapter.errorAttributes(exception)
                logger.warnWithContext(
                    "provider_data_type_failed",
                    mapOf(
                        "provider" to adapter.providerCode,
                        "dataType" to item.dataType,
                        "from" to item.from,
                        "to" to item.to,
                        "errorCode" to code,
                        "errorMessage" to (rawMessage ?: clientMessage),
                        "exceptionClass" to (exception::class.qualifiedName ?: exception::class.simpleName),
                        "providerError" to providerAttributes,
                    ),
                    exception,
                )
                errors +=
                    ProviderSyncError(
                        dataType = item.dataType,
                        code = code,
                        message = clientMessage,
                        retryable = isRetryableSyncFailure(exception),
                    )
                progress.itemCompleted(item)
            }
        }

        items.forEach { item ->
            progress.itemStarted(item)
            val prefix = "${adapter.providerCode}:$providerInstanceId:${adapter.cacheDataType(item.dataType)}"
            val windowKey = "$prefix:${item.from}"
            // Clipped ranges can contain the same workout. Serialize the day but cache each exact range.
            val lockKey =
                if (adapter.windowing(item.dataType) == SyncWindowing.ClippedUtcDays) {
                    "$prefix:${item.from.truncatedTo(ChronoUnit.DAYS)}"
                } else {
                    windowKey
                }
            withWindowLock(lockKey) { syncWindow(item, windowKey) }
        }

        val status =
            when {
                errors.isEmpty() -> SyncStatus.Processed
                batches.isEmpty() -> SyncStatus.Failed
                else -> SyncStatus.PartialFailed
            }
        store.finishRun(
            runId = runId,
            status = status,
            finishedAt = clock.instant(),
            errorMessage =
                errors
                    .joinToString("; ") { "${it.dataType}: ${it.message}" }
                    .ifBlank { null },
        )
        val context =
            mapOf(
                "provider" to adapter.providerCode,
                "syncRunId" to runId,
                "status" to status.stored,
                "batchCount" to batches.size,
                "errorCount" to errors.size,
            )
        when (status) {
            SyncStatus.Processed -> logger.infoWithContext("provider_sync_completed", context)
            SyncStatus.PartialFailed -> logger.warnWithContext("provider_sync_completed", context)
            else -> logger.errorWithContext("provider_sync_completed", context)
        }

        if (batches.isEmpty() && errors.isNotEmpty()) {
            val first = errors.first()
            throw UpstreamProviderException(first.code, first.message, 502, retryable = first.retryable)
        }

        return ProviderSyncSummary(
            providerCode = adapter.providerCode,
            providerInstanceId = providerInstanceId,
            requestedFrom = request.from,
            requestedTo = request.to,
            status = status,
            batches = batches,
            errors = errors,
            emptyDataTypes = emptyDataTypes,
        )
    }

    private suspend fun throttledFetch(
        adapter: ProviderSyncAdapter,
        lastCompletedAtNanos: Long?,
        accessToken: String,
        item: ProviderSyncItem,
    ): ThrottledFetchResult {
        val interval = adapter.providerRequestInterval
        if (!interval.isZero && !interval.isNegative && lastCompletedAtNanos != null) {
            val elapsedNanos = System.nanoTime() - lastCompletedAtNanos
            val remainingNanos = interval.toNanos() - elapsedNanos
            if (remainingNanos > 0) {
                throttleDelay(Duration.ofNanos(remainingNanos))
            }
        }
        val batch = adapter.fetch(accessToken, item)
        return ThrottledFetchResult(batch, System.nanoTime())
    }

    private suspend fun freshAccessToken(
        adapter: ProviderSyncAdapter,
        account: SyncAccount,
        now: Instant,
    ): ProviderAccessToken {
        if (account.expiresAt.isAfter(now.plusSeconds(60))) {
            return ProviderAccessToken(
                store.decryptAccessToken(account),
                store.decryptRefreshToken(account),
            )
        }
        return obtainAccessToken(
            adapter = adapter,
            providerInstanceId = account.providerInstanceId,
            now = now,
            forceRefresh = false,
            usedRefreshToken = null,
        )
    }

    /**
     * Under the per-account lock, re-reads the account and refreshes only if still needed, so two
     * concurrent runs don't both refresh: the second observes the token the first already rotated
     * and reuses it. [forceRefresh] handles a mid-sync 401 — refresh unless another run already
     * rotated the refresh token we just failed with (then its newer token is returned instead).
     */
    private suspend fun obtainAccessToken(
        adapter: ProviderSyncAdapter,
        providerInstanceId: String,
        now: Instant,
        forceRefresh: Boolean,
        usedRefreshToken: String?,
    ): ProviderAccessToken =
        accountTokenLock(adapter.providerCode, providerInstanceId).withLock {
            val current =
                store.selectForSync(adapter.providerCode, providerInstanceId)
                    ?: throw adapter.accountUnavailable(
                        providerInstanceId,
                        store.findAnyForStatusHint(adapter.providerCode, providerInstanceId),
                    )
            val currentRefreshToken = store.decryptRefreshToken(current)
            val refreshNeeded =
                if (forceRefresh) {
                    currentRefreshToken == usedRefreshToken
                } else {
                    !current.expiresAt.isAfter(now.plusSeconds(60))
                }
            if (refreshNeeded) {
                refreshAccessToken(adapter, current, currentRefreshToken, now)
            } else {
                ProviderAccessToken(store.decryptAccessToken(current), currentRefreshToken)
            }
        }

    private suspend fun refreshAccessToken(
        adapter: ProviderSyncAdapter,
        account: SyncAccount,
        refreshToken: String,
        now: Instant,
    ): ProviderAccessToken {
        val refreshed =
            try {
                adapter.refreshAccessToken(refreshToken, now)
            } catch (exception: Exception) {
                if (exception is CancellationException) throw exception
                logger.warnWithContext(
                    "provider_token_refresh_failed",
                    mapOf(
                        "provider" to adapter.providerCode,
                        "providerInstanceId" to account.providerInstanceId,
                        "errorCode" to adapter.errorCode(exception),
                        "providerError" to adapter.errorAttributes(exception),
                    ),
                    exception,
                )
                val message = adapter.tokenRefreshFailureMessage
                if (adapter.isInvalidRefreshToken(exception)) {
                    val updated =
                        store.markNeedsReauth(
                            account = account,
                            code = adapter.needsReauthCode,
                            message = message,
                            now = now,
                        )
                    requireRefreshWrite(updated)
                    throw adapter.needsReauth(cause = exception)
                }
                val updated =
                    store.markTokenRefreshFailed(
                        account = account,
                        code = adapter.errorCode(exception),
                        message = message,
                        now = now,
                    )
                requireRefreshWrite(updated)
                throw UpstreamProviderException(
                    code = adapter.tokenRefreshFailureCode,
                    message = message,
                    statusCode = 502,
                    cause = exception,
                )
            }

        requireRefreshWrite(withContext(NonCancellable) { saveRefreshedToken(adapter, account, refreshed, now) })
        return ProviderAccessToken(
            accessToken = refreshed.accessToken,
            refreshToken = refreshed.refreshToken ?: refreshToken,
        )
    }

    // The provider has already rotated the refresh token, so a failed write here would leave the
    // account with a revoked token. A compare-and-swap rejection (false) is final; errors are retried.
    // Callers run it non-cancellable so cancellation can't abandon the rotated token mid-save.
    private suspend fun saveRefreshedToken(
        adapter: ProviderSyncAdapter,
        account: SyncAccount,
        tokens: RefreshedTokenSet,
        now: Instant,
    ): Boolean {
        var attempt = 1
        while (true) {
            try {
                return store.saveRefreshedToken(account, tokens, now)
            } catch (exception: Exception) {
                if (exception is CancellationException || attempt == TOKEN_SAVE_ATTEMPTS) throw exception
                logger.warnWithContext(
                    "provider_token_save_retry",
                    mapOf(
                        "provider" to adapter.providerCode,
                        "providerInstanceId" to account.providerInstanceId,
                        "attempt" to attempt,
                    ),
                    exception,
                )
                delay(TOKEN_SAVE_BACKOFF.multipliedBy(attempt.toLong()).toMillis())
                attempt += 1
            }
        }
    }

    private fun requireRefreshWrite(updated: Boolean) {
        if (!updated) {
            throw UpstreamProviderException(
                "provider_account_changed",
                "Provider account changed during token refresh; retry the sync",
            )
        }
    }

    private fun cachedBatchResponse(
        dataType: String,
        batchId: Int,
    ): ProviderSyncBatch =
        ProviderSyncBatch(
            dataType = dataType,
            batchId = batchId,
            duplicateBatch = true,
            recordsReceived = 0,
            ingestionRecordsStored = 0,
            metricsCreated = MetricCreatedCounts(),
            duplicateMetricsSkipped = 0,
            affectedStepSummaryDates = emptyList(),
        )
}

private const val TOKEN_SAVE_ATTEMPTS = 3
private val TOKEN_SAVE_BACKOFF: Duration = Duration.ofMillis(100)

private data class ThrottledFetchResult(
    val batch: ProviderFetchedBatch,
    val completedAtNanos: Long,
)
