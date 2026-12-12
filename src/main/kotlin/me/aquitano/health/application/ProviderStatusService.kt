package me.aquitano.health.application

import me.aquitano.health.api.dto.ProviderAccountLifecycleStatus
import me.aquitano.health.api.dto.ProviderAccountListResponse
import me.aquitano.health.api.dto.ProviderAccountStatusResponse
import me.aquitano.health.api.dto.ProviderNextAction
import me.aquitano.health.api.dto.ProviderStatusCatalogResponse
import me.aquitano.health.api.dto.ProviderStatusResponse
import me.aquitano.health.api.dto.ProviderTokenStatus
import me.aquitano.health.domain.HealthProvider
import me.aquitano.health.domain.NotFoundException
import me.aquitano.health.domain.OAuthHealthProvider
import me.aquitano.health.domain.ProviderAccountStatus
import me.aquitano.health.infrastructure.repositories.ProviderOAuthAccount
import me.aquitano.health.infrastructure.repositories.ProviderOAuthRepository
import java.time.Instant

class ProviderStatusService(
    private val providerRegistry: HealthProviderRegistry,
    private val providerOAuthRepository: ProviderOAuthRepository,
) {
    suspend fun listProviderStatuses(now: Instant): ProviderStatusCatalogResponse =
        ProviderStatusCatalogResponse(
            items =
                providerRegistry
                    .listProviders()
                    .map { it.toStatusDto(now) },
        )

    suspend fun getProviderStatus(
        providerCode: String,
        now: Instant,
    ): ProviderStatusResponse =
        providerRegistry
            .getProvider(providerCode)
            ?.toStatusDto(now)
            ?: throw NotFoundException("Provider '$providerCode' not found")

    suspend fun listAccounts(
        providerCode: String,
        now: Instant,
    ): ProviderAccountListResponse {
        val provider =
            providerRegistry.getProvider(providerCode)
                ?: throw NotFoundException("Provider '$providerCode' not found")
        return ProviderAccountListResponse(
            provider = provider.descriptor.providerCode,
            accounts = provider.accountStatuses(now),
        )
    }

    suspend fun getAccountStatus(
        providerCode: String,
        providerInstanceId: String,
        now: Instant,
    ): ProviderAccountStatusResponse {
        val provider =
            providerRegistry.getProvider(providerCode)
                ?: throw NotFoundException("Provider '$providerCode' not found")
        if (provider is OAuthHealthProvider) {
            return providerOAuthRepository
                .accountByProviderInstanceForStatus(provider.providerCode, providerInstanceId)
                ?.toStatusDto(now, provider)
                ?: throw NotFoundException("Provider account '$providerInstanceId' not found")
        }
        return provider.accountStatuses(now).singleOrNull { it.providerInstanceId == providerInstanceId }
            ?: throw NotFoundException("Provider account '$providerInstanceId' not found")
    }

    private suspend fun HealthProvider.accountStatuses(now: Instant): List<ProviderAccountStatusResponse> {
        if (this is OAuthHealthProvider) {
            return providerOAuthRepository.accountsByProvider(providerCode).map { it.toStatusDto(now, this) }
        }
        if (!isConfigured()) return emptyList()
        return listOf(
            ProviderAccountStatusResponse(
                providerInstanceId = defaultProviderInstanceId,
                status = ProviderAccountLifecycleStatus.Connected,
                tokenStatus = ProviderTokenStatus.Unknown,
                lastSyncAt = providerOAuthRepository.latestFinishedSyncAt(providerCode, defaultProviderInstanceId)?.toString(),
                availableDataTypes = descriptor.supportedDataTypes,
            ),
        )
    }

    private suspend fun HealthProvider.toStatusDto(now: Instant): ProviderStatusResponse {
        val configured = isConfigured()
        val accountStatuses = accountStatuses(now)
        val connected =
            configured &&
                accountStatuses.any {
                    it.status == ProviderAccountLifecycleStatus.Connected
                }
        val canSync = connected && accountStatuses.any { it.availableDataTypes.isNotEmpty() }
        val needsReauth =
            accountStatuses.any {
                it.status == ProviderAccountLifecycleStatus.NeedsReauth
            }
        val needsAuthentication = configured && !canSync
        val nextAction =
            when {
                !configured -> ProviderNextAction.Configure
                !canSync && (needsReauth || connected) -> ProviderNextAction.Reconnect
                !connected -> ProviderNextAction.Connect
                else -> ProviderNextAction.Sync
            }

        return ProviderStatusResponse(
            providerCode = descriptor.providerCode,
            displayName = descriptor.displayName,
            configured = configured,
            connected = connected,
            needsAuthentication = needsAuthentication,
            canSync = canSync,
            nextAction = nextAction,
            accounts = accountStatuses,
        )
    }

    private suspend fun ProviderOAuthAccount.toStatusDto(
        now: Instant,
        provider: OAuthHealthProvider,
    ): ProviderAccountStatusResponse =
        ProviderAccountStatusResponse(
            providerInstanceId = providerInstanceId,
            status = lifecycleStatus(provider.isConfigured()),
            availableDataTypes = if (isConnectedForSync()) provider.grantedDataTypes(scope) else emptyList(),
            connectedAt = (connectedAt ?: createdAt).toString(),
            disconnectedAt = disconnectedAt?.toString(),
            lastSyncAt =
                providerOAuthRepository
                    .latestFinishedSyncAt(
                        providerCode = providerCode,
                        providerInstanceId = providerInstanceId,
                    )?.toString(),
            tokenStatus = tokenStatus(now),
            expiresAt = expiresAt.toString(),
            lastTokenRefreshAt = lastTokenRefreshAt?.toString(),
            lastTokenRefreshStatus = lastTokenRefreshStatus,
            lastAuthErrorCode = lastAuthErrorCode,
            lastAuthErrorMessage = lastAuthErrorMessage,
        )

    private fun ProviderOAuthAccount.lifecycleStatus(configured: Boolean): ProviderAccountLifecycleStatus =
        when {
            !configured -> ProviderAccountLifecycleStatus.ConfigurationError
            accountStatus == ProviderAccountStatus.NeedsReauth -> ProviderAccountLifecycleStatus.NeedsReauth
            accountStatus == ProviderAccountStatus.Disconnected -> ProviderAccountLifecycleStatus.Disconnected
            hasStoredTokens() -> ProviderAccountLifecycleStatus.Connected
            else -> ProviderAccountLifecycleStatus.NotConnected
        }

    private fun ProviderOAuthAccount.tokenStatus(now: Instant): ProviderTokenStatus =
        when {
            accessTokenCiphertext.isBlank() || refreshTokenCiphertext.isBlank() -> ProviderTokenStatus.Missing
            !expiresAt.isAfter(now) -> ProviderTokenStatus.Expired
            else -> ProviderTokenStatus.Valid
        }

    private fun ProviderOAuthAccount.hasStoredTokens(): Boolean = accessTokenCiphertext.isNotBlank() && refreshTokenCiphertext.isNotBlank()
}
