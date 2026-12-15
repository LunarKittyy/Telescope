package com.telescope

// What one frame was exposed with: the sensor's sensitivity, the shutter, and the post-RAW boost in percent (100 = none)
data class HeldExposure(val iso: Int, val shutterNs: Long, val boostPercent: Int = 100) {
    // The sensitivity the picture really got: AE splits it between the sensor and the boost
    val effectiveIso: Int get() = (iso.toLong() * boostPercent.coerceAtLeast(100) / 100).coerceAtMost(Int.MAX_VALUE.toLong()).toInt()
}

// How a step of the handoff ended: still waiting, the manual exposure is in, or it gave up and AE stays locked
enum class AeEnd { NONE, SETTLED, GAVE_UP }

// Turning auto exposure off without a jump: lock AE, wait for a frame that says it is locked, then take the exposure from that one frame.
// After TIMEOUT_MS with no locked frame it gives up: an unlocked frame is still moving, so the AE lock simply stays on (Hold). Safe from any thread.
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

    // One frame: a locked one with its exposure runs settle; anything else past the deadline runs giveUp
    fun onFrame(nowMs: Long, lockedByRequest: Boolean, frame: HeldExposure?, settle: (HeldExposure) -> Unit, giveUp: () -> Unit): AeEnd = synchronized(lock) {
        if (!active) return AeEnd.NONE
        if (lockedByRequest && frame != null) {
            active = false
            settle(frame)
            return AeEnd.SETTLED
        }
        if (nowMs - startedMs < timeoutMs) return AeEnd.NONE
        active = false
        giveUp()
        AeEnd.GAVE_UP
    }

    // The timer of wait id fired with no locked frame: giveUp runs, if it was still this wait
    fun onTimeout(id: Int, giveUp: () -> Unit): AeEnd = synchronized(lock) {
        if (!active || id != generation) return AeEnd.NONE
        active = false
        giveUp()
        AeEnd.GAVE_UP
    }

    companion object {
        const val TIMEOUT_MS = 500L
    }
}
