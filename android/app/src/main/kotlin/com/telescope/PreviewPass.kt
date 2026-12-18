package com.telescope

import android.graphics.SurfaceTexture
import android.opengl.EGL14
import android.opengl.EGLConfig
import android.opengl.EGLContext
import android.opengl.EGLDisplay
import android.opengl.EGLSurface
import android.opengl.GLES11Ext
import android.opengl.GLES20
import android.os.Build
import android.os.Handler
import android.os.HandlerThread
import android.view.Surface
import java.nio.ByteBuffer
import java.nio.ByteOrder
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import kotlin.math.abs
import kotlin.math.max

/** Draw the camera texture with Preview's crop and effects until the session releases [inputSurface]. */
class PreviewPass(
    bufferWidth: Int,
    bufferHeight: Int,
    sensorOrientation: Int,
    output: SurfaceTexture,
    camera: String,
    private var encoderFed: Boolean,  // the first session's frames are the video encoder's own
    private val onError: (Throwable) -> Unit,
) {
    /** The camera draws here: the newest input, see [newProducer]. */
    @Volatile lateinit var inputSurface: Surface
        private set

    /** The picture's size as it is drawn to the preview: the camera's buffer turned upright. */
    val outputWidth: Int
    val outputHeight: Int

    /** False when this GPU wouldn't take the peaking and zebra shader: the picture is plain and [setLook] changes nothing. */
    @Volatile var effectsWork: Boolean = true
        private set

    @Volatile private var look = PreviewLook()
    @Volatile private var aim = MagnifyAim()
    @Volatile var shownWindow = Magnify.Window()
        private set
    @Volatile private var released = false
    @Volatile private var failed = false  // a draw failed: frames are still taken so the camera doesn't stall, until the session lets go

    private val turned = sensorOrientation == 90 || sensorOrientation == 270
    private val thread = HandlerThread("preview-pass").also { it.start() }
    private val handler = Handler(thread.looper)
    private lateinit var display: EGLDisplay
    private lateinit var context: EGLContext
    private lateinit var eglSurface: EGLSurface
    private var shown: Input? = null  // the input whose picture is on show
    private var waiting: Input? = null  // a new session's input, until its first frame
    private lateinit var outputSurface: Surface
    private lateinit var outputTexture: SurfaceTexture
    private var plain: Program? = null
    private var full: Program? = null
    private var raw: Pair<Program, Program?>? = null  // plain and full again, converting raw YUV themselves
    private val matrix = FloatArray(16)
    private val motion = PreviewMotion()
    private val probe = PreviewProbe({ frame, pixels ->
        val rgb = pixels?.let { buffer ->
            fun channel(i: Int) = buffer.get(i).toInt() and 255
            (buffer.position() until buffer.limit() step 4).joinToString(" ") { i ->
                "(${channel(i)},${channel(i + 1)},${channel(i + 2)})"
            }
        } ?: "read failed"
        android.util.Log.i("PreviewPass", "Camera $camera frame $frame probe RGB $rgb")
    }, ::sampleCamera)
    private var haveFrame = false
    private var bufferWidth = 0
    private var bufferHeight = 0
    private var lastNs = 0L  // 0 while nothing moves, so the first step after a rest starts from where it stands

    private val tick = Runnable { draw(from = null) }

    init {
        outputWidth = if (turned) bufferHeight else bufferWidth
        outputHeight = if (turned) bufferWidth else bufferHeight
        var failure: Throwable? = null
        val ready = CountDownLatch(1)
        handler.post {
            try { setUp(bufferWidth, bufferHeight, output) } catch (e: Throwable) { failure = e }
            ready.countDown()
        }
        if (!ready.await(5, TimeUnit.SECONDS)) failure = failure ?: IllegalStateException("GL setup timed out")
        failure?.let { release(); throw it }
    }

    fun setLook(look: PreviewLook) {
        this.look = look
        kick()
    }

    /** Magnify about [aim]'s picture point, or back out; it moves over about 220 ms and turns round from where it is. */
    fun setMagnify(aim: MagnifyAim) {
        if (this.aim == aim) return
        this.aim = aim
        kick()
    }

    /**
     * A camera session is about to be built. Where the pass converts colours it gets an input of its own, so no frame of the
     * last session can be taken for one of its: the last picture stays up until the new input's first frame.
     */
    fun newProducer(encoderFed: Boolean) {
        val done = CountDownLatch(1)
        val posted = handler.post {
            try {
                if (!released && !failed && raw != null) {
                    this.encoderFed = encoderFed
                    waiting?.let(::drop)
                    waiting = createInput()
                }
            } catch (e: Throwable) {
                failed = true
                onError(e)
            }
            done.countDown()
        }
        if (posted) done.await(2, TimeUnit.SECONDS)
    }

    private fun kick() {
        if (!released) handler.post { draw(from = null) }
    }

    private fun setUp(bufferWidth: Int, bufferHeight: Int, output: SurfaceTexture) {
        this.bufferWidth = bufferWidth
        this.bufferHeight = bufferHeight
        outputTexture = output
        output.setDefaultBufferSize(outputWidth, outputHeight)
        outputSurface = Surface(output)
        display = EGL14.eglGetDisplay(EGL14.EGL_DEFAULT_DISPLAY)
        val version = IntArray(2)
        check(EGL14.eglInitialize(display, version, 0, version, 1)) { "eglInitialize" }
        // 3 only where the pass may convert raw YUV itself (see previewConversion); anything it breaks is set up again in 2
        if (Build.VERSION.SDK_INT < 33) setUpGl(2) else try { setUpGl(3) } catch (e: Throwable) {
            tearDownGl()
            setUpGl(2)
        }
    }

    private fun setUpGl(client: Int) {
        val attribs = intArrayOf(
            EGL14.EGL_RED_SIZE, 8, EGL14.EGL_GREEN_SIZE, 8, EGL14.EGL_BLUE_SIZE, 8,
            EGL14.EGL_RENDERABLE_TYPE, EGL14.EGL_OPENGL_ES2_BIT, EGL14.EGL_NONE,
        )
        val configs = arrayOfNulls<EGLConfig>(1)
        val count = IntArray(1)
        check(EGL14.eglChooseConfig(display, attribs, 0, configs, 0, 1, count, 0) && count[0] > 0) { "eglChooseConfig" }
        context = EGL14.eglCreateContext(display, configs[0], EGL14.EGL_NO_CONTEXT,
            intArrayOf(EGL14.EGL_CONTEXT_CLIENT_VERSION, client, EGL14.EGL_NONE), 0)
        check(context != EGL14.EGL_NO_CONTEXT) { "eglCreateContext" }
        eglSurface = EGL14.eglCreateWindowSurface(display, configs[0], outputSurface, intArrayOf(EGL14.EGL_NONE), 0)
        check(eglSurface != EGL14.EGL_NO_SURFACE) { "eglCreateWindowSurface" }
        check(EGL14.eglMakeCurrent(display, eglSurface, eglSurface, context)) { "eglMakeCurrent" }
        // A swap that waits for the screen could hold back the camera's buffers: this one never blocks, the oldest frame is dropped
        EGL14.eglSwapInterval(display, 0)

        // The plain program is the one that must work; the shader with the edge maths is only lost for peaking and zebras
        plain = Program(link(ES2_VERTEX + VERTEX, ES2_FRAGMENT + PLAIN))
        full = try { Program(link(ES2_VERTEX + VERTEX, ES2_FRAGMENT + FULL)) } catch (e: Throwable) {
            if (client > 2) throw e
            effectsWork = false
            null
        }
        val extensions = GLES20.glGetString(GLES20.GL_EXTENSIONS).orEmpty()
        if (client > 2 && "GL_EXT_YUV_target" in extensions && "GL_OES_EGL_image_external_essl3" in extensions) {
            raw = try {
                Program(link(ES3_VERTEX + VERTEX, ES3_FRAGMENT + PLAIN)) to
                    full?.let { Program(link(ES3_VERTEX + VERTEX, ES3_FRAGMENT + FULL)) }
            } catch (e: Throwable) { null }
        }
        GLES20.glViewport(0, 0, outputWidth, outputHeight)
        shown = createInput()
    }

    // A queue of its own for one camera session's frames
    private fun createInput(): Input {
        val ids = IntArray(1)
        GLES20.glGenTextures(1, ids, 0)
        GLES20.glBindTexture(GLES11Ext.GL_TEXTURE_EXTERNAL_OES, ids[0])
        GLES20.glTexParameteri(GLES11Ext.GL_TEXTURE_EXTERNAL_OES, GLES20.GL_TEXTURE_MIN_FILTER, GLES20.GL_LINEAR)
        GLES20.glTexParameteri(GLES11Ext.GL_TEXTURE_EXTERNAL_OES, GLES20.GL_TEXTURE_MAG_FILTER, GLES20.GL_LINEAR)
        GLES20.glTexParameteri(GLES11Ext.GL_TEXTURE_EXTERNAL_OES, GLES20.GL_TEXTURE_WRAP_S, GLES20.GL_CLAMP_TO_EDGE)
        GLES20.glTexParameteri(GLES11Ext.GL_TEXTURE_EXTERNAL_OES, GLES20.GL_TEXTURE_WRAP_T, GLES20.GL_CLAMP_TO_EDGE)
        val texture = SurfaceTexture(ids[0])
        texture.setDefaultBufferSize(bufferWidth, bufferHeight)
        val input = Input(ids[0], texture, Surface(texture), encoderFed)
        texture.setOnFrameAvailableListener({ draw(input) }, handler)
        inputSurface = input.surface
        return input
    }

    private fun drop(input: Input) {
        input.surface.release()
        input.texture.release()
        GLES20.glDeleteTextures(1, intArrayOf(input.textureId), 0)
    }

    // [from] has a frame for us; null redraws the picture on show
    private fun draw(from: Input?) {
        if (released || (from != null && from !== shown && from !== waiting)) return
        if (failed) {
            try { from?.texture?.updateTexImage() } catch (_: Throwable) {}
            return
        }
        try {
            var first = false
            if (from != null) {
                // Always, or the camera stalls
                from.texture.updateTexImage()
                first = !from.latched
                from.latched = true
                if (from === waiting) {
                    shown?.let(::drop)
                    shown = from
                    waiting = null
                }
            }
            val input = shown ?: return
            if (from != null) {
                input.texture.getTransformMatrix(matrix)
                if (!haveFrame) {
                    haveFrame = true
                    // The camera hands the picture over turned upright for the phone's natural orientation (see PreviewTransform);
                    // a matrix that doesn't turn it when the output expects it to would draw it sideways
                    val matrixTurns = abs(matrix[0]) < 0.01f && abs(matrix[5]) < 0.01f
                    check(matrixTurns == turned) { "preview transform turns=$matrixTurns, expected $turned" }
                }
                // Once per input, before anything of it is painted
                if (first && Build.VERSION.SDK_INT >= 33) {
                    val space = input.texture.dataSpace
                    input.conversion = previewConversion(Build.VERSION.SDK_INT, input.encoderFed, raw != null) { space }
                    android.util.Log.i("PreviewPass", "Camera dataspace $space, encoder stream ${input.encoderFed}, converting ${input.conversion != null}")
                }
            } else if (!haveFrame) {
                return
            }
            val now = System.nanoTime()
            val seconds = if (lastNs == 0L) 0f else ((now - lastNs) / 1e9f).coerceAtMost(0.05f)
            lastNs = now
            val current = aim
            val frame = motion.step(seconds, current, look, Motion.on())
            val timestamp = input.texture.timestamp
            val window = current.sample(frame.window, timestamp)
            val check = first && input.conversion != null
            if (check) GLES20.glGetError()
            paint(frame, window)
            // Raw sampling of a buffer that isn't YUV draws nothing: paint this frame the ordinary way before it's shown
            if (check && GLES20.glGetError() != GLES20.GL_NO_ERROR) {
                input.conversion = null
                android.util.Log.w("PreviewPass", "Raw sampling failed, drawing without the conversion")
                paint(frame, window)
            }
            // A TextureView sets its own size back when the view is resized; the next buffer is dequeued after this swap
            outputTexture.setDefaultBufferSize(outputWidth, outputHeight)
            if (!EGL14.eglSwapBuffers(display, eglSurface)) throw IllegalStateException("eglSwapBuffers ${EGL14.eglGetError()}")
            shownWindow = frame.window
            if (from != null) check(!probe.failed(timestamp)) { "Preview sampled only zero YUV frames" }
            handler.removeCallbacks(tick)
            if (motion.moving) handler.postDelayed(tick, TICK_MS) else lastNs = 0L
        } catch (e: Throwable) {
            if (!released && !failed) { failed = true; onError(e) }
        }
    }

    // Sample the whole camera texture without the preview crop, peaking or zebras.
    private fun sampleCamera(): ByteBuffer? {
        val ids = IntArray(2)
        GLES20.glGenFramebuffers(1, ids, 0)
        GLES20.glGenTextures(1, ids, 1)
        try {
            if (ids[0] == 0 || ids[1] == 0) return null
            GLES20.glBindTexture(GLES20.GL_TEXTURE_2D, ids[1])
            GLES20.glTexParameteri(GLES20.GL_TEXTURE_2D, GLES20.GL_TEXTURE_MIN_FILTER, GLES20.GL_NEAREST)
            GLES20.glTexImage2D(GLES20.GL_TEXTURE_2D, 0, GLES20.GL_RGBA, GRID, GRID, 0, GLES20.GL_RGBA, GLES20.GL_UNSIGNED_BYTE, null)
            GLES20.glBindFramebuffer(GLES20.GL_FRAMEBUFFER, ids[0])
            GLES20.glFramebufferTexture2D(GLES20.GL_FRAMEBUFFER, GLES20.GL_COLOR_ATTACHMENT0, GLES20.GL_TEXTURE_2D, ids[1], 0)
            if (GLES20.glCheckFramebufferStatus(GLES20.GL_FRAMEBUFFER) != GLES20.GL_FRAMEBUFFER_COMPLETE) return null
            GLES20.glViewport(0, 0, GRID, GRID)
            paint(SAMPLE, SAMPLE.window)
            val pixels = ByteBuffer.allocateDirect(GRID * GRID * 4)
            GLES20.glReadPixels(0, 0, GRID, GRID, GLES20.GL_RGBA, GLES20.GL_UNSIGNED_BYTE, pixels)
            return pixels.takeIf { GLES20.glGetError() == GLES20.GL_NO_ERROR }
        } finally {
            GLES20.glBindFramebuffer(GLES20.GL_FRAMEBUFFER, 0)
            GLES20.glViewport(0, 0, outputWidth, outputHeight)
            GLES20.glDeleteFramebuffers(1, ids, 0)
            GLES20.glDeleteTextures(1, ids, 1)
        }
    }

    private fun paint(frame: PreviewMotion.Frame, w: Magnify.Window) {
        val look = this.look
        val effects = effectsWork && (frame.edgeMix > 0f || frame.zebraMix > 0f)
        val own = shown?.conversion
        val ownPrograms = if (own != null) raw else null
        val program = (if (effects) ownPrograms?.second ?: full else ownPrograms?.first ?: plain) ?: plain!!
        GLES20.glUseProgram(program.id)
        if (own != null) {
            GLES20.glUniformMatrix3fv(program.uniform("uToRgb"), 1, false, own.matrix, 0)
            GLES20.glUniform3fv(program.uniform("uYuvOffset"), 1, own.offset, 0)
        }
        GLES20.glEnableVertexAttribArray(program.pos)
        GLES20.glVertexAttribPointer(program.pos, 2, GLES20.GL_FLOAT, false, 0, QUAD)
        GLES20.glActiveTexture(GLES20.GL_TEXTURE0)
        GLES20.glBindTexture(GLES11Ext.GL_TEXTURE_EXTERNAL_OES, shown?.textureId ?: 0)
        GLES20.glUniformMatrix4fv(program.uniform("uMat"), 1, false, matrix, 0)
        // The window's corner in GL's own picture space, which counts up from the bottom
        GLES20.glUniform2f(program.uniform("uOff"), w.left, 1f - (w.top + w.scale))
        GLES20.glUniform1f(program.uniform("uScale"), w.scale)
        if (effects) {
            // Edges are judged on a picture at most 1280 wide, like the desktop's, and in the camera's pixels however far it is magnified
            val step = max(1f, outputWidth / WORK_WIDTH)
            GLES20.glUniform2f(program.uniform("uStep"), step / outputWidth, step / outputHeight)
            GLES20.glUniform1f(program.uniform("uEdgeFrom"), look.edgeFrom.toFloat())
            GLES20.glUniform3f(program.uniform("uEdgeColour"), look.peakingColour.r / 255f, look.peakingColour.g / 255f, look.peakingColour.b / 255f)
            GLES20.glUniform1f(program.uniform("uEdgeMix"), frame.edgeMix)
            GLES20.glUniform1f(program.uniform("uZebraFrom"), look.zebraFrom.toFloat())
            GLES20.glUniform1f(program.uniform("uZebraMix"), frame.zebraMix)
            GLES20.glUniform2f(program.uniform("uOutSize"), outputWidth.toFloat(), outputHeight.toFloat())
        }
        GLES20.glDrawArrays(GLES20.GL_TRIANGLE_STRIP, 0, 4)
    }

    fun release() {
        released = true
        val done = CountDownLatch(1)
        val posted = handler.post {
            try {
                if (::display.isInitialized) {
                    tearDownGl()
                    EGL14.eglTerminate(display)
                }
                // After the EGL surface is gone: the SurfaceTexture is the preview's and lives on
                if (::outputSurface.isInitialized) outputSurface.release()
            } catch (_: Throwable) {}
            done.countDown()
        }
        if (posted) done.await(2, TimeUnit.SECONDS)
        thread.quitSafely()
    }

    // The inputs and the context with everything in it
    private fun tearDownGl() {
        listOfNotNull(shown, waiting).forEach { try { drop(it) } catch (_: Throwable) {} }
        shown = null
        waiting = null
        plain = null
        full = null
        raw = null
        EGL14.eglMakeCurrent(display, EGL14.EGL_NO_SURFACE, EGL14.EGL_NO_SURFACE, EGL14.EGL_NO_CONTEXT)
        if (::eglSurface.isInitialized) EGL14.eglDestroySurface(display, eglSurface)
        if (::context.isInitialized) EGL14.eglDestroyContext(display, context)
    }

    private class Input(val textureId: Int, val texture: SurfaceTexture, val surface: Surface, val encoderFed: Boolean) {
        var latched = false
        var conversion: YuvConversion? = null
    }

    private class Program(val id: Int) {
        val pos = GLES20.glGetAttribLocation(id, "aPos")
        private val uniforms = HashMap<String, Int>()
        fun uniform(name: String): Int = uniforms.getOrPut(name) { GLES20.glGetUniformLocation(id, name) }
    }

    private fun link(vertex: String, fragment: String): Int {
        fun shader(type: Int, src: String) = GLES20.glCreateShader(type).also {
            GLES20.glShaderSource(it, src)
            GLES20.glCompileShader(it)
            val ok = IntArray(1)
            GLES20.glGetShaderiv(it, GLES20.GL_COMPILE_STATUS, ok, 0)
            check(ok[0] != 0) { "shader: ${GLES20.glGetShaderInfoLog(it)}" }
        }
        return GLES20.glCreateProgram().also {
            GLES20.glAttachShader(it, shader(GLES20.GL_VERTEX_SHADER, vertex))
            GLES20.glAttachShader(it, shader(GLES20.GL_FRAGMENT_SHADER, fragment))
            GLES20.glLinkProgram(it)
            val ok = IntArray(1)
            GLES20.glGetProgramiv(it, GLES20.GL_LINK_STATUS, ok, 0)
            check(ok[0] != 0) { "program: ${GLES20.glGetProgramInfoLog(it)}" }
        }
    }

    private companion object {
        const val GRID = 4
        val SAMPLE = PreviewMotion.Frame(Magnify.Window(), 0f, 0f)
        const val TICK_MS = 16L
        const val WORK_WIDTH = 1280f  // cinema_tools::WORK_WIDTH
        val QUAD: java.nio.FloatBuffer = ByteBuffer.allocateDirect(8 * 4).order(ByteOrder.nativeOrder()).asFloatBuffer()
            .apply { put(floatArrayOf(-1f, -1f, 1f, -1f, -1f, 1f, 1f, 1f)); position(0) }

        // The shaders below are written once for both languages: these are what differs
        const val ES2_VERTEX = """
            #define IN attribute
            #define OUT varying
        """
        const val ES3_VERTEX = """#version 300 es
            #define IN in
            #define OUT out
        """
        const val ES2_FRAGMENT = """
            #extension GL_OES_EGL_image_external : require
            #ifdef GL_FRAGMENT_PRECISION_HIGH
            precision highp float;
            #else
            precision mediump float;
            #endif
            #define IN varying
            #define COLOUR gl_FragColor
            uniform samplerExternalOES uTex;
            vec3 camera(vec2 t) { return texture2D(uTex, t).rgb; }
        """
        const val ES3_FRAGMENT = """#version 300 es
            #extension GL_OES_EGL_image_external_essl3 : require
            #extension GL_EXT_YUV_target : require
            precision highp float;
            #define IN in
            #define COLOUR colour
            out vec4 colour;
            uniform highp __samplerExternal2DY2YEXT uTex;
            uniform mat3 uToRgb;
            uniform vec3 uYuvOffset;
            vec3 camera(vec2 t) { return clamp(uToRgb * (texture(uTex, t).xyz - uYuvOffset), 0.0, 1.0); }
        """

        // vPic: where this pixel is in the picture (GL's own space, up is 1), through the magnify window. vTex: where that is in the
        // camera's texture, by the SurfaceTexture's matrix (the turn to upright and GL's flip).
        const val VERTEX = """
            IN vec2 aPos;
            uniform mat4 uMat;
            uniform vec2 uOff;
            uniform float uScale;
            OUT vec2 vPic;
            OUT vec2 vTex;
            void main() {
                gl_Position = vec4(aPos, 0.0, 1.0);
                vPic = uOff + (aPos * 0.5 + 0.5) * uScale;
                vTex = (uMat * vec4(vPic, 0.0, 1.0)).xy;
            }"""

        const val PLAIN = """
            IN vec2 vPic;
            IN vec2 vTex;
            void main() { COLOUR = vec4(camera(vTex), 1.0); }"""

        // cinema_tint's judgement: peaking is both Sobel gradients on a BT.601 grey (each held to 255, then their mean) past a
        // threshold; zebras are black diagonal stripes, 4 px and 4 px, where BT.709 luma reaches the level. The edge paints over the stripes.
        const val FULL = """
            IN vec2 vPic;
            IN vec2 vTex;
            uniform mat4 uMat;
            uniform vec2 uStep;
            uniform float uEdgeFrom;
            uniform vec3 uEdgeColour;
            uniform float uEdgeMix;
            uniform float uZebraFrom;
            uniform float uZebraMix;
            uniform vec2 uOutSize;

            float grey(vec2 p) {
                return dot(camera((uMat * vec4(p, 0.0, 1.0)).xy), vec3(0.299, 0.587, 0.114)) * 255.0;
            }

            void main() {
                vec3 c = camera(vTex);
                vec3 o = c;
                if (uZebraMix > 0.0) {
                    float luma = dot(c, vec3(0.2126, 0.7152, 0.0722)) * 255.0;
                    float x = floor(gl_FragCoord.x);
                    float y = uOutSize.y - 1.0 - floor(gl_FragCoord.y);
                    bool stripe = mod(floor((x + y) / 4.0), 2.0) < 1.0;
                    if (stripe && luma >= uZebraFrom - 0.5) o = mix(o, vec3(0.0), uZebraMix);
                }
                if (uEdgeMix > 0.0) {
                    vec2 sx = vec2(uStep.x, 0.0);
                    vec2 sy = vec2(0.0, uStep.y);
                    float a = grey(vPic - sx - sy);
                    float b = grey(vPic - sy);
                    float cc = grey(vPic + sx - sy);
                    float d = grey(vPic - sx);
                    float f = grey(vPic + sx);
                    float g = grey(vPic - sx + sy);
                    float h = grey(vPic + sy);
                    float i = grey(vPic + sx + sy);
                    float gx = min(abs((cc - a) + 2.0 * (f - d) + (i - g)), 255.0);
                    float gy = min(abs((g - a) + 2.0 * (h - b) + (i - cc)), 255.0);
                    if (gx * 0.5 + gy * 0.5 > uEdgeFrom) o = mix(o, uEdgeColour, uEdgeMix);
                }
                COLOUR = vec4(o, 1.0);
            }"""
    }
}

internal class PreviewProbe(
    private val report: (Int, ByteBuffer?) -> Unit = { _, _ -> },
    private val sample: () -> ByteBuffer?,
) {
    private var lastTimestamp = Long.MIN_VALUE
    private var frames = 0
    private var remaining = 3
    private var green: Int? = null

    fun failed(timestampNs: Long): Boolean {
        if (remaining == 0 || timestampNs == lastTimestamp) return false
        lastTimestamp = timestampNs
        if (++frames <= WARMUP) return false
        val pixels = sample()
        if (frames == WARMUP + 1) report(frames, pixels)
        val colour = pixels?.let(::zeroYuvGreen)
        if (colour == null || (green != null && green != colour)) {
            remaining = 0
            return false
        }
        green = colour
        return --remaining == 0
    }

    private companion object {
        const val WARMUP = 3
    }
}

// Green from zero Y, U and V in BT.601 (both ranges) or BT.709 (limited and full).
private val ZERO_YUV_GREENS = intArrayOf(136, 77, 84)
private const val TOLERANCE = 2

internal fun zeroYuvGreen(rgba: ByteBuffer): Int? {
    if (rgba.remaining() == 0 || rgba.remaining() % 4 != 0) return null
    fun channel(i: Int) = rgba.get(i).toInt() and 255
    val first = channel(rgba.position() + 1)
    val green = ZERO_YUV_GREENS.firstOrNull { abs(first - it) <= TOLERANCE } ?: return null
    for (i in rgba.position() until rgba.limit() step 4) {
        if (channel(i) > TOLERANCE || abs(channel(i + 1) - green) > TOLERANCE || channel(i + 2) > TOLERANCE) return null
    }
    return green
}
