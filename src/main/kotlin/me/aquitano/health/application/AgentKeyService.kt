package me.aquitano.health.application

import me.aquitano.health.api.dto.AgentKeySummary
import me.aquitano.health.api.dto.AgentKeysResponse
import me.aquitano.health.api.dto.IssuedAgentKey
import me.aquitano.health.api.dto.RevokedAgentKey
import me.aquitano.health.domain.ConflictException
import me.aquitano.health.domain.NotFoundException
import me.aquitano.health.domain.RequestValidationException
import me.aquitano.health.domain.ValidationIssueCodes
import me.aquitano.health.infrastructure.repositories.SupportRepository
import me.aquitano.health.infrastructure.security.ApiKeyHasher
import java.security.SecureRandom
import java.time.Clock
import java.util.Base64

private val agentName = Regex("[A-Za-z0-9][A-Za-z0-9._-]{0,63}")

class AgentKeyService(
    private val repository: SupportRepository,
    private val hasher: ApiKeyHasher,
    private val clock: Clock,
) {
    private val random = SecureRandom()

    suspend fun create(name: String): IssuedAgentKey {
        if (!agentName.matches(name)) {
            throw RequestValidationException(
                "name",
                ValidationIssueCodes.InvalidFormat,
                "Use 1 to 64 letters, digits, dots, underscores or hyphens, starting with a letter or digit",
            )
        }
        val bytes = ByteArray(32).also(random::nextBytes)
        val token = "aqt_read_" + Base64.getUrlEncoder().withoutPadding().encodeToString(bytes)
        val id =
            repository.createAgentKey(name, hasher.hash(token), clock.instant())
                ?: throw ConflictException("agent_key_exists", "This agent name is already in use")
        return IssuedAgentKey(id, name, token)
    }

    suspend fun list(): AgentKeysResponse {
        val keys = repository.listAgentKeys()
        return AgentKeysResponse(keys.map { AgentKeySummary(it.id, it.name, it.createdAt.toString()) })
    }

    suspend fun revoke(id: String): RevokedAgentKey {
        val keyId =
            id.toIntOrNull()?.takeIf { it > 0 }
                ?: throw RequestValidationException("id", ValidationIssueCodes.InvalidFormat, "Use a positive agent key ID")
        if (!repository.revokeAgentKey(keyId)) throw NotFoundException("Agent key not found")
        return RevokedAgentKey(keyId)
    }
}
