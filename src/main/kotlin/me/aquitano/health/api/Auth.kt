package me.aquitano.health.api

import io.ktor.http.HttpMethod
import io.ktor.server.application.*
import io.ktor.server.auth.*
import io.ktor.server.plugins.BadRequestException
import io.ktor.server.request.httpMethod
import me.aquitano.health.infrastructure.repositories.ApiClientRef
import me.aquitano.health.infrastructure.repositories.SupportRepository
import me.aquitano.health.infrastructure.security.ApiKeyHasher
import java.time.Clock

/** Matches the OpenAPI security scheme name so inferred route security stays consistent. */
const val ApiKeyAuthProviderName = BearerApiKeySecurityScheme

internal class OwnerKeyRequired : RuntimeException()

internal val ApplicationCall.isAgent: Boolean
    get() = principal<ApiClientRef>()?.readOnly == true

internal fun ApplicationCall.requireOwner() {
    if (isAgent) throw OwnerKeyRequired()
}

internal val OwnerOnly =
    createRouteScopedPlugin("OwnerOnly") {
        on(AuthenticationChecked) { call -> call.requireOwner() }
    }

fun Application.configureAuthentication(
    supportRepository: SupportRepository,
    apiKeyHasher: ApiKeyHasher,
    clock: Clock,
) {
    install(Authentication) {
        bearer(
            name = ApiKeyAuthProviderName,
            description = "Use `Authorization: Bearer <api-key>` with an API key registered in aqt-health.",
        ) {
            // Ktor answers an unparseable Authorization header with 400; keep it a 401 like any bad key.
            authHeader { call ->
                try {
                    call.request.parseAuthorizationHeader()
                } catch (_: BadRequestException) {
                    null
                }
            }
            authenticate { credential ->
                val client = supportRepository.findEnabledApiClientByHash(apiKeyHasher.hash(credential.token), clock.instant())
                if (client?.readOnly == true && request.httpMethod != HttpMethod.Get) throw OwnerKeyRequired()
                client
            }
        }
    }
}
