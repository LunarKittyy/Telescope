package com.telescope

import android.content.Context
import android.hardware.Sensor
import android.hardware.SensorEvent
import android.hardware.SensorEventListener
import android.hardware.SensorManager
import android.os.Handler
import android.os.HandlerThread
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

// Watches the gravity (or accelerometer) sensor while streaming and reports quantized orientation changes.
class OrientationWatcher(
    context: Context,
    private val onChanged: (Int) -> Unit,
) {
    private val manager = context.getSystemService(Context.SENSOR_SERVICE) as SensorManager?
    private val tracker = DeviceOrientation()
    private val lock = Any()
    private var thread: HandlerThread? = null
    private var activeSensor: Sensor? = null
    private var smoothedAccel: FloatArray? = null
    private var lastReported: Int? = null

    private val listener = object : SensorEventListener {
        override fun onSensorChanged(event: SensorEvent) {
            val next = synchronized(lock) {
                if (activeSensor == null) return
                val v = event.values
                if (v.size < 3) return
                val reading = if (event.sensor.type == Sensor.TYPE_ACCELEROMETER) {
                    smooth(smoothedAccel, v).also { smoothedAccel = it }
                } else {
                    v
                }
                val deg = tracker.update(reading[0], reading[1], reading[2])
                if (!tracker.known || deg == lastReported) return
                lastReported = deg
                deg
            }
            onChanged(next)
        }

        override fun onAccuracyChanged(sensor: Sensor, accuracy: Int) {}
    }

    fun start() {
        val mgr = manager ?: return
        val gravity = mgr.getDefaultSensor(Sensor.TYPE_GRAVITY)
        val accelerometer = mgr.getDefaultSensor(Sensor.TYPE_ACCELEROMETER)
        val sensor = (if (accelerometer != null && gravity != null && isSoftware(gravity.vendor)) accelerometer else gravity ?: accelerometer) ?: return
        synchronized(lock) {
            if (activeSensor != null) return
            val ht = HandlerThread("orientation").also { it.start() }
            thread = ht
            activeSensor = sensor
            mgr.registerListener(listener, sensor, SAMPLE_PERIOD_US, MAX_LATENCY_US, Handler(ht.looper))
        }
    }

    fun stop() {
        val mgr = manager
        val ht: HandlerThread?
        synchronized(lock) {
            val sensor = activeSensor ?: return
            activeSensor = null
            smoothedAccel = null
            ht = thread
            thread = null
            mgr?.unregisterListener(listener, sensor)
        }
        ht?.quitSafely()
    }

    companion object {
        private const val SAMPLE_PERIOD_US = 200_000  // 5 Hz: cheap while streaming
        private const val MAX_LATENCY_US = 200_000
        private const val ACCEL_ALPHA = 0.5f  // a turn shows after 2 readings, and a shake stays inside the hysteresis

        // Android's own stand-in for a missing gravity sensor runs the gyroscope and compass far faster than the 5 readings a second asked for
        internal fun isSoftware(vendor: String?): Boolean = vendor == "AOSP"

        internal fun smooth(before: FloatArray?, now: FloatArray): FloatArray =
            FloatArray(3) { if (before == null) now[it] else before[it] + ACCEL_ALPHA * (now[it] - before[it]) }
    }
}
