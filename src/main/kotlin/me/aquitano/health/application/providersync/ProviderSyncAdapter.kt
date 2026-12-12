package me.aquitano.health.application.providersync

import me.aquitano.health.domain.ConflictException
import me.aquitano.health.domain.ProviderAccountStatus
import me.aquitano.health.domain.ProviderSyncItem
import me.aquitano.health.domain.ProviderSyncRequest
import me.aquitano.health.domain.RequestValidationException
import me.aquitano.health.domain.UpstreamProviderException
import me.aquitano.health.domain.ValidationIssue
import me.aquitano.health.domain.ValidationIssueCodes
import java.time.Duration
import java.time.Instant

enum class SyncWindowing {
    UtcDays,
    ClippedUtcDays,
    FullRange,
}

/**
 * The provider-specific half of a sync. Error codes, client messages, batch ids, and the window
 * plan are derived from [providerCode] and [displayName] by the extensions below, so every
 * provider reports them in the same shape.
 */
interface ProviderDataSource {
    val providerCode: String
    val displayName: String
    val dataTypes: List<String>
    val recordEmptyDataTypes: Boolean
        get() = false

    fun windowing(dataType: String): SyncWindowing = SyncWindowing.UtcDays

    fun cacheDataType(dataType: String): String = dataType

    fun alwaysRefresh(dataType: String): Boolean = false

    fun providerErrorCode(error: Throwable): String? = null

    fun syncFailureMessage(code: String): String = "$displayName sync failed"

    fun errorAttributes(error: Throwable): Map<String, String> = emptyMap()
}

interface ProviderSyncAdapter : ProviderDataSource {
    fun grantedDataTypes(scope: String): List<String> = dataTypes

    val providerRequestInterval: Duration
        get() = Duration.ZERO
    val tokenRefreshFailureMessage: String
        get() = "$displayName OAuth token refresh failed"

    suspend fun refreshAccessToken(
        refreshToken: String,
        now: Instant,
    ): RefreshedTokenSet

    suspend fun fetch(
        accessToken: String,
        item: ProviderSyncItem,
    ): ProviderFetchedBatch

    fun isUnauthorized(error: Throwable): Boolean

    fun isInvalidRefreshToken(error: Throwable): Boolean
}

internal val ProviderSyncAdapter.tokenRefreshFailureCode: String
    get() = "${providerCode}_token_refresh_failed"

internal val ProviderDataSource.needsReauthCode: String
    get() = "${providerCode}_needs_reauth"

internal fun ProviderSyncAdapter.needsReauth(cause: Throwable? = null): ConflictException = ConflictException(needsReauthCode, "$displayName needs reconnect before syncing", cause = cause)

internal fun ProviderSyncAdapter.accountUnavailable(
    providerInstanceId: String?,
    statusHint: SyncAccount?,
): ConflictException =
    when {
        statusHint?.accountStatus == ProviderAccountStatus.NeedsReauth -> {
            needsReauth()
        }

        providerInstanceId == null -> {
            ConflictException("${providerCode}_not_connected", "$displayName is not connected")
        }

        else -> {
            ConflictException(
                "${providerCode}_account_not_found",
                "$displayName account is not connected for providerInstanceId: $providerInstanceId",
            )
        }
    }

internal fun ProviderDataSource.errorCode(error: Throwable): String =
    providerErrorCode(error)
        ?: (error as? UpstreamProviderException)?.code
        ?: "${providerCode}_sync_failed"

internal fun ProviderDataSource.validateDataTypes(request: ProviderSyncRequest) {
    val requested = request.dataTypes ?: return
    val supported = dataTypes.toSet()
    val issues =
        requested.mapIndexedNotNull { index, dataType ->
            if (dataType in supported) return@mapIndexedNotNull null
            ValidationIssue("dataTypes[$index]", ValidationIssueCodes.UnsupportedValue, "unsupported $displayName data type")
        }
    if (issues.isNotEmpty()) throw RequestValidationException(issues)
}

internal fun ProviderDataSource.plan(
    request: ProviderSyncRequest,
    granted: List<String> = dataTypes,
): List<ProviderSyncItem> {
    val requested = request.dataTypes?.takeIf { it.isNotEmpty() } ?: granted
    val missing = requested - granted.toSet()
    if (missing.isNotEmpty()) throw ConflictException(needsReauthCode, "Reconnect $displayName to grant access to ${missing.joinToString()}")
    if (requested.isEmpty()) throw ConflictException(needsReauthCode, "Reconnect $displayName to grant read access")
    val windows by lazy { dailySyncWindows(request.from, request.to) }
    return requested.distinct().flatMap { dataType ->
        val windowing = windowing(dataType)
        val ranges = if (windowing == SyncWindowing.FullRange) listOf(SyncWindow(request.from, request.to)) else windows
        ranges.map { window ->
            val from = if (windowing == SyncWindowing.ClippedUtcDays) maxOf(request.from, window.from) else window.from
            ProviderSyncItem(dataType, from, window.to, request.pageSize)
        }
    }
}
