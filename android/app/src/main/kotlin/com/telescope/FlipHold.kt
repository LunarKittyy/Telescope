package com.telescope

// Hold-to-flip state machine: fills a ring over [holdMs] before firing, drains on early release, or flips on tap when hold is off.
internal class FlipHold(
    private val clock: () -> Long,
    val holdMs: Long = HOLD_MS,
    val drainMs: Long = DRAIN_MS,
    val minDrainMs: Long = MIN_DRAIN_MS,
) {
    enum class Phase { IDLE, HOLDING, DRAINING, FIRED }

    var phase: Phase = Phase.IDLE
        private set

    // 0..1 ring fill while holding or draining.
    var progress: Float = 0f
        private set

    private var holdRequired = true
    private var startedAt = 0L
    private var drainStart = 0L
    private var drainFrom = 0f
    private var drainLen = 0L
    private var tapArmed = false

    // True while a finger is down charging a hold and the bubble should stay swollen.
    val holding: Boolean get() = phase == Phase.HOLDING

    // True while frames need to keep ticking (charging or draining).
    val active: Boolean get() = phase == Phase.HOLDING || phase == Phase.DRAINING

    // Starts a hold when [requireHold] is true, or arms a single-tap flip when false.
    fun down(requireHold: Boolean) {
        holdRequired = requireHold
        val now = clock()
        if (!requireHold) {
            phase = Phase.IDLE
            progress = 0f
            tapArmed = true
            return
        }
        tapArmed = false
        startedAt = now
        phase = Phase.HOLDING
        progress = 0f
    }

    // Advances the ring to the clock's current time; returns true once when a full hold completes.
    fun step(): Boolean {
        val now = clock()
        return when (phase) {
            Phase.HOLDING -> {
                val elapsed = (now - startedAt).coerceAtLeast(0L)
                if (elapsed >= holdMs) {
                    progress = 1f
                    phase = Phase.FIRED
                    true
                } else {
                    progress = elapsed.toFloat() / holdMs
                    false
                }
            }
            Phase.DRAINING -> {
                val elapsed = (now - drainStart).coerceAtLeast(0L)
                if (drainLen <= 0L || elapsed >= drainLen) {
                    progress = 0f
                    phase = Phase.IDLE
                } else {
                    progress = drainFrom * (1f - elapsed.toFloat() / drainLen)
                }
                false
            }
            Phase.IDLE, Phase.FIRED -> false
        }
    }

    // Finishes a touch lifted inside the button; returns true when hold is off or the hold just reached [holdMs].
    fun up(): Boolean {
        if (!holdRequired) {
            val fire = tapArmed
            tapArmed = false
            return fire
        }
        if (phase == Phase.HOLDING) {
            if (step()) {
                phase = Phase.IDLE
                progress = 0f
                return true
            }
            startDrain(hint = true)
            return false
        }
        if (phase == Phase.FIRED) {
            phase = Phase.IDLE
            progress = 0f
        }
        return false
    }

    // Aborts a touch that left the button or was cancelled; never flips.
    fun cancel() {
        tapArmed = false
        if (phase == Phase.HOLDING) {
            val elapsed = (clock() - startedAt).coerceAtLeast(0L)
            progress = (elapsed.toFloat() / holdMs).coerceIn(0f, 1f)
            startDrain(hint = false)
        } else if (phase == Phase.FIRED) {
            phase = Phase.IDLE
            progress = 0f
        }
    }

    // Clears any in-flight gesture without draining (e.g. view detached or hidden).
    fun reset() {
        tapArmed = false
        phase = Phase.IDLE
        progress = 0f
    }

    private fun startDrain(hint: Boolean) {
        val from = if (hint) maxOf(progress, MIN_HINT) else progress
        if (from <= 0f) {
            phase = Phase.IDLE
            progress = 0f
            return
        }
        drainFrom = from
        drainStart = clock()
        drainLen = maxOf(minDrainMs, (from * drainMs).toLong())
        progress = from
        phase = Phase.DRAINING
    }

    companion object {
        const val HOLD_MS = 1000L
        const val DRAIN_MS = 260L
        const val MIN_DRAIN_MS = 180L
        const val MIN_HINT = 0.08f
    }
}
