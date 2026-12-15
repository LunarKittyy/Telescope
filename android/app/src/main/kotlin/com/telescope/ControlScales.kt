package com.telescope

import java.util.Locale
import kotlin.math.abs
import kotlin.math.ln
import kotlin.math.roundToInt

/**
 * A ruler's stops in the order they sit left to right, which ones get a long tick, and how a value reads.
 * [key] grows along the ruler (a log for ISO and shutter), so a value between two stops lands between them.
 */
class RulerScale(
    val stops: List<Double>,
    val majors: Set<Int>,
    val format: (Double) -> String,
    private val key: (Double) -> Double,
) {
    val last get() = stops.size - 1

    /** Where [value] sits as a fractional stop index, clamped to the ends. */
    fun position(value: Double): Float {
        if (value.isNaN() || stops.size < 2) return last / 2f
        val k = key(value)
        if (k <= key(stops.first())) return 0f
        if (k >= key(stops.last())) return last.toFloat()
        for (i in 0 until last) {
            val a = key(stops[i])
            val b = key(stops[i + 1])
            if (k <= b) return i + ((k - a) / (b - a)).toFloat()
        }
        return last.toFloat()
    }

    fun valueAt(index: Int): Double = stops[index.coerceIn(0, last)]
}

object ControlScales {
    private val ISO_THIRDS = listOf(25, 32, 40, 50, 64, 80, 100, 125, 160, 200, 250, 320, 400, 500, 640, 800, 1000, 1250,
        1600, 2000, 2500, 3200, 4000, 5000, 6400, 8000, 10000, 12800, 16000, 20000, 25600, 32000, 40000, 51200, 64000,
        80000, 102400)

    // Shutter thirds as photographers write them: fractions below a third of a second, seconds above
    private val SHUTTER_FRACTIONS = listOf(8000, 6400, 5000, 4000, 3200, 2500, 2000, 1600, 1250, 1000, 800, 640, 500, 400,
        320, 250, 200, 160, 125, 100, 80, 60, 50, 40, 30, 25, 20, 15, 13, 10, 8, 6, 5, 4, 3)
    private val SHUTTER_SECONDS = listOf(0.4, 0.5, 0.6, 0.8, 1.0, 1.3, 1.6, 2.0, 2.5, 3.2, 4.0, 5.0, 6.0, 8.0, 10.0, 13.0,
        15.0, 20.0, 25.0, 30.0)
    private val SHUTTER_FULL = setOf(8000, 4000, 2000, 1000, 500, 250, 125, 60, 30, 15, 8, 4, 2)

    private const val FOCUS_STOPS = 60
    private const val WB_STEP = 100.0

    fun of(control: CameraControl, r: ControlReading): RulerScale = when (control) {
        CameraControl.EV -> ev(r)
        CameraControl.ISO -> iso(r)
        CameraControl.SHUTTER -> shutter(r)
        CameraControl.WB -> wb(r)
        CameraControl.FOCUS -> focus(r)
    }

    private fun ev(r: ControlReading): RulerScale {
        val step = if (r.step > 0) r.step else 1.0 / 3
        val n = ((r.max - r.min) / step).roundToInt()
        val stops = (0..n).map { r.min + it * step }
        val majors = stops.indices.filter { abs(stops[it] - stops[it].roundToInt()) < 1e-3 }.toSet()
        return RulerScale(stops, majors, ::formatEv) { it }
    }

    private fun iso(r: ControlReading): RulerScale {
        val stops = within(ISO_THIRDS.map { it.toDouble() }, r)
        val majors = stops.indices.filter { stops[it].toInt() in setOf(25, 50, 100, 200, 400, 800, 1600, 3200, 6400, 12800, 25600, 51200, 102400) }
        return RulerScale(stops, majors.toSet(), ::formatIso) { ln(it) }
    }

    private fun shutter(r: ControlReading): RulerScale {
        val all = SHUTTER_FRACTIONS.map { 1.0 / it } + SHUTTER_SECONDS
        val stops = within(all, r)
        val majors = stops.indices.filter { i ->
            val s = stops[i]
            if (s < 0.35) (1.0 / s).roundToInt() in SHUTTER_FULL else s in setOf(0.5, 1.0, 2.0, 4.0, 8.0, 15.0, 30.0)
        }
        return RulerScale(stops, majors.toSet(), ::formatShutter) { ln(it) }
    }

    private fun wb(r: ControlReading): RulerScale {
        val first = (r.min / WB_STEP).roundToInt()
        val last = (r.max / WB_STEP).roundToInt()
        val stops = (first..last).map { it * WB_STEP }
        val majors = stops.indices.filter { stops[it].roundToInt() % 1000 == 0 }.toSet()
        return RulerScale(stops, majors, ::formatKelvin) { it }
    }

    // Near on the left, infinity on the right; spaced so the far half of the ruler isn't squeezed into a sliver
    private fun focus(r: ControlReading): RulerScale {
        val near = if (r.max > 0) r.max else 10.0
        val stops = (0..FOCUS_STOPS).map { i ->
            val p = 1.0 - i.toDouble() / FOCUS_STOPS
            near * p * p
        }
        return RulerScale(stops, setOf(0, FOCUS_STOPS), ::formatFocus) { -it }
    }

    // The standard stops inside the lens's range, with its own ends when they fall between two
    private fun within(all: List<Double>, r: ControlReading): List<Double> {
        val inside = all.filter { it >= r.min * 0.97 && it <= r.max * 1.03 }
        return if (inside.size >= 2) inside else listOf(r.min, r.max)
    }

    fun formatEv(v: Double): String {
        val tenths = (v * 10).roundToInt()
        if (tenths == 0) return "0"
        val text = trimmed(abs(tenths) / 10.0)
        return (if (tenths > 0) "+" else "-") + text
    }

    fun formatIso(v: Double): String = v.roundToInt().toString()

    fun formatShutter(seconds: Double): String =
        if (seconds < 0.35) "1/${(1.0 / seconds).roundToInt()}" else "${trimmed((seconds * 10).roundToInt() / 10.0)}s"

    fun formatKelvin(v: Double): String = "${((v / 10).roundToInt() * 10)}K"

    fun formatFocus(diopters: Double): String {
        if (diopters <= 0.01) return "∞"
        val m = 1.0 / diopters
        return when {
            m < 1 -> "${trimmed((m * 100).roundToInt() / 100.0)} m"
            m < 10 -> "${trimmed((m * 10).roundToInt() / 10.0)} m"
            else -> "${m.roundToInt()} m"
        }
    }

    /** A zoom ratio as the pill writes it: one decimal below 10, the × only where the caller adds it. */
    fun formatZoom(ratio: Float): String {
        val tenths = (ratio * 10).roundToInt()
        return if (tenths >= 100) (tenths / 10).toString() else trimmed(tenths / 10.0)
    }

    private fun trimmed(v: Double): String {
        val s = String.format(Locale.ROOT, "%.2f", v).trimEnd('0').trimEnd('.')
        return if (s.startsWith(".")) "0$s" else s
    }
}
