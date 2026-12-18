package com.telescope

import android.graphics.SurfaceTexture
import android.os.Handler
import android.os.Looper
import android.view.Surface

/** Reuse the pass while the lens and buffer match and the GPU pass is enabled. */
class PreviewPassHost(
    private val output: () -> SurfaceTexture?,
    private val onFailed: () -> Unit,
    @Volatile var enabled: Boolean = true,
) {
    private val main = Handler(Looper.getMainLooper())
    private val lock = Any()
    private var pass: PreviewPass? = null
    private val lenses = Lenses()
    private var released = false
    @Volatile private var look = PreviewLook()
    @Volatile private var aim = MagnifyAim()
    @Volatile private var encoderFed = false

    /** The pass draws peaking and zebras now (false until one runs, and on a GPU that wouldn't take the shader). */
    val effectsWork: Boolean get() = synchronized(lock) { pass?.effectsWork } ?: true

    val shownWindow: Magnify.Window? get() = synchronized(lock) { pass?.shownWindow }

    /** The surface lens [camera] draws to for a buffer of [width] x [height] on a sensor turned [sensorOrientation]; null for the plain one. */
    fun surfaceFor(camera: String, width: Int, height: Int, sensorOrientation: Int): Surface? {
        val key = Shape(camera, width, height, sensorOrientation)
        val old: PreviewPass?
        val drawPlain: Boolean
        synchronized(lock) {
            if (released) return null
            val usePass = enabled
            if (usePass && lenses.reuse(key)) pass?.let { return it.inputSurface }
            // A failed pass keeps draining frames until the camera closes the previous session.
            old = pass
            pass = null
            drawPlain = !lenses.begin(key, usePass)
        }
        old?.release()
        if (drawPlain) return null
        val texture = output() ?: return null
        val fresh = try {
            PreviewPass(width, height, sensorOrientation, texture, camera, encoderFed) { e -> failed(key, e) }
        } catch (e: Throwable) {
            synchronized(lock) { lenses.fail(key) }
            return null
        }
        synchronized(lock) {
            if (released || !lenses.active(key)) { fresh.release(); return null }
            fresh.setLook(look)
            fresh.setMagnify(aim)
            pass = fresh
        }
        return fresh.inputSurface
    }

    fun setLook(look: PreviewLook) {
        this.look = look
        synchronized(lock) { pass }?.setLook(look)
    }

    fun setMagnify(aim: MagnifyAim) {
        this.aim = aim
        synchronized(lock) { pass }?.setMagnify(aim)
    }

    /** A camera session is about to be built; [encoderFed] when the preview shares the video encoder's stream in it. */
    fun newProducer(encoderFed: Boolean) {
        this.encoderFed = encoderFed
        synchronized(lock) { pass }?.newProducer(encoderFed)
    }

    // A draw failed on the pass's thread: the session is rebuilt without a pass, which lets the dead one go (see surfaceFor)
    private fun failed(key: Shape, error: Throwable) {
        synchronized(lock) {
            if (released || !lenses.fail(key)) return
        }
        android.util.Log.w(TAG, "Preview's GL pass failed for ${key.camera}, drawing plain", error)
        main.post { if (synchronized(lock) { !released && lenses.current === key }) onFailed() }
    }

    /** A refused pass has no session to drain. */
    fun refuse() {
        val dead = synchronized(lock) {
            lenses.current?.let { lenses.fail(it) }
            pass.also { pass = null }
        }
        dead?.release()
    }

    /** Lets the pass go. Call it once the camera has dropped the pass's surface. */
    fun release() {
        val dead = synchronized(lock) {
            released = true
            pass.also { pass = null }
        }
        dead?.release()
    }

    internal data class Shape(val camera: String, val width: Int, val height: Int, val sensorOrientation: Int)

    internal class Lenses {
        private val plain = mutableSetOf<String>()
        var current: Shape? = null
            private set

        fun reuse(key: Shape) = current == key && key.camera !in plain

        fun begin(key: Shape, enabled: Boolean = true): Boolean {
            current = key.takeIf { enabled && it.camera !in plain }
            return current != null
        }

        // A late callback can have the same camera and size as a newer pass.
        fun active(key: Shape) = current === key && key.camera !in plain
        fun fail(key: Shape) = current === key && plain.add(key.camera)
    }

    private companion object {
        const val TAG = "PreviewPassHost"
    }
}
