package com.telescope

// Turning auto exposure off without a jump: lock AE, wait for a frame that says it is locked, then take ISO and shutter from that one frame.
// After TIMEOUT_MS it takes the current frame's pair instead. All calls are safe from any thread.
class AeHandoff(private val timeoutMs: Long = TIMEOUT_MS) {
    private val lock = Any()
    private var startedMs = 0L
    private var generation = 0
    private var active = false

    // The camera thread asks this for every request it builds: true means AE_LOCK goes on
    val waiting: Boolean get() = synchronized(lock) { active }

    // Starts a wait and returns its id for onTimeout; null if one is already running
    fun begin(nowMs: Long): Int? = synchronized(lock) {
        if (active) return null
        active = true
        startedMs = nowMs
        ++generation
    }

    // Someone else changed the exposure: ends any wait, and change runs in the same step so a frame can't settle in between
    fun <T> override(change: () -> T): T = synchronized(lock) {
        active = false
        change()
    }

    // One frame. True when this ended the wait: settle ran with the pair to keep (or, with no pair to take, the wait just ended)
    fun onFrame(nowMs: Long, lockedByRequest: Boolean, iso: Int?, shutterNs: Long?, settle: (Int, Long) -> Unit): Boolean = synchronized(lock) {
        if (!active || iso == null || shutterNs == null) return false
        if (!lockedByRequest && nowMs - startedMs < timeoutMs) return false
        active = false
        settle(iso, shutterNs)
        true
    }

    // The timer of wait id fired: the current frame's pair (null when none yet) ends it. True if it was still this wait
    fun onTimeout(id: Int, iso: Int?, shutterNs: Long?, settle: (Int, Long) -> Unit): Boolean = synchronized(lock) {
        if (!active || id != generation) return false
        active = false
        if (iso != null && shutterNs != null) settle(iso, shutterNs)
        true
    }

    companion object {
        const val TIMEOUT_MS = 500L
    }
}
