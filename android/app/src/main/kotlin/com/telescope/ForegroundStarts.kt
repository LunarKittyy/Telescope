package com.telescope

import java.util.concurrent.atomic.AtomicInteger

// A foreground service's starts that haven't reached the foreground yet: Android ends an app that stops the service before that
class ForegroundStarts {
    private val pending = AtomicInteger()

    fun start(service: () -> Unit) {
        pending.incrementAndGet()
        try { service() } catch (e: Exception) { pending.decrementAndGet(); throw e }
    }

    // For every start, whether the service got to the foreground or not. One no longer wanted ends itself with stopSelf(startId)
    fun arrived() { pending.decrementAndGet() }

    fun stop(service: () -> Unit) { if (pending.get() == 0) service() }
}
