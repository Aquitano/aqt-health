package me.aquitano.health.shared

import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import java.time.Clock
import java.time.Instant
import kotlin.time.Duration
import kotlin.time.toKotlinDuration

/**
 * Everything the process must finish before it may exit when idle. Background jobs launched in
 * [scope] and blocks run through [hold] or [holdRequest] each keep it busy until they end. Only a
 * successful request moves the idle clock, so periodic ticks and failed requests cannot keep the
 * process up forever.
 */
class Workload(
    private val clock: Clock,
) {
    private val job = SupervisorJob()
    val scope = CoroutineScope(job + Dispatchers.IO)

    @Volatile
    private var lastRequestAt: Instant = clock.instant()

    suspend fun <T> hold(block: suspend () -> T): T {
        val busy = Job(job)
        try {
            return block()
        } finally {
            busy.complete()
        }
    }

    /** Holds the workload while [request] runs, and moves the idle clock if it returns true for success. */
    suspend fun holdRequest(request: suspend () -> Boolean) {
        hold {
            if (request()) lastRequestAt = clock.instant()
        }
    }

    /** How long nothing has run since process start or the last successful request; null while busy or shutting down. */
    fun idleFor(): Duration? =
        if (!job.isActive || job.children.any()) {
            null
        } else {
            java.time.Duration
                .between(lastRequestAt, clock.instant())
                .toKotlinDuration()
        }
}
