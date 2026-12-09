package me.aquitano.health.application

import me.aquitano.health.application.metric.scalar.CanonicalScalarFlags
import me.aquitano.health.domain.MetricFamilies
import me.aquitano.health.domain.ScalarMetricRegistry
import me.aquitano.health.infrastructure.database.tables.MetricCatalogTable
import me.aquitano.health.infrastructure.database.tables.ProviderRanksTable
import org.jetbrains.exposed.v1.jdbc.Database
import org.jetbrains.exposed.v1.jdbc.selectAll
import org.jetbrains.exposed.v1.jdbc.transactions.transaction
import org.jetbrains.exposed.v1.jdbc.upsert

/**
 * Source of truth for metric_catalog and provider_ranks is Kotlin: the migration seeds them
 * once, and this bootstrap re-upserts on every startup so adding a scalar metric or changing
 * a provider rank is a registry/policy edit plus restart — no migration. A changed rank or
 * metric family changes which scalar samples are canonical, so it recomputes their flags.
 */
class MetricCatalogBootstrap(
    private val database: Database,
) {
    fun run() {
        transaction(db = database) {
            val rankingChanged = familyChanged() || rankChanged()
            ScalarMetricRegistry.descriptors.forEach { descriptor ->
                MetricCatalogTable.upsert(MetricCatalogTable.metricType) {
                    it[metricType] = descriptor.metricType
                    it[family] = descriptor.family
                    it[unit] = descriptor.unit
                }
            }
            providerRanks.forEach { (family, providers) ->
                providers.forEachIndexed { rank, providerCode ->
                    ProviderRanksTable.upsert(
                        ProviderRanksTable.family,
                        ProviderRanksTable.providerCode,
                    ) {
                        it[this.family] = family
                        it[this.providerCode] = providerCode
                        it[this.rank] = rank
                    }
                }
            }
            if (rankingChanged) CanonicalScalarFlags.refreshAll()
        }
    }

    // A metric type missing from the catalog is new and has no samples yet, so only a changed
    // family counts. A missing rank row counts, because that unranked provider may have samples.
    private fun familyChanged(): Boolean {
        val stored = MetricCatalogTable.selectAll().associate { it[MetricCatalogTable.metricType] to it[MetricCatalogTable.family] }
        return ScalarMetricRegistry.descriptors.any { descriptor -> stored[descriptor.metricType].let { it != null && it != descriptor.family } }
    }

    private fun rankChanged(): Boolean {
        val stored =
            ProviderRanksTable.selectAll().associate {
                (it[ProviderRanksTable.family] to it[ProviderRanksTable.providerCode]) to it[ProviderRanksTable.rank]
            }
        return providerRanks.any { (family, providers) ->
            providers.withIndex().any { (rank, providerCode) -> stored[family to providerCode] != rank }
        }
    }

    companion object {
        /** Single source of truth for provider ranks; list order is the rank order (0 wins). */
        val providerRanks: Map<String, List<String>> =
            mapOf(
                MetricFamilies.STEPS to listOf("google_health", "health_connect", "withings"),
                MetricFamilies.ACTIVITY to listOf("google_health", "health_connect", "withings"),
                MetricFamilies.SLEEP to listOf("withings", "google_health", "health_connect"),
                MetricFamilies.SLEEP_SUMMARY to listOf("withings", "google_health", "health_connect"),
                MetricFamilies.BODY_MEASUREMENT to listOf("withings", "google_health", "health_connect"),
                MetricFamilies.HEART_RATE to listOf("google_health", "health_connect", "withings"),
                MetricFamilies.RESPIRATORY_RATE to listOf("withings", "google_health", "health_connect"),
                MetricFamilies.HRV to listOf("withings", "google_health", "health_connect"),
                MetricFamilies.CARDIOVASCULAR to listOf("withings", "google_health", "health_connect"),
                MetricFamilies.DAILY_METRIC to listOf("google_health", "withings", "health_connect"),
            )
    }
}
