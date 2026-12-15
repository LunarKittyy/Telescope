package com.telescope

import kotlin.math.abs
import kotlin.math.exp
import kotlin.math.max
import kotlin.math.min

// The maths behind Preview's guides and level, pure so it's tested without a screen. They follow the desktop's Cinema tools
// (rust/crates/effects/src/cinema_tools.rs and cinema_paint.rs).

enum class Guide { THIRDS, CENTRE, SAFE_AREA }

object GuideGeometry {
    /** Where the picture sits in the view, in pixels. */
    class Box(val left: Float, val top: Float, val right: Float, val bottom: Float) {
        val width get() = right - left
        val height get() = bottom - top
        val centreX get() = (left + right) / 2f
        val centreY get() = (top + bottom) / 2f
    }

    /** What action and title safe areas leave of the picture: the broadcast 90% title safe. */
    const val SAFE_SHARE = 0.9f

    /** The picture's box in a view of [viewW] x [viewH] shown with [t]: the view's rectangle stretched, then turned about its centre. */
    fun pictureBox(viewW: Float, viewH: Float, t: PreviewTransform.Result): Box {
        val sideways = abs(t.rotateDegrees) == 90f
        val w = (if (sideways) t.scaleY * viewH else t.scaleX * viewW)
        val h = (if (sideways) t.scaleX * viewW else t.scaleY * viewH)
        val cx = viewW / 2f
        val cy = viewH / 2f
        return Box(cx - w / 2f, cy - h / 2f, cx + w / 2f, cy + h / 2f)
    }

    /** Line ends (x1, y1, x2, y2 for each) of the chosen guides across [box], on whole pixels plus a half like the desktop's. */
    fun segments(guides: Set<Guide>, box: Box): FloatArray {
        val out = ArrayList<Float>()
        fun line(x1: Float, y1: Float, x2: Float, y2: Float) { out += listOf(x1, y1, x2, y2) }
        fun across(share: Float) {
            val x = Math.rint((box.left + box.width * share).toDouble()).toFloat() + 0.5f
            val y = Math.rint((box.top + box.height * share).toDouble()).toFloat() + 0.5f
            line(x, box.top, x, box.bottom)
            line(box.left, y, box.right, y)
        }
        if (Guide.THIRDS in guides) { across(1f / 3f); across(2f / 3f) }
        if (Guide.CENTRE in guides) across(0.5f)
        if (Guide.SAFE_AREA in guides) {
            val inset = (1f - SAFE_SHARE) / 2f
            val l = box.left + box.width * inset
            val r = box.right - box.width * inset
            val t = box.top + box.height * inset
            val b = box.bottom - box.height * inset
            line(l, t, r, t); line(r, t, r, b); line(r, b, l, b); line(l, b, l, t)
        }
        return out.toFloatArray()
    }
}

object LevelMath {
    const val SNAP = 0.5      // degrees: a tilt smaller than this shows as level
    const val LEAVE = 1.0     // degrees: and it has to tilt more than this to stop showing as level
    const val SMOOTH_S = 0.3  // how quickly the line follows the phone
    const val STALE_S = 1.5   // a reading older than this isn't drawn

    /** [angle] as -180 up to 180. */
    fun wrap(angle: Double): Double = (angle + 180.0).mod(360.0) - 180.0

    /** Half the length of the horizon line, and the distance the fixed marks sit from the centre (cinema_paint::paint_level). */
    fun halfLine(box: GuideGeometry.Box): Float = min(box.width, box.height * 1.6f) * 0.3f

    /** The same for a gauge turned [quarter] degrees: held across, the person's own left and right run along the picture's height. */
    fun halfLine(box: GuideGeometry.Box, quarter: Int): Float =
        if (quarter % 180 == 0) halfLine(box) else min(box.height, box.width * 1.6f) * 0.3f

    /** The quarter turn (0, 90, 180 or 270) nearest a horizon at [onScreen] degrees: how the phone is held, and where the horizon sits on screen when it is level. */
    fun quarter(onScreen: Double): Int = ((Math.rint(onScreen / 90.0).toInt() % 4) + 4) % 4 * 90

    /** The sensor's roll on screen: turned by the sensor (mirrored for a front lens), then by the display. */
    fun onScreen(roll: Double, turn: Double, front: Boolean = false, displayTurn: Double = 0.0): Double =
        wrap((if (front) -(roll + turn) else roll + turn) + displayTurn)

    /** The horizon as the level shows it: [roll] is what's drawn (clockwise degrees, the held phone's own turn included), [deviation] how far from the nearest quarter turn. */
    class Shown(val roll: Double, val deviation: Double, val level: Boolean)
}

// Smooths the sensor's roll so the line stays calm and decides when it counts as level, with a margin either way so it doesn't
// flicker at the edge (LevelFilter on the desktop). Level means near a quarter turn: held across, the horizon in the picture is
// upright, and that is as level as the phone gets.
class LevelFilter(private val smoothS: Double = LevelMath.SMOOTH_S) {
    private var roll: Double? = null
    private var at: Double? = null
    private var level = false

    fun reset() { roll = null; at = null; level = false }

    /** [rollDegrees] is clockwise degrees the horizon is turned in the picture (null: the camera looks straight up or down), [nowS] seconds on any steady clock. */
    fun update(rollDegrees: Double?, nowS: Double): LevelMath.Shown? {
        if (rollDegrees == null || !rollDegrees.isFinite()) { reset(); return null }
        val dt = at?.let { nowS - it }
        // Weighted by the time since the last reading, so a phone sending faster or slower moves it the same
        val a = if (dt != null && dt <= 1.0) 1.0 - exp(-max(dt, 0.0) / smoothS) else 1.0
        val old = roll
        val now = if (old == null || dt == null) rollDegrees else LevelMath.wrap(old + a * LevelMath.wrap(rollDegrees - old))
        roll = now
        at = nowS
        val quarter = Math.rint(now / 90.0) * 90.0
        val deviation = now - quarter
        level = abs(deviation) < if (level) LevelMath.LEAVE else LevelMath.SNAP
        return LevelMath.Shown(quarter + if (level) 0.0 else deviation, if (level) 0.0 else deviation, level)
    }
}

// The reading the level shows from what the sensor feed gives now and then: nothing once it has gone quiet for too long
class LevelTracker(private val filter: LevelFilter = LevelFilter()) {
    private var lastSeq = Long.MIN_VALUE
    private var seenS = 0.0
    private var shown: LevelMath.Shown? = null

    fun reset() { filter.reset(); lastSeq = Long.MIN_VALUE; shown = null }

    /** [seq] is the reading's number (null when the feed has none), [roll] its roll, [nowS] the time. */
    fun poll(seq: Long?, roll: Double?, nowS: Double): LevelMath.Shown? {
        if (seq != null && seq != lastSeq) {
            lastSeq = seq
            seenS = nowS
            shown = filter.update(roll, nowS)
        }
        if (nowS - seenS > LevelMath.STALE_S) { filter.reset(); shown = null }
        return shown
    }
}
