package com.telescope

import android.graphics.SurfaceTexture
import android.os.Handler
import android.os.Looper
import android.view.Surface

/**
 * Keeps Preview's GL pass for the stream's session. The camera thread asks [surfaceFor] each time a session is built: the same
 * buffer shape gets the same pass back, a new shape gets a new pass (the old one is released first, as only one can draw to the
 * preview's SurfaceTexture), and null means the plain surface (GL couldn't be set up, or a pass failed before).
 *
 * A pass that fails while drawing is released and [onFailed] runs on the main thread: it should attach the plain surface again,
 * and the session is rebuilt without a pass. Look and magnify are remembered for passes made later. [release] belongs after
 * `detachPreviewSurface`, once the camera has let go of the pass's surface.
 */
class PreviewPassHost(
    private val output: () -> SurfaceTexture?,
    private val onFailed: () -> Unit,
    private val make: (Int, Int, Int, SurfaceTexture, (Throwable) -> Unit) -> PreviewPass = { w, h, turn, st, err -> PreviewPass(w, h, turn, st, err) },
) {
    private val main = Handler(Looper.getMainLooper())
    private val lock = Any()
    private var pass: PreviewPass? = null
    private var shape: Triple<Int, Int, Int>? = null
    private var generation = 0
    private var plain = false
    private var released = false
    @Volatile private var look = PreviewLook()
    @Volatile private var aim = MagnifyAim()

    /** The pass draws peaking and zebras now (false until one runs, and on a GPU that wouldn't take the shader). */
    val effectsWork: Boolean get() = synchronized(lock) { pass?.effectsWork } ?: true

    /** The surface the camera draws to for a buffer of [width] x [height] on a sensor turned [sensorOrientation]; null for the plain one. */
    fun surfaceFor(width: Int, height: Int, sensorOrientation: Int): Surface? {
        val key = Triple(width, height, sensorOrientation)
        val old: PreviewPass?
        val token: Int
        synchronized(lock) {
            if (plain || released) return null
            pass?.takeIf { shape == key }?.let { return it.inputSurface }
            old = pass
            pass = null
            shape = null
            token = ++generation
        }
        old?.release()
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

    // A draw failed on the pass's thread: release it off the main thread, then have the session rebuilt without a pass
    private fun failed(token: Int, error: Throwable) {
        val dead = synchronized(lock) {
            if (token != generation || released) return
            plain = true
            pass.also { pass = null; shape = null }
        }
        android.util.Log.w(TAG, "Preview's GL pass failed, drawing plain", error)
        Thread {
            dead?.release()
            main.post { if (!released) onFailed() }
        }.start()
    }

    /** Lets the pass go. Call it once the camera has dropped the pass's surface. */
    fun release() {
        val dead = synchronized(lock) {
            released = true
            pass.also { pass = null; shape = null }
        }
        dead?.release()
    }

    private companion object {
        const val TAG = "PreviewPassHost"
    }
}
