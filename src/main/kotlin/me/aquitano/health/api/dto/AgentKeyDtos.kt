package me.aquitano.health.api.dto

import io.ktor.openapi.JsonSchema
import kotlinx.serialization.Serializable

@Serializable
data class CreateAgentKeyRequest(
    val name: String,
)

@Serializable
data class IssuedAgentKey(
    val id: Int,
    val name: String,
    val apiKey: String,
) {
    override fun toString(): String = "IssuedAgentKey(id=$id, name=$name)"
}

@Serializable
data class AgentKeySummary(
    val id: Int,
    val name: String,
    @JsonSchema.Format("date-time")
    val createdAt: String,
)

@Serializable
data class AgentKeysResponse(
    val items: List<AgentKeySummary>,
)

@Serializable
data class RevokedAgentKey(
    val revokedId: Int,
)
