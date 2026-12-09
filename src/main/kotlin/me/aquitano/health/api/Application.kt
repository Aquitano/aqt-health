package me.aquitano.health.api

import io.github.oshai.kotlinlogging.KotlinLogging
import io.ktor.events.EventDefinition
import io.ktor.server.application.*
import io.ktor.server.netty.EngineMain
import io.ktor.server.request.path
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import me.aquitano.external.google.GeneratedGoogleHealthClient
import me.aquitano.external.google.GoogleHealthProvider
import me.aquitano.external.withings.WithingsProvider
import me.aquitano.health.application.*
import me.aquitano.health.di.adminReplayModule
import me.aquitano.health.di.coreModule
import me.aquitano.health.di.ingestionModule
import me.aquitano.health.di.metricsReadModule
import me.aquitano.health.di.providersModule
import me.aquitano.health.infrastructure.config.AppConfig
import me.aquitano.health.infrastructure.config.IdleExitConfig
import me.aquitano.health.infrastructure.config.toAppConfig
import me.aquitano.health.infrastructure.database.DatabaseFactory
import me.aquitano.health.infrastructure.logging.*
import me.aquitano.health.infrastructure.repositories.SupportRepository
import me.aquitano.health.infrastructure.security.ApiKeyHasher
import me.aquitano.health.shared.Workload
import org.koin.ktor.ext.get
import org.koin.ktor.ext.inject
import org.koin.ktor.plugin.Koin
import org.koin.logger.slf4jLogger
import java.time.Clock
import java.util.concurrent.CountDownLatch
import kotlin.system.exitProcess
import kotlin.time.Duration
import kotlin.time.Duration.Companion.seconds

private val logger = KotlinLogging.logger("me.aquitano.health.api.Application")

/** Raised once when the idle exit window passes with nothing running. */
val IdleExitReached = EventDefinition<Application>()

/**
 * Owns the process lifecycle so an idle exit stops the engine with zero grace. With
 * `start(wait = true)`, Netty runs its own stop with the configured grace as soon as the listener
 * closes, and that stop can set the quiet period first.
 */
fun main(args: Array<String>) {
    val server = EngineMain.createServer(args)
    val idle = CountDownLatch(1)
    server.monitor.subscribe(IdleExitReached) { idle.countDown() }
    server.start(wait = false)
    idle.await()
    server.stop(gracePeriodMillis = 0, timeoutMillis = server.engineConfig.shutdownTimeout)
    exitProcess(0)
}

fun Application.module() {
    configureObservability()
    healthApi(environment.config.toAppConfig())
}

/** Wires the whole app from [appConfig]; tests call it with a config the parser would reject. */
fun Application.healthApi(appConfig: AppConfig) {
    logger.info { "app_starting" }

    val databaseFactory = DatabaseFactory()
    val database = databaseFactory.initialize(appConfig.database)

    monitor.subscribe(ApplicationStopped) {
        databaseFactory.close()
    }

    install(Koin) {
        slf4jLogger()
        modules(
            coreModule(database, appConfig),
            ingestionModule(),
            metricsReadModule(),
            providersModule(appConfig),
            adminReplayModule(),
        )
    }

    val googleHealthProvider by inject<GoogleHealthProvider>()
    val withingsProvider by inject<WithingsProvider>()
    logger.infoWithContext(
        "app_configured",
        "googleHealthConfigured" to googleHealthProvider.isConfigured(),
        "withingsConfigured" to withingsProvider.isConfigured(),
    )

    val httpClient by inject<io.ktor.client.HttpClient>()
    val clock by inject<Clock>()
    monitor.subscribe(ApplicationStopping) {
        httpClient.close()
    }

    // Holds one Google Health transport across syncs. Its ApplicationStopping handler is
    // registered after the sync producers below so the transport is released last: handlers run in
    // registration order, and closing it first would fail syncs that are still winding down.
    val googleHealthClient by inject<GeneratedGoogleHealthClient>()

    // Start the scheduled sync background job
    val scheduler by inject<ScheduledProviderSyncScheduler>()
    scheduler.start()
    monitor.subscribe(ApplicationStopping) {
        scheduler.stop()
    }

    // Retry derived rebuilds that failed after their ingestion batch committed
    val pendingDerivedRebuildSweeper by inject<PendingDerivedRebuildSweeper>()
    pendingDerivedRebuildSweeper.start()
    monitor.subscribe(ApplicationStopping) {
        pendingDerivedRebuildSweeper.stop()
    }

    val providerSyncJobService by inject<ProviderSyncJobService>()
    providerSyncJobService.start(clock.instant())
    monitor.subscribe(ApplicationStopping) {
        providerSyncJobService.stop()
    }

    val replayService by inject<ReplayService>()
    replayService.start(clock.instant())
    monitor.subscribe(ApplicationStopping) {
        replayService.stop()
    }

    monitor.subscribe(ApplicationStopping) {
        googleHealthClient.close()
    }

    // Re-upsert metric_catalog and provider_ranks from the Kotlin registry
    val metricCatalogBootstrap by inject<MetricCatalogBootstrap>()
    metricCatalogBootstrap.run()

    // Bootstrap the API client (creates a default API key if none exists)
    val bootstrapService by inject<ApiClientBootstrapService>()
    bootstrapService.bootstrap()

    val supportRepository by inject<SupportRepository>()
    val apiKeyHasher by inject<ApiKeyHasher>()

    appConfig.idleExit?.let { idleExit ->
        exitWhenIdle(idleExit, workload = get())
    }

    configureHttp()
    configureAuthentication(
        supportRepository = supportRepository,
        apiKeyHasher = apiKeyHasher,
        clock = clock,
    )
    configureRoutes(appConfig = appConfig)
}

/**
 * Raises [IdleExitReached] once nothing has run for [IdleExitConfig.after]. Every request except
 * the health probe holds the workload while it runs; the Docker healthcheck and the systemd
 * readiness gate poll health, and counting them would keep the process up. Only a response below
 * 400 moves the idle clock, so scanners' 401s and 404s cannot keep it up either.
 */
private fun Application.exitWhenIdle(
    idleExit: IdleExitConfig,
    workload: Workload,
) {
    intercept(ApplicationCallPipeline.Setup) {
        if (call.request.path() == HEALTH_PATH) return@intercept
        workload.holdRequest {
            proceed()
            call.response.status()?.let { it.value < 400 } == true
        }
    }
    val checkEvery = minOf(idleExit.after / 4, 5.seconds)
    launch {
        while ((workload.idleFor() ?: Duration.ZERO) < idleExit.after) {
            delay(checkEvery)
        }
        logger.infoWithContext("idle_exit", "after" to idleExit.after.toString())
        monitor.raise(IdleExitReached, this@exitWhenIdle)
    }
}
