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

    /** The sizes and rates Overdrive adds on a lens whose usual mode reaches [normalMax]; empty when there's nothing to gain. */
    fun offered(modes: List<HighSpeedMode>, normalMax: Int, encoderTakes: (Int, Int, Int) -> Boolean = { _, _, _ -> true }): List<OverdriveSize> =
        modes.filter { (CAMERA_FPS to CAMERA_FPS) in it.ranges }.mapNotNull { mode ->
            val rates = RATES.filter { it > normalMax && encoderTakes(mode.width, mode.height, it) }
            if (rates.isEmpty()) null else OverdriveSize(mode.width, mode.height, rates)
        }

    /** Whether a stream of [fps] at this size runs in the mode: only a rate the usual one hasn't got does, so the rest keep every control. */
    fun runs(offered: List<OverdriveSize>, width: Int, height: Int, fps: Int): Boolean =
        offered.any { it.width == width && it.height == height && fps in it.rates }

    /** The lens as the mode leaves it. What can't be set by hand is then held with Camera2's locks, like on a lens that never could. */
    fun lens(cam: CameraEntry): CameraEntry =
        cam.copy(supportsManualSensor = false, supportsManualWB = false, supportsManualFocus = false)
}

/** Whether Overdrive may run: on by the switch, and not again after the phone failed at it until the switch is turned off and on. */
class OverdriveSwitch(triedAndDied: Boolean = false) {
    // The app went away in the middle of the last try, which counts as the picture stopping
    private var diedBefore = triedAndDied

    @Volatile var on = false
        private set
    /** [Overdrive.REFUSED] or [Overdrive.STOPPED] once it failed; null otherwise. */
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
