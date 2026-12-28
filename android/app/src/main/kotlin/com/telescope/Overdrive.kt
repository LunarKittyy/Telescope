package com.telescope

/** A size the phone's slow motion mode offers and the frame rate ranges it runs there. */
data class HighSpeedMode(val width: Int, val height: Int, val ranges: List<Pair<Int, Int>>)

/** A size Overdrive can stream and the rates it adds there. */
data class OverdriveSize(val width: Int, val height: Int, val rates: List<Int>)

/**
 * Overdrive: frame rates past a lens's usual ones, through Android's constrained high speed session (the slow motion mode).
 * Android runs auto exposure, white balance, focus and the picture's clean-up itself there. Compensation, the AE, AWB and AF locks,
 * regions, zoom, torch and optical stabilisation go on working.
 */
object Overdrive {
    /** The camera's rate in the mode: every range there reaches at least 120, and a fixed one is what Preview next to the stream needs. */
    const val CAMERA_FPS = 120

    // Every rate 120 halves to evenly, down to the one call apps take
    private val RATES = listOf(60, CAMERA_FPS)

    const val REFUSED = "refused"  // the phone didn't take the session
    const val STOPPED = "stopped"  // it took it and then the picture stopped
    const val SLOW = "slow"  // no more pictures came out than the usual mode gives
    const val PREVIEW = "preview"  // it ran until Preview on the phone had to be in it too

    /** The sizes and rates Overdrive adds on a lens whose usual mode reaches [normalMax]; empty when there's nothing to gain. */
    fun offered(modes: List<HighSpeedMode>, normalMax: Int, encoderTakes: (Int, Int, Int) -> Boolean = { _, _, _ -> true }): List<OverdriveSize> =
        modes.filter { (CAMERA_FPS to CAMERA_FPS) in it.ranges }.mapNotNull { mode ->
            val rates = RATES.filter { it > normalMax && encoderTakes(mode.width, mode.height, it) }
            if (rates.isEmpty()) null else OverdriveSize(mode.width, mode.height, rates)
        }

    /** Whether a stream of [fps] at this size runs in the mode: only a rate the usual one hasn't got does, so the rest keep every control. */
    fun runs(offered: List<OverdriveSize>, width: Int, height: Int, fps: Int): Boolean =
        offered.any { it.width == width && it.height == height && fps in it.rates }

    /** Whether pictures may take the way through a FrameGate: at the mode's full rate a phone may give only its encoder every one of them, and the gate every second. */
    fun takesGate(active: Boolean, fps: Int): Boolean = !active || fps < CAMERA_FPS

    /** The lens as the mode leaves it. What can't be set by hand is then held with Camera2's locks, like on a lens that never could. */
    fun lens(cam: CameraEntry): CameraEntry =
        cam.copy(supportsManualSensor = false, supportsManualWB = false, supportsManualFocus = false)
}

/** Whether the mode gives more than a lens's usual [usualFps] while [fps] are asked of it, from a look every few seconds. */
class OverdriveWatch(private val usualFps: Int, private val fps: Int) {
    enum class Seen { FINE, UNSURE, NOT_THINNED, SLOW, STOPPED }

    private var bad = 0  // looks in a row with too little

    /** [encoded] is how many pictures ever came out and [rate] how many a second lately, 0 when they stopped. */
    fun look(encoded: Long, rate: Double): Seen {
        if (encoded == 0L) return Seen.STOPPED
        if (rate > fps * 1.25) return Seen.NOT_THINNED
        if (rate > usualFps * 1.1) { bad = 0; return Seen.FINE }
        // Once can be a hiccup
        if (++bad < 2) return Seen.UNSURE
        return if (rate == 0.0) Seen.STOPPED else Seen.SLOW
    }

    fun skip(): Seen { bad = 0; return Seen.UNSURE }
}

/** Keeps Overdrive off for a while after it got the phone too hot, or it would heat up, stop and start over all the time. */
class OverdriveRest {
    private var hot = false
    private var until = 0L

    /** Takes in whether the phone is too hot. Returns how long to rest from now, once it cooled down. */
    fun heat(running: Boolean, tooHot: Boolean, nowMs: Long): Long? {
        if (tooHot) { hot = hot || running; return null }
        if (!hot) return null
        hot = false
        until = nowMs + REST_MS
        return REST_MS
    }

    fun resting(nowMs: Long): Boolean = hot || nowMs < until

    /** Turned off and on by hand: tried right away. */
    fun clear() { hot = false; until = 0 }

    companion object {
        const val REST_MS = 5 * 60_000L
    }
}

/** Whether Overdrive may run: on by the switch, and not again after the phone failed at it until the switch is turned off and on. */
class OverdriveSwitch(triedAndDied: Boolean = false) {
    // The app went away in the middle of the last try, which counts as the picture stopping
    private var diedBefore = triedAndDied

    @Volatile var on = false
        private set
    /** One of [Overdrive]'s codes once it failed; null otherwise. */
    @Volatile var error: String? = null
        private set

    val allowed: Boolean get() = on && error == null

    /** True when this changed the switch. */
    @Synchronized
    fun set(value: Boolean): Boolean {
        if (value == on) return false
        on = value
        error = if (value && diedBefore) Overdrive.STOPPED else null
        diedBefore = false
        return true
    }

    @Synchronized
    fun failed(code: String) {
        if (on && error == null) error = code
    }
}
