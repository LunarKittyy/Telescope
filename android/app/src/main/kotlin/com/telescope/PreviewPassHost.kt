package com.telescope

import android.graphics.SurfaceTexture
import android.os.Handler
import android.os.Looper
import android.view.Surface

/**
 * Keeps Preview's GL pass for the stream's session. The camera thread asks [surfaceFor] each time a session is built: the same
 * lens and buffer shape get the same pass back, a new lens or shape gets a new pass (the old one is released first, as only one
 * can draw to the preview's SurfaceTexture), and null means the plain surface (GL couldn't be set up, or a pass failed before).
 * A pass is never carried over to another lens: lenses hand over their pictures in their own pixel layouts, and a GPU driver
 * that keeps the first layout it saw on an external texture draws a later one green.
 *
 * A pass that fails while drawing keeps taking the camera's frames (so nothing stalls) and [onFailed] runs on the main thread:
 * it should attach the plain surface again. The failed pass is released the next time the camera thread asks [surfaceFor], once
 * the session that drew to it has closed. A pass the session refused is let go by [refuse] (the camera never used it). Look and
 * magnify are remembered for passes made later. [release] belongs after `detachPreviewSurface`, once the camera has let go of
 * the pass's surface.
 */
class PreviewPassHost(
    private val output: () -> SurfaceTexture?,
    private val onFailed: () -> Unit,
    private val make: (Int, Int, Int, SurfaceTexture, (Throwable) -> Unit) -> PreviewPass = { w, h, turn, st, err -> PreviewPass(w, h, turn, st, err) },
) {
    private val main = Handler(Looper.getMainLooper())
    private val lock = Any()
    private var pass: PreviewPass? = null
    private var shape: Shape? = null
    private var generation = 0
    private var plain = false
    private var released = false
    @Volatile private var look = PreviewLook()
    @Volatile private var aim = MagnifyAim()

    /** The pass draws peaking and zebras now (false until one runs, and on a GPU that wouldn't take the shader). */
    val effectsWork: Boolean get() = synchronized(lock) { pass?.effectsWork } ?: true

    /** The surface lens [camera] draws to for a buffer of [width] x [height] on a sensor turned [sensorOrientation]; null for the plain one. */
    fun surfaceFor(camera: String, width: Int, height: Int, sensorOrientation: Int): Surface? {
        val key = Shape(camera, width, height, sensorOrientation)
        val old: PreviewPass?
        val token: Int
        var drawPlain = false
        synchronized(lock) {
            if (released) return null
            drawPlain = plain
            if (!plain) pass?.takeIf { shape == key }?.let { return it.inputSurface }
            // A failed pass waits here for the session that used it to close: the camera thread only asks once it has
            old = pass
            pass = null
            shape = null
            token = if (plain) generation else ++generation
        }
        old?.release()
        if (drawPlain) return null
        val texture = output() ?: return null
        val fresh = try {
            make(width, height, sensorOrientation, texture) { e -> failed(token, e) }
        } catch (e: Throwable) {
            synchronized(lock) { plain = true }
            return null
        }
        fresh.setLook(look)
        fresh.setMagnify(aim)
        synchronized(lock) {
            if (released || plain || token != generation) { fresh.release(); return null }
            pass = fresh
            shape = key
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

    // A draw failed on the pass's thread: the session is rebuilt without a pass, which lets the dead one go (see surfaceFor)
    private fun failed(token: Int, error: Throwable) {
        synchronized(lock) {
            if (token != generation || released) return
            plain = true
        }
        android.util.Log.w(TAG, "Preview's GL pass failed, drawing plain", error)
        main.post { if (!released) onFailed() }
    }

    /** The session wouldn't take the pass's surface: let the pass go now (nothing draws to it) and give plain surfaces from here on. */
    fun refuse() {
        val dead = synchronized(lock) {
            plain = true
            pass.also { pass = null; shape = null }
        }
        dead?.release()
    }

    /** Lets the pass go. Call it once the camera has dropped the pass's surface. */
    fun release() {
        val dead = synchronized(lock) {
            released = true
            pass.also { pass = null; shape = null }
        }
        dead?.release()
    }

    private data class Shape(val camera: String, val width: Int, val height: Int, val sensorOrientation: Int)

    private companion object {
        const val TAG = "PreviewPassHost"
    }
}
