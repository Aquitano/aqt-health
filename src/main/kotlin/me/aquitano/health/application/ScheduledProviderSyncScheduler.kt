package me.aquitano.health.application

import io.github.oshai.kotlinlogging.KotlinLogging
import me.aquitano.health.infrastructure.logging.*
import me.aquitano.health.shared.PollingWorker
import me.aquitano.health.shared.Workload
import java.time.Clock
import java.time.Duration

private val schedulerLogger = KotlinLogging.logger {}

class ScheduledProviderSyncScheduler(
    private val service: ScheduledProviderSyncService,
    private val clock: Clock,
    pollInterval: Duration = Duration.ofMinutes(1),
    workload: Workload = Workload(clock),
) {
    private val worker =
        PollingWorker(
            logger = schedulerLogger,
            failureEvent = "scheduled_provider_sync_tick_failed",
            interval = pollInterval,
            workload = workload,
        ) {
            val processed = service.runDue(clock.instant())
            if (processed > 0) {
                schedulerLogger.infoWithContext(
                    "scheduled_provider_sync_due_processed",
                    "count" to processed,
                )
            }
        }

    fun start() = worker.start()

    fun stop() = worker.stop()
}
