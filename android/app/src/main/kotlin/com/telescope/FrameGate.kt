package com.telescope

import android.graphics.SurfaceTexture
import android.opengl.EGL14
import android.opengl.EGLConfig
import android.opengl.EGLContext
import android.opengl.EGLDisplay
import android.opengl.EGLExt
import android.opengl.EGLSurface
import android.opengl.GLES11Ext
import android.opengl.GLES20
import android.os.Handler
import android.os.HandlerThread
import android.os.SystemClock
import android.view.Surface
import java.nio.ByteBuffer
import java.nio.ByteOrder
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit

// Between the camera and the encoder: passes only maxFps frames a second for an encoder that ignores KEY_MAX_FPS_TO_ENCODER, so a step needn't restart the camera,
// and draws the steps a computer asked for into the picture (PictureSteps.kt). [onDrew] hears which list each picture was drawn with, by its time in microseconds
class FrameGate(private val width: Int, private val height: Int, output: Surface, private val onDrew: (Long, Int) -> Unit = { _, _ -> }, private val onError: (Throwable) -> Unit) {

    /** The most frames a second to pass on, or null for all of them. */
    @Volatile var maxFps: Int? = null

    val inputSurface: Surface

    private val thread = HandlerThread("frame-gate").also { it.start() }
    private val handler = Handler(thread.looper)
    private lateinit var display: EGLDisplay
    private lateinit var context: EGLContext
    private lateinit var eglSurface: EGLSurface
    private lateinit var texture: SurfaceTexture
    private var program = 0
    private var textureId = 0
    private val pacer = FramePacer()
    private lateinit var config: EGLConfig
    @Volatile private var player: StepPlayer? = null  // null on a phone without OpenGL ES 3, and once steps failed or took too long
    private val builder = HandlerThread("steps-build").also { it.start() }
    private val building = Handler(builder.looper)
    private var buildContext: EGLContext = EGL14.EGL_NO_CONTEXT
    private var nowhere: EGLSurface = EGL14.EGL_NO_SURFACE
    @Volatile private var wanted: StepList? = null
    @Volatile private var tried: Any? = null  // the shape of the last list that was quick enough
    private val cost = StepCost()
    private var dataSpace: Int? = null
    private var conversion: YuvConversion? = null

    /** The longest a picture may take to draw, in milliseconds. */
    @Volatile var budgetMs = 16.0

    /** Whether the phone has room to draw now; the pictures go on plain while it hasn't. */
    @Volatile var mayDraw = true

    /** What to draw from now on, null for nothing, which doesn't wait for one still being built. A list is built beside the running pictures and shows once it's ready. */
    fun setSteps(list: StepList?) {
        wanted = list
        if (list == null) {
            handler.post { if (!released && wanted == null) player?.show(null) }
            return
        }
        building.post {
            if (released || wanted !== list) return@post  // a slider being dragged sends more than can be built
            val steps = player ?: return@post
            val built = try {
                useBuildContext()
                steps.build(list) { !released }.also {
                    if (tried == list.shape) return@also
                    val trial = StepPlayer()
                    val ms = trial.trial(it) { !released }
                    if (ms > budgetMs) { trial.show(null); throw TooSlow(ms, budgetMs) }
                    tried = list.shape
                }
            } catch (e: Throwable) {
                handler.post { if (!released) stopSteps(e) }
                return@post
            }
            handler.post { if (!released) try { if (wanted == null) steps.drop(built) else steps.show(built) } catch (e: Throwable) { stopSteps(e) } }
        }
    }

    private fun useBuildContext() {
        if (buildContext != EGL14.EGL_NO_CONTEXT) return
        buildContext = EGL14.eglCreateContext(display, config, context, intArrayOf(EGL14.EGL_CONTEXT_CLIENT_VERSION, 3, EGL14.EGL_NONE), 0)
        nowhere = EGL14.eglCreatePbufferSurface(display, config, intArrayOf(EGL14.EGL_WIDTH, 1, EGL14.EGL_HEIGHT, 1, EGL14.EGL_NONE), 0)
        check(EGL14.eglMakeCurrent(display, nowhere, nowhere, buildContext)) { "eglMakeCurrent" }
    }

    private fun stopSteps(e: Throwable) {
        android.util.Log.w(TAG, "The computer draws its steps itself: ${e.message}")
        tried = null
        // Another list may be lighter; a driver that failed isn't asked again
        if (e is TooSlow) player?.show(null) else player = null
        GLES20.glBindFramebuffer(GLES20.GL_FRAMEBUFFER, 0)
        while (GLES20.glGetError() != GLES20.GL_NO_ERROR) { /* forgotten with the steps */ }
        plainState()
    }
    @Volatile private var released = false

    init {
        var failure: Throwable? = null
        val ready = CountDownLatch(1)
        handler.post {
            try { setUp(width, height, output) } catch (e: Throwable) { failure = e }
            ready.countDown()
        }
        if (!ready.await(5, TimeUnit.SECONDS)) failure = failure ?: IllegalStateException("GL setup timed out")
        failure?.let { release(); throw it }
        inputSurface = Surface(texture)
    }

    private fun setUp(width: Int, height: Int, output: Surface) {
        display = EGL14.eglGetDisplay(EGL14.EGL_DEFAULT_DISPLAY)
        val version = IntArray(2)
        check(EGL14.eglInitialize(display, version, 0, version, 1)) { "eglInitialize" }
        fun open(client: Int, renderable: Int, surfaces: Int): Boolean {
            val attribs = intArrayOf(
                EGL14.EGL_RED_SIZE, 8, EGL14.EGL_GREEN_SIZE, 8, EGL14.EGL_BLUE_SIZE, 8,
                EGL14.EGL_RENDERABLE_TYPE, renderable, EGL14.EGL_SURFACE_TYPE, surfaces, EGL_RECORDABLE_ANDROID, 1, EGL14.EGL_NONE,
            )
            val configs = arrayOfNulls<EGLConfig>(1)
            val count = IntArray(1)
            if (!EGL14.eglChooseConfig(display, attribs, 0, configs, 0, 1, count, 0) || count[0] == 0) return false
            config = configs[0]!!
            context = EGL14.eglCreateContext(display, config, EGL14.EGL_NO_CONTEXT, intArrayOf(EGL14.EGL_CONTEXT_CLIENT_VERSION, client, EGL14.EGL_NONE), 0)
            return context != EGL14.EGL_NO_CONTEXT
        }
        if (open(3, EGLExt.EGL_OPENGL_ES3_BIT_KHR, EGL14.EGL_WINDOW_BIT or EGL14.EGL_PBUFFER_BIT)) player = StepPlayer()
        else check(open(2, EGL14.EGL_OPENGL_ES2_BIT, EGL14.EGL_WINDOW_BIT)) { "eglCreateContext" }
        eglSurface = EGL14.eglCreateWindowSurface(display, config, output, intArrayOf(EGL14.EGL_NONE), 0)
        check(eglSurface != EGL14.EGL_NO_SURFACE) { "eglCreateWindowSurface" }
        check(EGL14.eglMakeCurrent(display, eglSurface, eglSurface, context)) { "eglMakeCurrent" }

        program = link(VERTEX, FRAGMENT)
        try { player?.open() } catch (e: IllegalStateException) { stopSteps(e) }
        val ids = IntArray(1)
        GLES20.glGenTextures(1, ids, 0)
        textureId = ids[0]
        GLES20.glBindTexture(GLES11Ext.GL_TEXTURE_EXTERNAL_OES, textureId)
        GLES20.glTexParameteri(GLES11Ext.GL_TEXTURE_EXTERNAL_OES, GLES20.GL_TEXTURE_MIN_FILTER, GLES20.GL_LINEAR)
        GLES20.glTexParameteri(GLES11Ext.GL_TEXTURE_EXTERNAL_OES, GLES20.GL_TEXTURE_MAG_FILTER, GLES20.GL_LINEAR)
        GLES20.glTexParameteri(GLES11Ext.GL_TEXTURE_EXTERNAL_OES, GLES20.GL_TEXTURE_WRAP_S, GLES20.GL_CLAMP_TO_EDGE)
        GLES20.glTexParameteri(GLES11Ext.GL_TEXTURE_EXTERNAL_OES, GLES20.GL_TEXTURE_WRAP_T, GLES20.GL_CLAMP_TO_EDGE)
        plainState()

        texture = SurfaceTexture(textureId).apply {
            setDefaultBufferSize(width, height)
            setOnFrameAvailableListener({ draw() }, handler)
        }
    }

    private fun plainState() {
        GLES20.glViewport(0, 0, width, height)
    }

    private fun draw() {
        if (released) return
        try {
            // Always, or the camera stalls; its transform matrix is left out as it adds a rotation and crop the encoder ignores
            texture.updateTexImage()
            if (android.os.Build.VERSION.SDK_INT >= 33) lookAt(texture.dataSpace)
            val ts = texture.timestamp
            if (!pacer.keep(ts, maxFps)) return
            val us = ts / 1000
            if (drawSteps(ts)) onDrew(us, player!!.id) else { onDrew(us, 0); drawPlain() }
            EGLExt.eglPresentationTimeANDROID(display, eglSurface, ts)
            if (!EGL14.eglSwapBuffers(display, eglSurface)) throw IllegalStateException("eglSwapBuffers ${EGL14.eglGetError()}")
        } catch (e: Throwable) {
            if (!released) { released = true; onError(e) }
        }
    }

    // The steps on this picture; false when it still has to go on plain
    private fun drawSteps(ts: Long): Boolean {
        val steps = player?.takeIf { it.ready && mayDraw } ?: return false
        // A picture whose time can't be sent can't say what was drawn into it either, and the computer would draw it twice
        if (PhoneStats.stampClock(ts / 1000, System.nanoTime(), SystemClock.elapsedRealtimeNanos(), PhoneStats.shared.realtimeStamps) == null) return false
        return try {
            val timed = cost.due()
            val began = System.nanoTime()
            steps.draw(textureId, width, height, ts, conversion)
            if (timed) {
                GLES20.glFinish()
                val ms = cost.add((System.nanoTime() - began) / 1e6, budgetMs)
                if (ms > budgetMs) throw TooSlow(ms, budgetMs)
            }
            true
        } catch (e: Throwable) {
            stopSteps(e)
            false
        }
    }

    // A sampler that gets the camera's range or matrix wrong changes the colours of every picture that goes through here
    private fun lookAt(space: Int) {
        if (space == dataSpace) return
        dataSpace = space
        conversion = previewConversion(android.os.Build.VERSION.SDK_INT, player?.readsRaw == true, space, fullToo = true)
        android.util.Log.i(TAG, "Camera dataspace $space, converting ${conversion != null}")
    }

    private fun drawPlain() {
        plainState()
        val steps = player
        if (steps != null && conversion != null) {
            steps.plain(textureId, width, height, conversion)
            if (GLES20.glGetError() == GLES20.GL_NO_ERROR) return
            conversion = null  // a buffer that isn't YUV: the sampler reads it from here on
        }
        GLES20.glUseProgram(program)
        val pos = GLES20.glGetAttribLocation(program, "aPos")
        GLES20.glEnableVertexAttribArray(pos)
        GLES20.glVertexAttribPointer(pos, 2, GLES20.GL_FLOAT, false, 0, QUAD)
        GLES20.glActiveTexture(GLES20.GL_TEXTURE0)
        GLES20.glBindTexture(GLES11Ext.GL_TEXTURE_EXTERNAL_OES, textureId)
        GLES20.glDrawArrays(GLES20.GL_TRIANGLE_STRIP, 0, 4)
    }

    fun release() {
        released = true
        // First, so nothing is being built with objects of a context that goes away
        val built = CountDownLatch(1)
        if (building.post {
                if (buildContext != EGL14.EGL_NO_CONTEXT) {
                    EGL14.eglMakeCurrent(display, EGL14.EGL_NO_SURFACE, EGL14.EGL_NO_SURFACE, EGL14.EGL_NO_CONTEXT)
                    EGL14.eglDestroySurface(display, nowhere)
                    EGL14.eglDestroyContext(display, buildContext)
                }
                built.countDown()
            }) built.await(2, TimeUnit.SECONDS)
        builder.quitSafely()
        val done = CountDownLatch(1)
        val posted = handler.post {
            try {
                if (::texture.isInitialized) texture.release()
                if (::display.isInitialized) {
                    EGL14.eglMakeCurrent(display, EGL14.EGL_NO_SURFACE, EGL14.EGL_NO_SURFACE, EGL14.EGL_NO_CONTEXT)
                    if (::eglSurface.isInitialized) EGL14.eglDestroySurface(display, eglSurface)
                    if (::context.isInitialized) EGL14.eglDestroyContext(display, context)
                    EGL14.eglTerminate(display)
                }
            } catch (_: Throwable) {}
            done.countDown()
        }
        if (posted) done.await(2, TimeUnit.SECONDS)
        if (::texture.isInitialized) try { inputSurface.release() } catch (_: Throwable) {}
        thread.quitSafely()
    }

    private companion object {
        const val TAG = "FrameGate"
        const val EGL_RECORDABLE_ANDROID = 0x3142  // a surface MediaCodec can take
        val QUAD: java.nio.FloatBuffer = ByteBuffer.allocateDirect(8 * 4).order(ByteOrder.nativeOrder()).asFloatBuffer()
            .apply { put(floatArrayOf(-1f, -1f, 1f, -1f, -1f, 1f, 1f, 1f)); position(0) }
        const val VERTEX = """
            attribute vec2 aPos;
            varying vec2 vTex;
            void main() {
                gl_Position = vec4(aPos, 0.0, 1.0);
                vTex = vec2(aPos.x + 1.0, 1.0 - aPos.y) * 0.5;  // the buffer as it is, like the encoder reads it
            }"""
        const val FRAGMENT = """
            #extension GL_OES_EGL_image_external : require
            precision mediump float;
            varying vec2 vTex;
            uniform samplerExternalOES uTex0;
            void main() { gl_FragColor = texture2D(uTex0, vTex); }"""
    }
}

/** A picture took this long to draw, more than it may. */
class TooSlow(ms: Double, most: Double) : Exception("%.1f ms a picture, %.1f is the most".format(java.util.Locale.ROOT, ms, most))

/** What the steps cost lately: every 15th picture is waited for and timed, and the middle of the last five counts, so one slow picture changes nothing. */
class StepCost {
    private val last = ArrayDeque<Double>()
    private var pictures = 0
    private var over = false

    // The one after a slow one is timed too, so a phone that got slow is found out within five pictures
    fun due(): Boolean = pictures++ % 15 == 14 || over

    /** Takes in a measured picture; the cost to go by, 0 until there are five. One over [most] ends the steps, so what comes next is measured afresh. */
    fun add(ms: Double, most: Double): Double {
        over = ms > most
        last.addLast(ms)
        if (last.size > 5) last.removeFirst()
        val middle = if (last.size < 5) 0.0 else last.sorted()[2]
        if (middle > most) { last.clear(); over = false }
        return middle
    }
}

/** Which camera frames to keep for a rate: evenly spread (30 down to 24 keeps four of every five), by timestamp. */
class FramePacer {
    private var due = Long.MIN_VALUE  // when the next frame to keep is due, in the camera's nanoseconds

    fun keep(timestampNs: Long, maxFps: Int?): Boolean {
        if (maxFps == null || maxFps <= 0) { due = Long.MIN_VALUE; return true }
        val period = 1_000_000_000L / maxFps
        val slack = period / 4  // camera timestamps wobble; a frame a little early still counts
        if (due == Long.MIN_VALUE || timestampNs > due + period) due = timestampNs  // first, or after a gap
        if (timestampNs < due - slack) return false
        due += period
        return true
    }
}

