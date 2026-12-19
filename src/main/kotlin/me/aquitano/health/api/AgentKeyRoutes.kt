@file:OptIn(io.ktor.utils.io.ExperimentalKtorApi::class)

package me.aquitano.health.api

import io.ktor.http.*
import io.ktor.server.request.*
import io.ktor.server.response.*
import io.ktor.server.routing.*
import io.ktor.server.routing.openapi.*
import me.aquitano.health.api.dto.CreateAgentKeyRequest
import me.aquitano.health.api.dto.IssuedAgentKey
import me.aquitano.health.application.AgentKeyService
import org.koin.ktor.ext.inject
import kotlin.reflect.typeOf

internal fun Route.agentKeyRoutes() {
    val keys by application.inject<AgentKeyService>()

    get("agent-keys") {
        call.respondRead { keys.list() }
    }.describe {
        operationId = "listAgentKeys"
        tag("Admin")
        summary = "List active read-only keys without their secrets"
        errorResponses(ownerOnly = true)
    }
    post("agent-keys") {
        val request = call.receive<CreateAgentKeyRequest>()
        call.response.header(HttpHeaders.CacheControl, "no-store")
        call.respond(HttpStatusCode.Created, keys.create(request.name))
    }.describe {
        operationId = "createAgentKey"
        tag("Admin")
        summary = "Issue a named read-only key for one agent"
        jsonRequest<CreateAgentKeyRequest>("Choose a unique agent name, up to 64 characters.")
        responses {
            HttpStatusCode.Created {
                description = "The key is returned only when issued."
                content { schema = buildSchema(typeOf<IssuedAgentKey>()) }
            }
            commonErrors(ownerOnly = true, conflict = true)
            defaultError()
        }
    }
    delete("agent-keys/{id}") {
        call.respond(keys.revoke(call.requiredPathParam("id")))
    }.describe {
        operationId = "revokeAgentKey"
        tag("Admin")
        summary = "Revoke a read-only key immediately"
        parameters {
            path("id") {
                description = "ID from the list of active agent keys"
                schema = integerSchema(minimum = 1.0, example = 1)
            }
        }
        errorResponses(ownerOnly = true, notFound = true)
    }
}
