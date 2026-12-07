package me.aquitano.health.infrastructure.config

import io.ktor.server.config.MapApplicationConfig
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertTrue
import kotlin.test.fail
import kotlin.time.Duration
import kotlin.time.Duration.Companion.days
import kotlin.time.Duration.Companion.minutes
import kotlin.time.Duration.Companion.seconds

class AppConfigValidationTest {
    @Test
    fun productionConfigWithRealSecretsPasses() {
        productionConfig().validateForStartup()
    }

    @Test
    fun productionRejectsABootstrapApiKeyShorterThan32Bytes() {
        val config = productionConfig(bootstrapApiKey = "0123456789abcdef")

        val issues =
            runCatching { config.validateForStartup() }
                .exceptionOrNull()
                .let { it as? AppConfigValidationException }
                ?.issues
                ?: fail("expected production validation to fail")

        assertEquals(1, issues.size)
        assertEquals("aqtHealth.auth.bootstrapApiKey", issues.single().path)
        assertTrue("32 bytes" in issues.single().message)
    }

    @Test
    fun rejectsABootstrapApiKeyThatCannotBeSentAsABearerToken() {
        val config = productionConfig(bootstrapApiKey = "0123456789abcdef0123456789abcde#")

        val issues =
            runCatching { config.validateForStartup() }
                .exceptionOrNull()
                .let { it as? AppConfigValidationException }
                ?.issues
                ?: fail("expected validation to fail")

        assertEquals("aqtHealth.auth.bootstrapApiKey", issues.single().path)
        assertTrue("Bearer token" in issues.single().message)
    }

    @Test
    fun rejectsANonPositiveIngestionBodyLimit() {
        val config = productionConfig(maxBodyBytes = 0)

        val issues =
            runCatching { config.validateForStartup() }
                .exceptionOrNull()
                .let { it as? AppConfigValidationException }
                ?.issues
                ?: fail("expected validation to fail")

        assertEquals("aqtHealth.ingestion.maxBodyBytes", issues.single().path)
    }

    @Test
    fun rejectsAnIdleInTransactionTimeoutPostgresWouldIgnoreOrRefuse() {
        for (timeout in listOf(0.seconds, (-1).minutes, 25.days)) {
            val issues =
                runCatching { productionConfig(idleInTransactionTimeout = timeout).validateForStartup() }
                    .exceptionOrNull()
                    .let { it as? AppConfigValidationException }
                    ?.issues
                    ?: fail("expected $timeout to fail validation")

            assertEquals("aqtHealth.database.idleInTransactionTimeout", issues.single().path)
        }
    }

    @Test
    fun rejectsAnIdleExitWindowShorterThanTwoMinutes() {
        val issues =
            runCatching { productionConfig(idleExit = IdleExitConfig(after = 90.seconds)).validateForStartup() }
                .exceptionOrNull()
                .let { it as? AppConfigValidationException }
                ?.issues
                ?: fail("expected a 90s idle exit to fail validation")

        assertEquals("aqtHealth.idleExit.after", issues.single().path)
    }

    @Test
    fun rejectsAnUnknownRuntimeEnvironmentInsteadOfFallingBackToLocal() {
        val issues =
            runCatching { MapApplicationConfig("aqtHealth.environment" to "prd").toAppConfig() }
                .exceptionOrNull()
                .let { it as? AppConfigValidationException }
                ?.issues
                ?: fail("expected an unknown environment to fail startup")

        assertEquals("aqtHealth.environment", issues.single().path)
    }

    private fun productionConfig(
        bootstrapApiKey: String = "0123456789abcdef0123456789abcdef",
        maxBodyBytes: Long = 33_554_432,
        idleInTransactionTimeout: Duration = 1.minutes,
        idleExit: IdleExitConfig? = null,
    ): AppConfig =
        AppConfig(
            environment = RuntimeEnvironment.PRODUCTION,
            database =
                DatabaseConfig(
                    jdbcUrl = "jdbc:postgresql://db.aqt-health.internal:5432/aqt_health",
                    user = "aqt_health_app",
                    password = "a-real-database-password",
                    maxPoolSize = 10,
                    idleInTransactionTimeout = idleInTransactionTimeout,
                ),
            auth =
                AuthConfig(
                    bootstrapClientName = "production-admin",
                    bootstrapApiKey = bootstrapApiKey,
                ),
            googleHealth = providerConfig("https://api.aqt-health.app/api/v2/providers/google-health/oauth/callback"),
            withings = providerConfig("https://api.aqt-health.app/api/v2/providers/withings/oauth/callback"),
            ingestion = IngestionConfig(maxBodyBytes = maxBodyBytes),
            idleExit = idleExit,
        )

    private fun providerConfig(redirectUri: String): ProviderOAuthConfig =
        ProviderOAuthConfig(
            clientId = "a-real-client-id",
            clientSecret = "a-real-client-secret",
            redirectUri = redirectUri,
            tokenEncryptionKey = "fedcba9876543210fedcba9876543210",
            apiBaseUrl = "https://api.provider.test",
            oauthTokenUrl = "https://api.provider.test/oauth/token",
            oauthAuthUrl = "https://api.provider.test/oauth/authorize",
        )
}
