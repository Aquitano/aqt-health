@file:OptIn(io.ktor.utils.io.ExperimentalKtorApi::class)

package me.aquitano.health.api

import io.ktor.http.*
import io.ktor.server.application.*
import io.ktor.server.auth.*
import io.ktor.server.plugins.bodylimit.*
import io.ktor.server.plugins.swagger.*
import io.ktor.server.request.*
import io.ktor.server.response.*
import io.ktor.server.routing.*
import io.ktor.server.routing.openapi.*
import kotlinx.serialization.Serializable
import me.aquitano.health.api.dto.*
import me.aquitano.health.application.IngestionService
import me.aquitano.health.application.ProviderWorkflowService
import me.aquitano.health.application.metric.common.QueryParams
import me.aquitano.health.domain.RequestValidationException
import me.aquitano.health.domain.ValidationIssue
import me.aquitano.health.domain.ValidationIssueCodes
import me.aquitano.health.infrastructure.config.AppConfig
import org.koin.ktor.ext.inject
import java.time.Clock
import kotlin.reflect.typeOf

internal const val HEALTH_PATH = "/api/v2/admin/health"

fun Application.configureRoutes(appConfig: AppConfig) {
    val clock by inject<Clock>()
    val ingestionService by inject<IngestionService>()
    val providerWorkflowService by inject<ProviderWorkflowService>()

    routing {
        val openApiBaseDoc = openApiBaseDoc()
        val openApiSource = OpenApiDocSource.Routing(schemaInference = openApiSchemaInference())

        fun Route.openApiDocument() =
            get("/openapi") {
                val doc = openApiSource.read(application, openApiBaseDoc)
                call.respondText(doc.content, doc.contentType)
            }.allowAgentReads().hide()

        // Production keeps the spec off the public surface: only API clients (the CLI lists
        // endpoints from it) can read it there, and Swagger UI is dev-only.
        if (!appConfig.environment.isProduction) {
            openApiDocument()
            swaggerUI(path = "swagger") {
                info = openApiInfo()
                components = openApiBaseDoc.components
                source = openApiSource
                remotePath = "../openapi"
            }
        }

        get(HEALTH_PATH) {
            call.respond(
                HealthResponse(
                    status = "ok",
                    service = "aqt-health",
                    time = clock.instant().toString(),
                ),
            )
        }.describe {
            operationId = "getHealth"
            tag("Admin")
            summary = "Health check"
            description =
                "Public liveness check for local process and dependency monitoring."
            publicEndpoint()
            responses {
                HttpStatusCode.OK {
                    description = "Service health status"
                    content {
                        schema = buildSchema(typeOf<HealthResponse>())
                        example("health", healthResponseExample())
                    }
                }
                commonErrors(unauthorized = false, validation = false)
                defaultError()
            }
        }
        get("/api/v2/providers/{providerCode}/oauth/callback") {
            val code = call.providerCode()
            call.respond(
                HttpStatusCode.OK,
                providerWorkflowService.completeOAuth(
                    providerCode = code,
                    code = call.request.queryParameters["code"],
                    state = call.request.queryParameters["state"],
                    error = call.request.queryParameters["error"],
                    now = clock.instant(),
                ),
            )
        }.describe {
            operationId = "completeProviderOAuth"
            tag("Providers")
            summary = "Complete provider OAuth flow"
            description =
                "Public OAuth redirect target. Exchanges a provider authorization code for stored encrypted tokens, or returns a provider-error response when the provider redirects with `error`."
            publicEndpoint()
            providerCodePath()
            parameters {
                query("code") {
                    description = "OAuth authorization code"
                    schema = buildSchema(typeOf<String>())
                }
                query("state") {
                    description = "OAuth state value"
                    schema = buildSchema(typeOf<String>())
                }
                query("error") {
                    description = "OAuth provider error"
                    schema = buildSchema(typeOf<String>())
                }
            }
            errorResponses(
                unauthorized = false,
                notFound = true,
                upstream = true,
            )
        }
        authenticate(ApiKeyAuthProviderName) {
            if (appConfig.environment.isProduction) openApiDocument()
            route("/api/v2/ingestion/batches") {
                install(RequestBodyLimit) {
                    bodyLimit { appConfig.ingestion.maxBodyBytes }
                }
                post {
                    val params = call.queryParams()
                    val skipInvalidRecords = params.boolean("skipInvalidRecords", default = false)
                    params.rejectUnread()
                    val response =
                        ingestionService.ingestBatch(
                            request = call.receive<IngestionBatchRequest>(),
                            now = clock.instant(),
                            skipInvalidRecords = skipInvalidRecords,
                        )
                    val status =
                        if (response.duplicateBatch) HttpStatusCode.OK else HttpStatusCode.Created
                    call.respond(status, response)
                }.describe {
                    operationId = "ingestBatch"
                    tag("Ingestion")
                    summary = "Ingest a normalized health data batch"
                    description =
                        "Accepts a trusted normalized health data batch, stores the source payload for audit/reprocessing, writes structured metric tables, and treats repeated provider/batch identifiers idempotently. A duplicate batch returns 200 OK with `duplicateBatch=true`; a newly processed batch returns 201 Created."
                    parameters {
                        query("skipInvalidRecords") {
                            description =
                                "Store the valid records and list the invalid ones in `rejectedRecords` instead of refusing the whole batch. Problems with the batch itself, such as a duplicated providerRecordId, still refuse it."
                            schema = booleanSchema(default = false, example = true)
                        }
                    }
                    jsonRequest<IngestionBatchRequest>(
                        descriptionText =
                            "Normalized ingestion batch. Fields are nullable at the transport layer where provider adapters may omit them, but validation enforces provider, providerInstanceId, batch identity, and record-specific required fields.",
                        namedExample = "batch" to ingestionBatchExample(),
                    )
                    responses {
                        HttpStatusCode.Created {
                            description = "Batch accepted and processed"
                            content {
                                schema = buildSchema(typeOf<IngestionSummaryResponse>())
                                example("created", ingestionSummaryExample())
                            }
                        }
                        HttpStatusCode.OK {
                            description =
                                "Duplicate batch accepted without creating a new batch"
                            content {
                                schema = buildSchema(typeOf<IngestionSummaryResponse>())
                                example(
                                    "duplicate",
                                    ingestionSummaryExample(duplicate = true),
                                )
                            }
                        }
                        commonErrors(ownerOnly = true, conflict = true, payloadTooLarge = true)
                    }
                }
            }
            providerRoutes()
            readRoutes()
            route("/api/v2/admin") {
                adminRoutes()
                agentKeyRoutes()
            }
        }
    }
}

@Serializable
data class HealthResponse(
    val status: String,
    val service: String,
    val time: String,
)

internal fun ApplicationCall.queryParams(): QueryParams =
    QueryParams(
        request.queryParameters
            .entries()
            .associate { it.key to it.value.firstOrNull() },
    )

/**
 * Responds with what [read] returns, then rejects any query parameter [read] never looked at,
 * so a misspelled or unsupported filter fails loudly instead of silently widening the result.
 */
internal suspend inline fun <reified T : Any> ApplicationCall.respondRead(read: (QueryParams) -> T) {
    val params = queryParams()
    val body = read(params)
    params.rejectUnread()
    respond(body)
}

internal fun ApplicationCall.metricTypePath(): String =
    requiredPathParam(
        "metricType",
        code = ValidationIssueCodes.InvalidFormat,
        message = "must not be blank",
    )

internal fun ApplicationCall.requiredPathParam(
    name: String,
    code: String = ValidationIssueCodes.Required,
    message: String = "is required",
): String {
    val value = parameters[name]
    if (value.isNullOrBlank()) {
        throw RequestValidationException(field = name, code = code, message = message)
    }
    return value
}

internal fun ApplicationCall.idempotencyKey(): String? = request.headers["Idempotency-Key"]?.trim()?.takeIf { it.isNotEmpty() }

internal fun ApplicationCall.providerCode(): String =
    requiredPathParam(
        "providerCode",
        code = ValidationIssueCodes.InvalidFormat,
        message = "must not be blank",
    )
