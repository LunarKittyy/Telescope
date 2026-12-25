package com.telescope

import java.util.Timer
import java.util.TimerTask

// Looks after the phone's port and announcement. Trouble someone reports is looked at right away, then every [retryMs]
// until [look] finds all of it well. The look every [checkMs] is for trouble nobody reported.
class EndpointWatch(private val retryMs: Long, private val checkMs: Long, private val look: () -> Boolean) {
    private val timer = Timer("session-rebind", true)
    private var stopped = false
    private var next: TimerTask? = null
    private var nextAtMs = 0L
    private var hurriedAtMs: Long? = null

    // Something broke. Breaking again within retryMs waits for the rest of it, so what keeps breaking doesn't keep the phone busy
    @Synchronized
    fun soon() {
        val now = IntervalClock.nowMs()
        val left = hurriedAtMs?.let { it + retryMs - now } ?: 0L
        if (left <= 0) hurriedAtMs = now
        lookIn(left.coerceAtLeast(0))
    }

    // Something changed that may not have worked out
    @Synchronized
    fun later() = lookIn(retryMs)

    @Synchronized
    fun after(ms: Long, run: () -> Unit): TimerTask? = if (stopped) null else task(run).also { timer.schedule(it, ms) }

    @Synchronized
    fun stop() {
        stopped = true
        timer.cancel()
    }

    // The earliest look asked for wins
    private fun lookIn(ms: Long) {
        val at = IntervalClock.nowMs() + ms
        if (stopped || (next != null && nextAtMs <= at)) return
        next?.cancel()
        nextAtMs = at
        next = task(::lookNow).also { timer.schedule(it, ms) }
    }

    private fun lookNow() {
        synchronized(this) { next = null }  // trouble reported during the look gets one of its own
        val well = try { look() } catch (_: Exception) { false }  // a throw would end the timer, and with it every later look
        synchronized(this) { lookIn(if (well) checkMs else retryMs) }
    }

    private fun task(run: () -> Unit) = object : TimerTask() { override fun run() = run() }
}
