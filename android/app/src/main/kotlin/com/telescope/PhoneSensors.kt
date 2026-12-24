package com.telescope

import android.content.Context
import android.hardware.Sensor
import android.hardware.SensorEvent
import android.hardware.SensorEventListener
import android.hardware.SensorManager
import android.os.Handler
import android.os.HandlerThread
import kotlin.math.sqrt

// The phone's motion and light sensors, for /v1/sensors, Preview's level and the stream's coarse direction. A sensor is only on
// while one of them needs it, at 5 Hz for the direction alone, and its events arrive on a thread of their own.
class PhoneSensors(context: Context, private val lens: () -> Lens?) : SensorFeed {
    // The streaming camera, for turning gravity into the picture's roll and pitch.
    data class Lens(val id: String, val facing: String, val sensorOrientation: Int)

    private val manager = context.getSystemService(Context.SENSOR_SERVICE) as SensorManager?
    private val lock = Any()
    private val use = SensorUse(::tune, ::tune)
    private val periods = mutableMapOf<Int, Int>()  // type: the period it's registered at
    private var coarse: CoarseOrientation? = null
    private var onDirection: (Int) -> Unit = {}
    private val readings = mutableMapOf<Int, SensorValue>()
    private var seq = 0L
    private var thread: HandlerThread? = null
    private var smoothedAccel: FloatArray? = null  // orientation from the accelerometer, on a phone without gravity

    private val listener = object : SensorEventListener {
        override fun onSensorChanged(event: SensorEvent) {
            val type = event.sensor.type
            var values = event.values.copyOf()
            if (type == Sensor.TYPE_GAME_ROTATION_VECTOR) values = quaternion(values)
            val turned = synchronized(lock) {
                if (type == directionType) coarse?.feed(values, type == Sensor.TYPE_ACCELEROMETER, event.timestamp / 1_000_000L) else null
            }
            turned?.let(onDirection)
            synchronized(lock) {
                if (!use.inUse(type)) return  // one last event after it was let go
                if (type == Sensor.TYPE_ACCELEROMETER) {
                    val prev = smoothedAccel
                    smoothedAccel = if (prev == null) values.copyOf() else FloatArray(3) { prev[it] + 0.25f * (values[it] - prev[it]) }
                }
                readings[type] = SensorValue(++seq, values)
            }
        }

        override fun onAccuracyChanged(sensor: Sensor, accuracy: Int) {}
    }

    private fun has(type: Int): Boolean = manager?.getDefaultSensor(type) != null

    // Gravity, or the accelerometer on a phone without it or with only a costly stand-in
    private val directionType: Int by lazy {
        val gravity = manager?.getDefaultSensor(Sensor.TYPE_GRAVITY)
        if (gravity == null || CoarseOrientation.isSoftware(gravity.vendor) && has(Sensor.TYPE_ACCELEROMETER)) Sensor.TYPE_ACCELEROMETER else Sensor.TYPE_GRAVITY
    }

    // Reports how the phone is held, in quarter turns, until stopAll(); asking again starts over
    fun watchDirection(onChanged: (Int) -> Unit) {
        synchronized(lock) {
            onDirection = onChanged
            coarse = CoarseOrientation()
            tune(directionType)
        }
    }

    override fun available(): List<String> = SensorKinds.ALL.filter(::offered)

    // Orientation only while the streaming camera is one of the phone's own: an external one's mounting isn't known
    private fun offered(kind: String): Boolean = needs(kind).isNotEmpty() &&
        (kind != SensorKinds.ORIENTATION || lens()?.facing.let { it == LensLabel.BACK || it == LensLabel.FRONT })

    // The sensor types a kind runs on here, empty when this phone doesn't have it.
    private fun needs(kind: String): List<Int> = kindTypes[kind].orEmpty()

    private val kindTypes: Map<String, List<Int>> by lazy { SensorKinds.ALL.associateWith(::lookUp) }

    private fun lookUp(kind: String): List<Int> {
        val type = when (kind) {
            SensorKinds.ORIENTATION -> if (has(Sensor.TYPE_GRAVITY)) Sensor.TYPE_GRAVITY else Sensor.TYPE_ACCELEROMETER
            SensorKinds.ACCELEROMETER -> Sensor.TYPE_ACCELEROMETER
            SensorKinds.GYROSCOPE -> Sensor.TYPE_GYROSCOPE
            SensorKinds.MAGNETOMETER -> Sensor.TYPE_MAGNETIC_FIELD
            SensorKinds.GRAVITY -> Sensor.TYPE_GRAVITY
            SensorKinds.ROTATION -> Sensor.TYPE_GAME_ROTATION_VECTOR
            SensorKinds.LIGHT -> Sensor.TYPE_LIGHT
            else -> return emptyList()
        }
        return if (has(type)) listOf(type) else emptyList()
    }

    override fun start(kinds: Set<String>): SensorHandle {
        val started = kinds.filter(::offered).toSet()
        synchronized(lock) { return SensorHandle(started, use.add(started.flatMap(::needs))) }
    }

    override fun stop(handle: SensorHandle) {
        synchronized(lock) { forget(use.remove(handle.kinds.flatMap(::needs), handle.generation)) }
    }

    // The stream ended: every sensor off, whatever a desktop's connection still has to say about it
    fun stopAll() {
        synchronized(lock) {
            coarse = null
            forget(use.removeAll())
            tune(directionType)
        }
    }

    private fun forget(types: List<Int>) {
        for (type in types) {
            readings.remove(type)
            if (type == Sensor.TYPE_ACCELEROMETER) smoothedAccel = null
        }
    }

    // Puts a sensor on at the rate it's wanted at now, or off; the thread goes with the last one
    private fun tune(type: Int) {
        val wanted = when {
            use.inUse(type) -> if (type == Sensor.TYPE_LIGHT) LIGHT_US else MOTION_US
            coarse != null && type == directionType -> COARSE_US
            else -> null
        }
        if (wanted == periods[type]) return
        val sensor = manager?.getDefaultSensor(type) ?: return
        if (periods.remove(type) != null) manager.unregisterListener(listener, sensor)
        if (wanted != null) {
            val looper = (thread ?: HandlerThread("sensors").also { it.start(); thread = it }).looper
            // Batched where the phone can: events may wait a little and come together, which lets the chip sleep between
            val latency = when (wanted) { LIGHT_US -> LIGHT_LATENCY_US; COARSE_US -> COARSE_US; else -> MOTION_LATENCY_US }
            manager.registerListener(listener, sensor, wanted, latency, Handler(looper))
            periods[type] = wanted
        } else if (periods.isEmpty()) {
            thread?.quitSafely()
            thread = null
        }
    }

    override fun latest(): Map<String, SensorValue> = synchronized(lock) {
        val out = mutableMapOf<String, SensorValue>()
        for (kind in SensorKinds.ALL) {
            val type = needs(kind).firstOrNull() ?: continue
            val value = readings[type] ?: continue
            if (kind == SensorKinds.ORIENTATION) {
                val camera = lens() ?: continue
                val up = if (type == Sensor.TYPE_ACCELEROMETER) smoothedAccel ?: continue else value.values
                val tilt = PictureOrientation.of(up, camera.facing, camera.sensorOrientation) ?: continue
                out[kind] = SensorValue(value.seq, floatArrayOf(tilt.roll ?: Float.NaN, tilt.pitch), camera.id)
            } else {
                out[kind] = value
            }
        }
        out
    }

    companion object {
        const val MOTION_US = 33_333   // about 30 a second
        const val COARSE_US = 200_000  // 5 a second, cheap while streaming
        const val LIGHT_US = 500_000   // light only reports changes anyway; the stream sends it twice a second at most
        const val MOTION_LATENCY_US = 100_000  // a tenth of a second late at most, which the desktop's smoothing hides
        const val LIGHT_LATENCY_US = 1_000_000

        // Some phones leave the game rotation vector's w out; it's the one that makes the quaternion unit length
        fun quaternion(v: FloatArray): FloatArray {
            if (v.size >= 4) return floatArrayOf(v[0], v[1], v[2], v[3])
            val x = v.getOrElse(0) { 0f }
            val y = v.getOrElse(1) { 0f }
            val z = v.getOrElse(2) { 0f }
            return floatArrayOf(x, y, z, sqrt(maxOf(0f, 1f - x * x - y * y - z * z)))
        }
    }
}
