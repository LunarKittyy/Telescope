package com.telescope

import android.graphics.Color
import android.os.SystemClock
import java.util.concurrent.atomic.AtomicInteger

// Tries the phone's H.265 encoder on a few drawn pictures before the camera moves to it, so one that refuses the size, holds pictures
// back or puts out nothing is found while the stream goes on as it was. Blocking, about half a second.
object H265Check {
    private const val PICTURES = 12
    private const val WAIT_MS = 500L

    /** Null when it did as it should, else why not (an H265Choice code). */
    fun run(width: Int, height: Int, fps: Int, bitrate: Int): String? {
        val out = AtomicInteger()
        var setup: ByteArray? = null
        var broke = false
        var turned = false
        val encoder = try {
            H264Encoder("", width, height, fps, bitrate, { bytes, _, config -> if (config) setup = bytes else out.incrementAndGet() },
                onError = { broke = true }, onReorder = { turned = true }, format = LightFormat.H265)
        } catch (_: Exception) { return H265Choice.REFUSED }
        try {
            for (i in 0 until PICTURES) {
                val canvas = encoder.inputSurface.lockHardwareCanvas()
                canvas.drawColor(Color.rgb(60 + i * 10, 90, 120))
                encoder.inputSurface.unlockCanvasAndPost(canvas)
                Thread.sleep(1000L / fps.coerceIn(15, 60))
            }
            val until = SystemClock.elapsedRealtime() + WAIT_MS
            while (out.get() < PICTURES && !broke && SystemClock.elapsedRealtime() < until) Thread.sleep(5)
        } catch (_: Exception) {
            return H265Choice.REFUSED
        } finally {
            encoder.release()
        }
        return verdict(PICTURES, out.get(), broke, turned, setup)
    }

    /** What a check that put [given] pictures in and got [got] out says. */
    fun verdict(given: Int, got: Int, broke: Boolean, turned: Boolean, setup: ByteArray?): String? = when {
        broke -> H265Choice.STOPPED
        turned -> H265Choice.REORDERS
        got == 0 -> H265Choice.SILENT
        // The last ones never come out of an encoder that waits for more pictures first
        got < given - 1 -> H265Choice.LATE
        setup == null || !annexB(setup) -> H265Choice.REFUSED
        else -> null
    }

    // Setup a viewer can find: the three parameter sets, each after a start code
    private fun annexB(setup: ByteArray): Boolean {
        val kinds = (0 until setup.size - 3).filter { setup[it] == 0.toByte() && setup[it + 1] == 0.toByte() && setup[it + 2] == 1.toByte() }
            .map { setup[it + 3].toInt() shr 1 and 0x3F }
        return kinds.containsAll(listOf(32, 33, 34))
    }
}
