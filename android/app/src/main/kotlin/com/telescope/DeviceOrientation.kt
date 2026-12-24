package com.telescope

import kotlin.math.abs
import kotlin.math.atan2

// Quantizes the phone's gravity vector to 0, 90, 180 or 270 degrees clockwise from upright, with hysteresis and flat hold.
class DeviceOrientation(initial: Int = 0) {
    private var current = normalize(initial)
    private var initialized = false

    val degrees: Int get() = current

    // False until a reading has said how the phone is held (a phone that starts lying flat has no answer yet).
    val known: Boolean get() = initialized

    // Feeds a gravity (or smoothed accelerometer) reading in device axes (x right, y up, z out of screen) and returns the held angle.
    fun update(gx: Float, gy: Float, gz: Float): Int {
        if (!gx.isFinite() || !gy.isFinite() || !gz.isFinite()) return current
        val x = gx.toDouble()
        val y = gy.toDouble()
        val z = gz.toDouble()
        val xySq = x * x + y * y
        val zSq = z * z
        if (xySq + zSq < MIN_TOTAL_SQ) return current
        // Lying flat (screen tilted under ~26.6 degrees from horizontal): keep the last held orientation.
        if (xySq * 4.0 < zSq) return current

        val angle = ((Math.toDegrees(atan2(-x, y)) % 360.0) + 360.0) % 360.0
        if (!initialized) {
            initialized = true
            current = snap(angle)
            return current
        }
        val diff = abs(angle - current)
        val dist = minOf(diff, 360.0 - diff)
        if (dist >= SWITCH_THRESHOLD_DEG) {
            current = snap(angle)
        }
        return current
    }

    companion object {
        private const val MIN_TOTAL_SQ = 1e-4
        // 45 degrees to the next quadrant plus 15 degrees of hysteresis so holding near a diagonal doesn't flicker.
        const val SWITCH_THRESHOLD_DEG = 60.0

        fun normalize(degrees: Int): Int = (((degrees / 90) % 4 + 4) % 4) * 90

        private fun snap(angleDeg: Double): Int = (((angleDeg + 45.0) / 90.0).toInt() % 4) * 90
    }
}

// The coarse direction from the motion sensor's raw samples, taken at 5 Hz however fast something else has the sensor running
class CoarseOrientation {
    private val tracker = DeviceOrientation()
    private var smoothedAccel: FloatArray? = null
    private var takenAtMs: Long? = null
    private var reported: Int? = null

    // The new direction to report, or null when this sample changes nothing
    fun feed(v: FloatArray, accelerometer: Boolean, atMs: Long): Int? {
        if (v.size < 3 || takenAtMs?.let { atMs - it < MIN_GAP_MS } == true) return null
        takenAtMs = atMs
        var reading = v
        if (accelerometer) {
            reading = smooth(smoothedAccel, v)
            smoothedAccel = reading
        }
        val deg = tracker.update(reading[0], reading[1], reading[2])
        if (!tracker.known || deg == reported) return null
        reported = deg
        return deg
    }

    companion object {
        private const val MIN_GAP_MS = 180L  // a little under 200, for a sensor that's early
        private const val ACCEL_ALPHA = 0.5f  // a turn shows after 2 readings, and a shake stays inside the hysteresis

        // Android's own stand-in for a missing gravity sensor runs the gyroscope and compass far faster than the 5 readings a second asked for
        internal fun isSoftware(vendor: String?): Boolean = vendor == "AOSP"

        internal fun smooth(before: FloatArray?, now: FloatArray): FloatArray =
            FloatArray(3) { if (before == null) now[it] else before[it] + ACCEL_ALPHA * (now[it] - before[it]) }
    }
}
