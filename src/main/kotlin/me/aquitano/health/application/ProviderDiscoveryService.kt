package me.aquitano.health.application

import me.aquitano.health.api.dto.ProviderCatalogResponse
import me.aquitano.health.api.dto.ProviderDescriptorResponse
import me.aquitano.health.domain.HealthProvider
import me.aquitano.health.domain.NotFoundException
import me.aquitano.health.domain.OAuthHealthProvider

class ProviderDiscoveryService(
    private val providerRegistry: HealthProviderRegistry,
) {
    fun listProviders(): ProviderCatalogResponse =
        ProviderCatalogResponse(
            items =
                providerRegistry
                    .listProviders()
                    .map { it.toDto() },
        )

    fun getProvider(providerCode: String): ProviderDescriptorResponse =
        providerRegistry
            .getProvider(providerCode)
            ?.toDto()
            ?: throw NotFoundException("Provider '$providerCode' not found")

    private fun HealthProvider.toDto(): ProviderDescriptorResponse =
        ProviderDescriptorResponse(
            providerCode = descriptor.providerCode,
            displayName = descriptor.displayName,
            supportedDataTypes = descriptor.supportedDataTypes,
            defaultDataTypes = descriptor.defaultDataTypes,
            maxSyncRangeDays = descriptor.maxSyncRangeDays,
            supportsPageSize = descriptor.supportsPageSize,
            authentication = if (this is OAuthHealthProvider) "oauth" else "api_key",
        )
}
