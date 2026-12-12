package me.aquitano.external.hevy

import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import me.aquitano.health.application.providersync.ProviderDataSource
import me.aquitano.health.application.providersync.ProviderSyncPipeline
import me.aquitano.health.application.providersync.SyncWindowing
import me.aquitano.health.application.providersync.plan
import me.aquitano.health.application.providersync.validateDataTypes
import me.aquitano.health.domain.*
import java.time.Duration
import java.time.Instant

const val HEVY_PROVIDER_CODE = "hevy"

class HevyProvider(
    private val client: HevyClient,
    private val pipeline: ProviderSyncPipeline,
) : HealthProvider,
    ProviderDataSource {
    private val syncLock = Mutex()
    override val providerCode = HEVY_PROVIDER_CODE
    override val defaultProviderInstanceId = "hevy-me"
    override val displayName = "Hevy"
    override val dataTypes = listOf("workouts")
    override val descriptor =
        HealthProviderDescriptor(
            providerCode = providerCode,
            displayName = displayName,
            supportedDataTypes = dataTypes,
            defaultDataTypes = dataTypes,
            maxSyncRangeDays = 31,
            supportsPageSize = true,
        )

    override fun isConfigured(): Boolean = client.isConfigured()

    override fun initialSyncFrom(
        now: Instant,
        lookback: Duration,
    ): Instant = Instant.EPOCH

    override fun windowing(dataType: String): SyncWindowing = SyncWindowing.FullRange

    override fun alwaysRefresh(dataType: String): Boolean = true

    override fun syncFailureMessage(code: String): String =
        when (code) {
            "hevy_key_rejected" -> "Hevy rejected the API key. Check AQT_HEALTH_HEVY_API_KEY on the server and the account's Pro access."
            "hevy_rate_limited" -> "Hevy rate limited the sync. Retry later."
            "hevy_invalid_response" -> "Hevy returned an invalid workout page. The sync did not advance."
            else -> "Hevy sync failed"
        }

    override suspend fun sync(
        request: ProviderSyncRequest,
        now: Instant,
        progress: ProviderSyncProgressSink,
    ): ProviderSyncSummary {
        validateDataTypes(request)
        if (!isConfigured()) {
            throw ServerConfigurationException("hevy_not_configured", "Set AQT_HEALTH_HEVY_API_KEY on the server")
        }
        if (request.providerInstanceId != null && request.providerInstanceId != defaultProviderInstanceId) {
            throw ConflictException("hevy_account_not_found", "Hevy uses the server account $defaultProviderInstanceId")
        }
        val items = plan(request)
        // The feed can change while a job is paging. Serialize manual and scheduled reads
        // so an older version cannot commit after a newer one.
        return syncLock.withLock {
            pipeline.sync(this, request, defaultProviderInstanceId, items, now, progress, client::fetch)
        }
    }
}
