@file:OptIn(io.ktor.utils.io.ExperimentalKtorApi::class)

package me.aquitano.health.api

import io.ktor.http.*
import io.ktor.server.request.*
import io.ktor.server.response.*
import io.ktor.server.routing.*
import io.ktor.server.routing.openapi.*
import me.aquitano.health.api.dto.*
import me.aquitano.health.application.ProviderDiscoveryService
import me.aquitano.health.application.ProviderStatusService
import me.aquitano.health.application.ProviderSyncJobService
import me.aquitano.health.application.ProviderWorkflowService
import me.aquitano.health.application.ScheduledProviderSyncService
import me.aquitano.health.domain.NotFoundException
import org.koin.ktor.ext.inject
import java.time.Clock
import kotlin.reflect.typeOf

/** Provider discovery, OAuth account, scheduled-sync, and sync-job routes. */
internal fun Route.providerRoutes() {
    val clock by application.inject<Clock>()
    val providerDiscoveryService by application.inject<ProviderDiscoveryService>()
    val providerStatusService by application.inject<ProviderStatusService>()
    val providerWorkflowService by application.inject<ProviderWorkflowService>()
    val scheduledProviderSyncService by application.inject<ScheduledProviderSyncService>()
    val providerSyncJobService by application.inject<ProviderSyncJobService>()

    get("/api/v2/providers") {
        call.respond<ProviderCatalogResponse>(providerDiscoveryService.listProviders())
    }.allowAgentReads().describe {
        operationId = "listProviders"
        tag("Providers")
        summary = "List provider discovery metadata"
        description =
            "Returns provider capabilities, supported data types, and default sync selections for client discovery."
        errorResponses()
    }
    get("/api/v2/providers/status") {
        call.respond<ProviderStatusCatalogResponse>(
            providerStatusService.listProviderStatuses(
                clock.instant(),
            ),
        )
    }.allowAgentReads().describe {
        operationId = "listProviderStatuses"
        tag("Providers")
        summary = "List provider authentication and account status"
        description =
            "Returns provider configuration, OAuth connection state, available accounts, token status, and the next suggested workflow action."
        errorResponses()
    }
    get("/api/v2/providers/{providerCode}") {
        val code = call.providerCode()
        call.respond<ProviderDescriptorResponse>(
            providerDiscoveryService.getProvider(
                code,
            ),
        )
    }.allowAgentReads().describe {
        operationId = "getProvider"
        tag("Providers")
        summary = "Get provider discovery metadata"
        description = "Returns discovery metadata for one provider code."
        providerCodePath()
        errorResponses(notFound = true)
    }
    get("/api/v2/providers/{providerCode}/status") {
        val code = call.providerCode()
        call.respond<ProviderStatusResponse>(
            providerStatusService.getProviderStatus(
                code,
                clock.instant(),
            ),
        )
    }.allowAgentReads().describe {
        operationId = "getProviderStatus"
        tag("Providers")
        summary = "Get provider authentication and account status"
        description =
            "Returns configuration, connection, account, and token status for one provider code."
        providerCodePath()
        errorResponses(notFound = true)
    }
    get("/api/v2/providers/{providerCode}/accounts") {
        val code = call.providerCode()
        call.respond<ProviderAccountListResponse>(
            providerStatusService.listAccounts(
                code,
                clock.instant(),
            ),
        )
    }.allowAgentReads().describe {
        operationId = "listProviderAccounts"
        tag("Providers")
        summary = "List provider OAuth accounts"
        description =
            "Returns lifecycle status for OAuth accounts for one provider without exposing stored token material."
        providerCodePath()
        errorResponses(notFound = true)
    }
    get("/api/v2/providers/{providerCode}/accounts/{providerInstanceId}") {
        val code = call.providerCode()
        val providerInstanceId = call.requiredPathParam("providerInstanceId")
        call.respond<ProviderAccountStatusResponse>(
            providerStatusService.getAccountStatus(
                code,
                providerInstanceId,
                clock.instant(),
            ),
        )
    }.allowAgentReads().describe {
        operationId = "getProviderAccount"
        tag("Providers")
        summary = "Get provider OAuth account status"
        description =
            "Returns lifecycle status for one OAuth account without exposing stored token material."
        providerCodePath()
        errorResponses(notFound = true)
    }
    get("/api/v2/providers/{providerCode}/accounts/{providerInstanceId}/scheduled-sync") {
        val code = call.providerCode()
        val providerInstanceId = call.requiredPathParam("providerInstanceId")
        call.respond<ScheduledSyncConfigResponse>(
            scheduledProviderSyncService.getConfig(
                providerCode = code,
                providerInstanceId = providerInstanceId,
            ),
        )
    }.allowAgentReads().describe {
        operationId = "getScheduledProviderSync"
        tag("Providers")
        summary = "Get scheduled provider sync configuration"
        description =
            "Returns the background sync configuration for one provider account, including cadence, lookback window, selected data types, per-data-type checkpoints, and last success/failure state. Accounts without stored configuration return the disabled defaults."
        providerCodePath()
        errorResponses(notFound = true)
    }
    put("/api/v2/providers/{providerCode}/accounts/{providerInstanceId}/scheduled-sync") {
        val code = call.providerCode()
        val providerInstanceId = call.requiredPathParam("providerInstanceId")
        call.respond<ScheduledSyncConfigResponse>(
            scheduledProviderSyncService.updateConfig(
                providerCode = code,
                providerInstanceId = providerInstanceId,
                request = call.receive<ScheduledSyncConfigUpdateRequest>(),
                now = clock.instant(),
            ),
        )
    }.describe {
        operationId = "updateScheduledProviderSync"
        tag("Providers")
        summary = "Update scheduled provider sync configuration"
        description =
            "Upserts the background sync configuration for one provider account. Omitted fields keep their current (or default) values; enabling the schedule sets the next run to now."
        providerCodePath()
        jsonRequest<ScheduledSyncConfigUpdateRequest>(
            "Scheduled sync configuration fields to update.",
        )
        errorResponses(ownerOnly = true, notFound = true)
    }
    post("/api/v2/providers/{providerCode}/accounts/{providerInstanceId}/scheduled-sync/run") {
        val code = call.providerCode()
        val providerInstanceId = call.requiredPathParam("providerInstanceId")
        call.respond<ScheduledSyncRunResponse>(
            scheduledProviderSyncService.runNow(
                providerCode = code,
                providerInstanceId = providerInstanceId,
                now = clock.instant(),
            ),
        )
    }.describe {
        operationId = "runScheduledProviderSyncNow"
        tag("Providers")
        summary = "Run scheduled provider sync immediately"
        description =
            "Executes the configured scheduled sync for one provider account right away using the stored data types and checkpoints. Returns 409 when scheduled sync is not configured or a run is already in progress."
        providerCodePath()
        errorResponses(ownerOnly = true, notFound = true, conflict = true, upstream = true)
    }
    post("/api/v2/providers/{providerCode}/accounts/{providerInstanceId}/disconnect") {
        val code = call.providerCode()
        val providerInstanceId = call.requiredPathParam("providerInstanceId")
        call.respond<ProviderDisconnectResponse>(
            providerWorkflowService.disconnect(
                code,
                providerInstanceId,
                clock.instant(),
            ),
        )
    }.describe {
        operationId = "disconnectProviderAccount"
        tag("Providers")
        summary = "Disconnect a provider OAuth account locally"
        description =
            "Clears locally stored OAuth token material and marks the provider account disconnected. This does not revoke tokens upstream."
        providerCodePath()
        errorResponses(ownerOnly = true, notFound = true, conflict = true)
    }
    post("/api/v2/providers/{providerCode}/accounts/{providerInstanceId}/reconnect") {
        val code = call.providerCode()
        val providerInstanceId = call.requiredPathParam("providerInstanceId")
        call.respond<ProviderOAuthStartResponse>(
            providerWorkflowService.reconnect(
                code,
                providerInstanceId,
                clock.instant(),
            ),
        )
    }.describe {
        operationId = "reconnectProviderAccount"
        tag("Providers")
        summary = "Start provider OAuth reconnect flow"
        description =
            "Validates an existing local provider account and starts the provider OAuth flow again for re-consent."
        providerCodePath()
        errorResponses(ownerOnly = true, notFound = true)
    }
    get("/api/v2/providers/{providerCode}/oauth/start") {
        val code = call.providerCode()
        call.respond<ProviderOAuthStartResponse>(
            providerWorkflowService.startOAuth(
                code,
                clock.instant(),
            ),
        )
    }.describe {
        operationId = "startProviderOAuth"
        tag("Providers")
        summary = "Start provider OAuth flow"
        description =
            "Creates provider OAuth state and returns the authorization URL clients should open to connect an account. The state expires at the returned `expiresAt` timestamp."
        providerCodePath()
        errorResponses(ownerOnly = true, notFound = true)
    }
    post("/api/v2/providers/{providerCode}/sync-jobs") {
        val code = call.providerCode()
        call.respond<ProviderSyncJobStartResponse>(
            HttpStatusCode.Accepted,
            providerSyncJobService.create(
                providerCode = code,
                request = call.receive<ProviderSyncRequest>(),
                now = clock.instant(),
                idempotencyKey = call.idempotencyKey(),
            ),
        )
    }.describe {
        operationId = "startProviderSyncJob"
        tag("Providers")
        summary = "Start a background provider sync job"
        description =
            "Creates a durable manual provider sync job and returns immediately. The backend processes provider-safe chunks sequentially; clients can poll the job endpoint for progress and final summary after page reloads. Repeating the request with the same Idempotency-Key returns the already-created job instead of starting a new one."
        providerCodePath()
        idempotencyKeyHeader()
        jsonRequest<ProviderSyncRequest>(
            "Omit both timestamps for all Hevy workout changes or seven days of Google Health or Withings data. Explicit ranges are limited to 1095 days. Hevy ranges select update and deletion times.",
            "syncJobRequest" to providerSyncRequestExample(),
        )
        responses {
            HttpStatusCode.Accepted {
                description = "Sync job accepted"
                content {
                    schema = buildSchema(typeOf<ProviderSyncJobStartResponse>())
                }
            }
            commonErrors(ownerOnly = true, notFound = true, conflict = true)
            defaultError()
        }
    }
    get("/api/v2/providers/{providerCode}/sync-jobs/latest") {
        val code = call.providerCode()
        val job =
            providerSyncJobService.latest(code)
                ?: throw NotFoundException("Provider sync job not found")
        call.respond(HttpStatusCode.OK, job)
    }.allowAgentReads().describe {
        operationId = "getLatestProviderSyncJob"
        tag("Providers")
        summary = "Get latest provider sync job"
        description = "Returns the latest manual provider sync job for a provider."
        providerCodePath()
        errorResponses(notFound = true)
    }
    get("/api/v2/providers/{providerCode}/sync-jobs/{jobId}") {
        val code = call.providerCode()
        val jobId = call.requiredPathParam("jobId")
        call.respond(HttpStatusCode.OK, providerSyncJobService.get(code, jobId))
    }.allowAgentReads().describe {
        operationId = "getProviderSyncJob"
        tag("Providers")
        summary = "Get provider sync job progress"
        description =
            "Returns progress counters, the current provider-safe window, and the final sync summary when the background job has finished. `terminal` turns true once the job reached a final status. A job that belongs to another provider returns 404."
        providerCodePath()
        parameters {
            path("jobId") {
                description = "Provider sync job id returned by startProviderSyncJob"
                schema = buildSchema(typeOf<String>())
            }
        }
        errorResponses(notFound = true)
    }
}
