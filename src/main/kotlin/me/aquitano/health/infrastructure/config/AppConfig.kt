package me.aquitano.health.infrastructure.config

import io.ktor.server.config.*
import java.net.URI
import kotlin.time.Duration
import kotlin.time.Duration.Companion.minutes

data class AppConfig(
    val environment: RuntimeEnvironment,
    val database: DatabaseConfig,
    val auth: AuthConfig,
    val googleHealth: ProviderOAuthConfig,
    val withings: ProviderOAuthConfig,
    val ingestion: IngestionConfig,
    val idleExit: IdleExitConfig?,
    val hevyApiKey: String = "",
    val hevyApiBaseUrl: String = "",
)

enum class RuntimeEnvironment {
    LOCAL,
    PRODUCTION,
    ;

    val isProduction: Boolean
        get() = this == PRODUCTION

    companion object {
        fun from(value: String): RuntimeEnvironment? =
            when (value.trim().lowercase()) {
                "local" -> LOCAL
                "production", "prod" -> PRODUCTION
                else -> null
            }
    }
}

data class IngestionConfig(
    val maxBodyBytes: Long,
)

/** Exit once nothing has run for [after]; null keeps the process up. */
data class IdleExitConfig(
    val after: Duration,
)

data class DatabaseConfig(
    val jdbcUrl: String,
    val user: String,
    val password: String,
    val maxPoolSize: Int,
    val idleInTransactionTimeout: Duration,
)

data class AuthConfig(
    val bootstrapClientName: String,
    val bootstrapApiKey: String,
)

data class ProviderOAuthConfig(
    val clientId: String,
    val clientSecret: String,
    val redirectUri: String,
    val tokenEncryptionKey: String,
    val apiBaseUrl: String,
    val oauthTokenUrl: String,
    val oauthAuthUrl: String,
)

data class ConfigValidationIssue(
    val path: String,
    val message: String,
)

class AppConfigValidationException(
    val issues: List<ConfigValidationIssue>,
) : IllegalStateException(
        "Invalid production configuration: " +
            issues.joinToString("; ") { "${it.path}: ${it.message}" },
    )

fun ApplicationConfig.toAppConfig(): AppConfig =
    AppConfig(
        environment =
            optional("aqtHealth.environment", "local").let { value ->
                RuntimeEnvironment.from(value) ?: throw AppConfigValidationException(
                    listOf(ConfigValidationIssue("aqtHealth.environment", "must be local or production, got '$value'")),
                )
            },
        database =
            DatabaseConfig(
                jdbcUrl = property("aqtHealth.database.jdbcUrl").getString(),
                user = property("aqtHealth.database.user").getString(),
                password = property("aqtHealth.database.password").getString(),
                maxPoolSize =
                    property("aqtHealth.database.maxPoolSize")
                        .getString()
                        .toInt(),
                idleInTransactionTimeout =
                    optional("aqtHealth.database.idleInTransactionTimeout", "1m").let { value ->
                        Duration.parseOrNull(value) ?: throw AppConfigValidationException(
                            listOf(ConfigValidationIssue("aqtHealth.database.idleInTransactionTimeout", "must be a duration such as 30s or 2m, got '$value'")),
                        )
                    },
            ),
        auth =
            AuthConfig(
                bootstrapClientName = property("aqtHealth.auth.bootstrapClientName").getString(),
                bootstrapApiKey = property("aqtHealth.auth.bootstrapApiKey").getString(),
            ),
        googleHealth = providerOAuthConfig("aqtHealth.googleHealth"),
        withings = providerOAuthConfig("aqtHealth.withings"),
        hevyApiKey = optional("aqtHealth.hevy.apiKey").trim(),
        hevyApiBaseUrl = optional("aqtHealth.hevy.apiBaseUrl").trimEnd('/'),
        ingestion =
            IngestionConfig(
                maxBodyBytes = optional("aqtHealth.ingestion.maxBodyBytes", "33554432").toLong(),
            ),
        idleExit =
            optional("aqtHealth.idleExit.after").takeIf { it.isNotBlank() }?.let { value ->
                IdleExitConfig(
                    after =
                        Duration.parseOrNull(value) ?: throw AppConfigValidationException(
                            listOf(ConfigValidationIssue("aqtHealth.idleExit.after", "must be a duration such as 10m, got '$value'")),
                        ),
                )
            },
    ).also { it.validateForStartup() }

fun AppConfig.validateForStartup() {
    val issues =
        buildList {
            if (ingestion.maxBodyBytes <= 0) {
                add(ConfigValidationIssue("aqtHealth.ingestion.maxBodyBytes", "must be positive"))
            }
            if (database.idleInTransactionTimeout.inWholeMilliseconds !in 1..Int.MAX_VALUE.toLong()) {
                add(ConfigValidationIssue("aqtHealth.database.idleInTransactionTimeout", "must be between 1ms and ${Int.MAX_VALUE}ms"))
            }
            if (idleExit != null && idleExit.after < MIN_IDLE_EXIT_AFTER) {
                add(ConfigValidationIssue("aqtHealth.idleExit.after", "must be at least $MIN_IDLE_EXIT_AFTER or empty to stay up"))
            }
            if (auth.bootstrapApiKey.isNotBlank() && !auth.bootstrapApiKey.matches(bearerTokenPattern)) {
                add(
                    ConfigValidationIssue(
                        "aqtHealth.auth.bootstrapApiKey",
                        "must be a valid Bearer token: letters, digits and -._~+/ with optional trailing =",
                    ),
                )
            }
            if (environment.isProduction) {
                requireTokenKey("aqtHealth.auth.bootstrapApiKey", auth.bootstrapApiKey)
                requireValue("aqtHealth.auth.bootstrapClientName", auth.bootstrapClientName)
                if (auth.bootstrapClientName.trim() == "local-admin") {
                    add(ConfigValidationIssue("aqtHealth.auth.bootstrapClientName", "must not use the local default"))
                }

                requireValue("aqtHealth.database.jdbcUrl", database.jdbcUrl)
                requireValue("aqtHealth.database.user", database.user)
                requireValue("aqtHealth.database.password", database.password)
                rejectLocalUrl("aqtHealth.database.jdbcUrl", database.jdbcUrl)
                if (database.user == "aqt_health" || database.password == "aqt_health") {
                    add(ConfigValidationIssue("aqtHealth.database", "must not use default compose credentials"))
                }

                validateProviderOAuth("aqtHealth.googleHealth", googleHealth)
                validateProviderOAuth("aqtHealth.withings", withings)
                if (hevyApiKey.isNotBlank()) {
                    requireValue("aqtHealth.hevy.apiKey", hevyApiKey)
                    requireHttpsUrl("aqtHealth.hevy.apiBaseUrl", hevyApiBaseUrl)
                }
            } else {
                // Outside production, only fail fast for a provider the operator has started wiring up
                // (any client credential set). Require its token-encryption key so OAuth/sync fails at
                // boot with a clear message instead of cryptically at the first TokenCipher use. A fully
                // unconfigured provider (the local default) still boots untouched.
                if (googleHealth.isProviderConfigured()) {
                    requireTokenKey("aqtHealth.googleHealth.tokenEncryptionKey", googleHealth.tokenEncryptionKey)
                }
                if (withings.isProviderConfigured()) {
                    requireTokenKey("aqtHealth.withings.tokenEncryptionKey", withings.tokenEncryptionKey)
                }
            }
        }

    if (issues.isNotEmpty()) {
        throw AppConfigValidationException(issues)
    }
}

private val bearerTokenPattern = Regex("[A-Za-z0-9._~+/-]+=*")

private val MIN_IDLE_EXIT_AFTER = 2.minutes

private fun ProviderOAuthConfig.isProviderConfigured(): Boolean = clientId.isNotBlank() || clientSecret.isNotBlank()

private fun MutableList<ConfigValidationIssue>.validateProviderOAuth(
    prefix: String,
    config: ProviderOAuthConfig,
) {
    requireValue("$prefix.clientId", config.clientId)
    requireValue("$prefix.clientSecret", config.clientSecret)
    requireTokenKey("$prefix.tokenEncryptionKey", config.tokenEncryptionKey)
    requirePublicHttpsUrl("$prefix.redirectUri", config.redirectUri)
    requireHttpsUrl("$prefix.apiBaseUrl", config.apiBaseUrl)
    requireHttpsUrl("$prefix.oauthTokenUrl", config.oauthTokenUrl)
    requireHttpsUrl("$prefix.oauthAuthUrl", config.oauthAuthUrl)
}

private fun MutableList<ConfigValidationIssue>.requireValue(
    path: String,
    value: String,
) {
    val trimmed = value.trim()
    if (trimmed.isBlank()) {
        add(ConfigValidationIssue(path, "must not be blank in production"))
    } else if (isPlaceholder(trimmed)) {
        add(ConfigValidationIssue(path, "must not use a placeholder value in production"))
    }
}

private fun MutableList<ConfigValidationIssue>.requireTokenKey(
    path: String,
    value: String,
) {
    requireValue(path, value)
    if (value.toByteArray(Charsets.UTF_8).size < 32) {
        add(ConfigValidationIssue(path, "must be at least 32 bytes"))
    }
}

private fun MutableList<ConfigValidationIssue>.requireHttpsUrl(
    path: String,
    value: String,
) {
    requireValue(path, value)
    val uri = value.toUriOrNull()
    if (uri == null || uri.scheme != "https" || uri.host.isNullOrBlank()) {
        add(ConfigValidationIssue(path, "must be an absolute HTTPS URL"))
    }
}

private fun MutableList<ConfigValidationIssue>.requirePublicHttpsUrl(
    path: String,
    value: String,
) {
    requireHttpsUrl(path, value)
    val host = value.toUriOrNull()?.host ?: return
    if (host.isLocalOrPrivateHost()) {
        add(ConfigValidationIssue(path, "must be a public production URL"))
    }
}

private fun MutableList<ConfigValidationIssue>.rejectLocalUrl(
    path: String,
    value: String,
) {
    val host = jdbcHost(value) ?: value.toUriOrNull()?.host ?: return
    if (host.isLocalHost()) {
        add(ConfigValidationIssue(path, "must not point at localhost in production"))
    }
}

private fun isPlaceholder(value: String): Boolean {
    val normalized = value.lowercase()
    return listOf(
        "replace-with",
        "placeholder",
        "changeme",
        "change-me",
        "example.",
        "example-",
        "local-dev",
    ).any { it in normalized }
}

private fun String.toUriOrNull(): URI? = runCatching { URI(this) }.getOrNull()

private fun jdbcHost(jdbcUrl: String): String? =
    Regex("""^jdbc:[a-z0-9]+://([^/:?]+)""", RegexOption.IGNORE_CASE)
        .find(jdbcUrl)
        ?.groupValues
        ?.get(1)

private fun String.isLocalOrPrivateHost(): Boolean {
    val host = trim().trim('[', ']').lowercase()
    if (host.isLocalHost()) return true
    val parts = host.split(".").mapNotNull { it.toIntOrNull() }
    if (parts.size != 4) return false
    val first = parts[0]
    val second = parts[1]
    return first == 10 ||
        first == 127 ||
        (first == 172 && second in 16..31) ||
        (first == 192 && second == 168) ||
        (first == 169 && second == 254)
}

private fun String.isLocalHost(): Boolean {
    val host = trim().trim('[', ']').lowercase()
    if (host == "localhost" || host.endsWith(".localhost")) return true
    if (host == "::1") return true
    val parts = host.split(".").mapNotNull { it.toIntOrNull() }
    return parts.size == 4 && parts[0] == 127
}

private fun ApplicationConfig.optional(
    path: String,
    default: String = "",
): String = propertyOrNull(path)?.getString() ?: default

/** Endpoint defaults live in application.yaml; a missing value leaves the provider unconfigured. */
private fun ApplicationConfig.providerOAuthConfig(prefix: String): ProviderOAuthConfig =
    ProviderOAuthConfig(
        clientId = optional("$prefix.clientId"),
        clientSecret = optional("$prefix.clientSecret"),
        redirectUri = optional("$prefix.redirectUri"),
        tokenEncryptionKey = optional("$prefix.tokenEncryptionKey"),
        apiBaseUrl = optional("$prefix.apiBaseUrl"),
        oauthTokenUrl = optional("$prefix.oauthTokenUrl"),
        oauthAuthUrl = optional("$prefix.oauthAuthUrl"),
    )
