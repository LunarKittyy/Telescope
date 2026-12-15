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
                    val prev = smoothedAccel
                    val s = if (prev == null) floatArrayOf(v[0], v[1], v[2])
                    else floatArrayOf(
                        prev[0] + ACCEL_ALPHA * (v[0] - prev[0]),
                        prev[1] + ACCEL_ALPHA * (v[1] - prev[1]),
                        prev[2] + ACCEL_ALPHA * (v[2] - prev[2]),
                    )
                    smoothedAccel = s
                    s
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
        val sensor = mgr.getDefaultSensor(Sensor.TYPE_GRAVITY)
            ?: mgr.getDefaultSensor(Sensor.TYPE_ACCELEROMETER)
            ?: return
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
        private const val ACCEL_ALPHA = 0.25f
    }
}
