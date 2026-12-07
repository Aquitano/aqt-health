package me.aquitano.health.api

import io.ktor.client.request.*
import io.ktor.http.*
import io.ktor.server.config.*
import io.ktor.server.testing.*
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.delay
import kotlinx.coroutines.withTimeout
import kotlinx.serialization.json.jsonPrimitive
import me.aquitano.health.application.HealthProviderRegistry
import me.aquitano.health.infrastructure.config.IdleExitConfig
import me.aquitano.health.infrastructure.config.toAppConfig
import me.aquitano.health.test.BlockingProvider
import me.aquitano.health.test.PostgresIntegrationTest
import me.aquitano.health.test.PostgresTestDatabase
import me.aquitano.health.test.TEST_API_KEY
import me.aquitano.health.test.authorized
import me.aquitano.health.test.jsonBody
import me.aquitano.health.test.queryString
import org.koin.dsl.module
import org.koin.ktor.plugin.KoinApplicationStarted
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.time.Duration.Companion.seconds

class IdleExitTest : PostgresIntegrationTest() {
    private val idleExit = IdleExitConfig(after = 1.seconds)
    private val provider = BlockingProvider()
    private val database = PostgresTestDatabase.config()

    @Test
    fun anAbandonedSyncJobKeepsTheProcessUpUntilItFinishes() =
        testApplication {
            val exited = idleExitingApplication()

            val start =
                client.post("/api/v2/providers/${provider.providerCode}/sync-jobs") {
                    authorized()
                    contentType(ContentType.Application.Json)
                    setBody("""{"from":"2026-05-01T00:00:00Z","to":"2026-05-02T00:00:00Z","dataTypes":["steps"]}""")
                }
            assertEquals(HttpStatusCode.Accepted, start.status)
            val jobId = start.jsonBody()["jobId"]!!.jsonPrimitive.content
            provider.started.await()

            delay(idleExit.after * 4)
            assertFalse(exited.isCompleted, "a running sync job must keep the process up")

            provider.release.complete(Unit)
            withTimeout(5.seconds) { exited.await() }
            assertEquals("processed", database.queryString("SELECT status FROM provider_sync_jobs WHERE id = '$jobId'"))
            assertEquals("0", database.queryString("SELECT restart_count FROM provider_sync_jobs WHERE id = '$jobId'"))
        }

    @Test
    fun onlySuccessfulRequestsKeepTheProcessUp() =
        testApplication {
            val exited = idleExitingApplication()

            repeat(30) {
                assertEquals(HttpStatusCode.OK, client.get("/api/v2/providers") { authorized() }.status)
                delay(100)
            }
            assertFalse(exited.isCompleted, "successful requests must keep the process up")

            withTimeout(idleExit.after * 5) {
                while (!exited.isCompleted) {
                    assertEquals(HttpStatusCode.Unauthorized, client.get("/api/v2/providers").status)
                    delay(100)
                }
            }
        }

    private fun ApplicationTestBuilder.idleExitingApplication(): CompletableDeferred<Unit> {
        val exited = CompletableDeferred<Unit>()
        environment {
            config =
                MapApplicationConfig(
                    *PostgresTestDatabase.ktorConfigEntries(database),
                    "aqtHealth.auth.bootstrapClientName" to "test-client",
                    "aqtHealth.auth.bootstrapApiKey" to TEST_API_KEY,
                )
        }
        application {
            monitor.subscribe(KoinApplicationStarted) { koinApplication ->
                koinApplication.koin.loadModules(listOf(module { single { HealthProviderRegistry(listOf(provider)) } }))
            }
            monitor.subscribe(IdleExitReached) { exited.complete(Unit) }
            healthApi(environment.config.toAppConfig().copy(idleExit = idleExit))
        }
        return exited
    }
}
