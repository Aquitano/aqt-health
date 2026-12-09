package me.aquitano.health.application

import io.github.oshai.kotlinlogging.KotlinLogging
import kotlinx.coroutines.CancellationException
import me.aquitano.health.infrastructure.logging.*
import me.aquitano.health.infrastructure.repositories.PendingDerivedRebuildRepository
import me.aquitano.health.shared.PollingWorker
import me.aquitano.health.shared.Workload
import java.time.Clock
import java.time.Duration
import java.time.Instant
import kotlin.math.min
import kotlin.math.pow

private val sweeperLogger = KotlinLogging.logger {}

object PendingDerivedRebuildPolicy {
    /** Exponential backoff in minutes (1, 2, 4, ...) capped at one hour. */
    fun nextAttemptAfterFailure(
        now: Instant,
        attempts: Int,
    ): Instant {
        val exponent = (attempts - 1).coerceAtLeast(0)
        val minutes = min(60.0, 2.0.pow(exponent)).toLong()
        return now.plus(Duration.ofMinutes(minutes))
    }
}

/**
 * Completes durable derived work after failures, cancellations, and process restarts.
 * Ingestion queues rows in its metric transaction; successful rebuilds acknowledge
 * only the revisions they observed.
 */
class PendingDerivedRebuildSweeper(
    private val repository: PendingDerivedRebuildRepository,
    private val derivedRebuildExecutor: DerivedRebuildExecutor,
    private val clock: Clock,
    pollInterval: Duration = Duration.ofMinutes(1),
    workload: Workload = Workload(clock),
) {
    private val worker =
        PollingWorker(
            logger = sweeperLogger,
            failureEvent = "pending_derived_rebuild_sweep_failed",
            interval = pollInterval,
            workload = workload,
        ) {
            sweep(clock.instant())
        }

    fun start() = worker.start()

    fun stop() = worker.stop()

    /** Returns the number of queued rows successfully rebuilt in this pass. */
    suspend fun sweep(
        now: Instant,
        limit: Int = DEFAULT_SWEEP_LIMIT,
    ): Int {
        val due = repository.due(now, limit)
        if (due.isEmpty()) return 0
        var rebuilt = 0
        due.groupBy { it.affectedDate }.forEach { (date, rows) ->
            val requests =
                rows.map { row ->
                    DerivedRebuildRequest(row.sourceInstanceId, setOf(date))
                }
            try {
                derivedRebuildExecutor.rebuild(requests, clock.instant())
                repository.deleteCompleted(rows)
                rebuilt += rows.size
                sweeperLogger.infoWithContext("pending_derived_rebuild_repaired", "dateCount" to rows.size)
            } catch (exception: Exception) {
                if (exception is CancellationException) throw exception
                repository.markAttemptFailed(
                    records = rows,
                    nextAttemptAt = { attempts -> PendingDerivedRebuildPolicy.nextAttemptAfterFailure(now, attempts) },
                    error = exception.message ?: "Derived rebuild failed",
                    now = now,
                )
                sweeperLogger.warnWithContext(
                    "pending_derived_rebuild_retry_failed",
                    "dateCount" to rows.size,
                    throwable = exception,
                )
            }
        }
        return rebuilt
    }
}

private const val DEFAULT_SWEEP_LIMIT = 200
