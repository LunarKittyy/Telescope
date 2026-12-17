package com.telescope

import kotlin.math.abs
import kotlin.math.atan2
import kotlin.math.sqrt

// Which way the phone is held, from gravity: Preview stays portrait and only turns its icons and text to match
object UiRotation {
    // How far past the halfway line between two ways of holding it the phone has to go before the UI turns
    const val HYSTERESIS_DEG = 20f
    // Below this share of gravity in the screen's plane the phone is lying flat and keeps the last answer
    private const val FLAT = 0.42f

    /**
     * The way the phone is held, in degrees turned anticlockwise from upright (0, 90, 180, 270), from accelerometer
     * values in the phone's axes. Keeps [current] while lying flat or near a boundary.
     */
    fun next(current: Int, ax: Float, ay: Float, az: Float): Int {
        val total = sqrt(ax * ax + ay * ay + az * az)
        val inPlane = sqrt(ax * ax + ay * ay)
        if (total < 1e-3f || inPlane / total < FLAT) return current
        val tilt = Math.toDegrees(atan2(ax, ay).toDouble()).toFloat()
        if (abs(difference(tilt, current.toFloat())) <= 45f + HYSTERESIS_DEG) return current
        return (((Math.round(tilt / 90f) * 90) % 360) + 360) % 360
    }

    /** How far the icons turn on screen (clockwise positive) for [orientation]; upside down keeps [previous]. */
    fun uiAngle(orientation: Int, previous: Int): Int = when (orientation) {
        0 -> 0
        90 -> 90
        270 -> -90
        else -> previous
    }

    // The signed shortest turn from b to a in degrees, within half a circle either way
    private fun difference(a: Float, b: Float): Float {
        var d = (a - b) % 360f
        if (d > 180f) d -= 360f
        if (d < -180f) d += 360f
        return d
    }
}

// Where the hand-dependent pieces go. Portrait follows the Hand setting; landscape follows the way the phone turned.
object HandLayout {
    /** The ruler's A button at the screen's left (true) or right (false); the dial takes the other side. */
    fun autoAtStart(hand: PreviewOptions.Hand, uiAngle: Int): Boolean = when (uiAngle) {
        90 -> false   // the screen's right edge is the top now
        -90 -> true
        else -> hand == PreviewOptions.Hand.RIGHT
    }

    /** The cog in the screen's top right (true) or top left (false). */
    fun cogAtEnd(hand: PreviewOptions.Hand, uiAngle: Int): Boolean = when (uiAngle) {
        90 -> true
        -90 -> false
        else -> hand == PreviewOptions.Hand.RIGHT
    }

    /** The cog panel grows from its own top right corner (true) or top left; it turns with the icons. */
    fun panelFromEnd(hand: PreviewOptions.Hand, uiAngle: Int): Boolean = when (uiAngle) {
        90 -> false
        -90 -> true
        else -> hand == PreviewOptions.Hand.RIGHT
    }

    /** Rulers run high values towards whichever screen edge is up for the person holding it. */
    fun rulerReversed(uiAngle: Int): Boolean = uiAngle == -90

    // The flip button sits at the pill's left in right-hand portrait, mirrored for left-hand, and above the pill in landscape.
    fun flipAtStart(hand: PreviewOptions.Hand, uiAngle: Int): Boolean = autoAtStart(hand, uiAngle)
}
