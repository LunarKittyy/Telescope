package com.telescope

import android.opengl.EGL14
import android.opengl.EGLConfig
import android.opengl.GLES20
import android.os.SystemClock
import android.view.Surface
import java.util.concurrent.atomic.AtomicInteger

// Tries the phone's H.265 encoder on a few drawn pictures before the camera moves to it, so one that refuses the size, holds pictures
// back or puts out nothing is found while the stream goes on as it was. Blocking, about half a second.
object H265Check {
    private const val PICTURES = 12
    private const val WAIT_MS = 500L
    private const val EGL_RECORDABLE_ANDROID = 0x3142  // a surface MediaCodec can take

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
            draw(encoder.inputSurface, 1000L / fps.coerceIn(15, 60))
            val until = SystemClock.elapsedRealtime() + WAIT_MS
            while (out.get() < PICTURES && !broke && SystemClock.elapsedRealtime() < until) Thread.sleep(5)
        } catch (_: Exception) {
            return H265Choice.REFUSED
        } finally {
            encoder.release()
        }
        return verdict(PICTURES, out.get(), broke, turned, setup)
    }

    // With OpenGL: on an older encoder's surface Surface.lockHardwareCanvas() can end the whole app
    private fun draw(output: Surface, pauseMs: Long) {
        val display = EGL14.eglGetDisplay(EGL14.EGL_DEFAULT_DISPLAY)
        check(EGL14.eglInitialize(display, null, 0, null, 0)) { "eglInitialize" }
        var context = EGL14.EGL_NO_CONTEXT
        var window = EGL14.EGL_NO_SURFACE
        try {
            val wanted = intArrayOf(EGL14.EGL_RED_SIZE, 8, EGL14.EGL_GREEN_SIZE, 8, EGL14.EGL_BLUE_SIZE, 8, EGL14.EGL_RENDERABLE_TYPE, EGL14.EGL_OPENGL_ES2_BIT, EGL_RECORDABLE_ANDROID, 1, EGL14.EGL_NONE)
            val configs = arrayOfNulls<EGLConfig>(1)
            check(EGL14.eglChooseConfig(display, wanted, 0, configs, 0, 1, IntArray(1), 0) && configs[0] != null) { "eglChooseConfig" }
            context = EGL14.eglCreateContext(display, configs[0], EGL14.EGL_NO_CONTEXT, intArrayOf(EGL14.EGL_CONTEXT_CLIENT_VERSION, 2, EGL14.EGL_NONE), 0)
            window = EGL14.eglCreateWindowSurface(display, configs[0], output, intArrayOf(EGL14.EGL_NONE), 0)
            check(EGL14.eglMakeCurrent(display, window, window, context)) { "eglMakeCurrent" }
            for (i in 0 until PICTURES) {
                GLES20.glClearColor((60 + i * 10) / 255f, 0.35f, 0.47f, 1f)
                GLES20.glClear(GLES20.GL_COLOR_BUFFER_BIT)
                check(EGL14.eglSwapBuffers(display, window)) { "eglSwapBuffers" }
                Thread.sleep(pauseMs)
            }
        } finally {
            EGL14.eglMakeCurrent(display, EGL14.EGL_NO_SURFACE, EGL14.EGL_NO_SURFACE, EGL14.EGL_NO_CONTEXT)
            if (window != EGL14.EGL_NO_SURFACE) EGL14.eglDestroySurface(display, window)
            if (context != EGL14.EGL_NO_CONTEXT) EGL14.eglDestroyContext(display, context)
            EGL14.eglReleaseThread()
            EGL14.eglTerminate(display)
        }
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
