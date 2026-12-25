package com.telescope

import android.opengl.GLES11Ext
import android.opengl.GLES20
import android.opengl.GLES30
import java.io.ByteArrayOutputStream
import java.nio.ByteBuffer
import java.nio.ByteOrder
import java.util.Base64
import java.util.zip.InflaterInputStream
import kotlinx.serialization.Serializable
import kotlinx.serialization.Transient
import kotlinx.serialization.json.Json

/** What a computer that can't keep up wants drawn into the picture before it is encoded: its own shaders, one step after the other (docs/development/protocol.md, `draw`). */
@Serializable
class StepList(
    val width: Int,  // the picture turned upright, which is how the steps see it
    val height: Int,
    val there: List<Float>,  // from a place in the upright picture to the camera's: x = a * u + b * v + c, y = d * u + e * v + f
    val back: List<Float>,
    val steps: List<Step>,
) {
    @Serializable
    class Step(val vertex: String, val passes: List<Pass>, val pictures: List<Picture>, val params: String, val last: Boolean) {
        val paramBytes: ByteArray by lazy { Base64.getDecoder().decode(params) }
    }

    /** [source]: empty for a pass that isn't needed now and reads as black; [soft]: kept in half floats; [textures]: by the shader's name what it is, `input`, `last`, `passK` or `pictureK`; [blocks]: `frame` or `params`. */
    @Serializable
    class Pass(val source: String, val width: Int, val height: Int, val soft: Boolean = false, val textures: Map<String, String>, val blocks: Map<String, String>)

    /** [rgba]: empty for one the list before it had, known by its [id]. */
    @Serializable
    class Picture(val width: Int, val height: Int, val id: String, private val rgba: String) {
        @Transient private var same: Picture? = null
        val bytes: ByteArray by lazy { same?.bytes ?: Base64.getDecoder().decode(rgba) }

        fun find(had: List<Picture>) {
            if (rgba.isEmpty()) same = had.firstOrNull { it.id == id }?.let { it.same ?: it }
        }
    }

    /** What its cost and its textures come from: the shaders and the sizes, without the settings. */
    val shape: Any by lazy { listOf(width, height, steps.map { s -> listOf(s.vertex, s.last, s.passes.map { listOf(it.source, it.width, it.height, it.soft) }) }) }

    /** The number the pictures drawn with it are marked with. */
    var id = 0
        private set

    private fun sound(): Boolean {
        fun side(n: Int) = n in 1..MAX_SIDE
        return side(width) && side(height) && there.size == 6 && back.size == 6 && steps.size in 1..MAX_STEPS && steps.all { step ->
            step.passes.size in 1..MAX_PASSES && step.pictures.size <= MAX_PICTURES && step.paramBytes.size <= MAX_PARAMS &&
                step.passes.all { side(it.width) && side(it.height) } &&
                step.pictures.all { side(it.width) && side(it.height) && it.bytes.size == it.width * it.height * 4 }
        }
    }

    companion object {
        private const val MAX_SIDE = 4096
        private const val MAX_STEPS = 16
        private const val MAX_PASSES = 9
        private const val MAX_PICTURES = 4
        private const val MAX_PARAMS = 4096
        private const val MAX_BYTES = 4 * 1024 * 1024
        private val json = Json { ignoreUnknownKeys = true }

        /** The list in a `draw` control, null for one that is broken, too big or needs a picture that [before] doesn't have. */
        fun parse(id: Int, text: String, before: StepList? = null): StepList? = try {
            val out = ByteArrayOutputStream()
            InflaterInputStream(Base64.getDecoder().decode(text).inputStream()).use { from ->
                val part = ByteArray(64 * 1024)
                while (true) {
                    val n = from.read(part)
                    if (n < 0) break
                    out.write(part, 0, n)
                    require(out.size() <= MAX_BYTES)
                }
            }
            val had = before?.steps.orEmpty().flatMap { it.pictures }
            json.decodeFromString(serializer(), out.toString("UTF-8")).also { list -> list.steps.forEach { s -> s.pictures.forEach { it.find(had) } } }.takeIf { it.sound() }?.also { it.id = id }
        } catch (_: Exception) { null }

        /** Whether the phone has room to draw for the computer: not once it's warm or its battery runs low. [was] keeps it from going back and forth. */
        fun allowed(thermalStatus: Int, battery: Int, charging: Boolean, was: Boolean): Boolean =
            thermalStatus < 2 && (charging || battery >= if (was) 20 else 25)
    }
}

/** Which list each picture on its way through the encoder was drawn with, by its time. */
class DrewLog {
    private val drawn = ArrayDeque<Pair<Long, Int>>()

    @Synchronized fun put(timeUs: Long, id: Int) {
        drawn.addLast(timeUs to id)
        if (drawn.size > 64) drawn.removeFirst()
    }

    @Synchronized fun clear() = drawn.clear()

    // An encoder that puts its own times on pictures gets the newest answer, which is only wrong while it changes
    @Synchronized fun of(timeUs: Long): Int = (drawn.lastOrNull { it.first == timeUs } ?: drawn.lastOrNull())?.second ?: 0
}

/** Draws a [StepList] with OpenGL ES 3. [build] can run on another thread with a context that shares objects with the drawing one; the rest is the drawing thread's. */
class StepPlayer {
    class Built(val list: StepList, val programs: List<List<Int>>, val pictures: List<List<Int>>, val buffers: List<Int>)

    private val programs = HashMap<String, Int>()
    private var now: Built? = null
    private var fromCamera = 0
    private var fromRaw = 0  // the camera's picture before any conversion, 0 where the driver can't
    private var toEncoder = 0
    private var frameBuffer = 0
    private var frameInfo = 0
    private var spare = IntArray(2)
    private var passed: List<IntArray> = emptyList()
    private var kept: Map<Int, IntArray> = emptyMap()
    private var shape: Any? = null
    private var number = 0
    private var lastNs = 0L
    private var startNs = 0L

    val ready: Boolean get() = now != null
    val id: Int get() = now?.list?.id ?: 0

    /** Whether the camera's picture can be read as it is, for a conversion of our own. */
    val readsRaw: Boolean get() = fromRaw != 0

    /** What every picture needs, on the drawing thread before the first. */
    fun open() {
        fromCamera = link(PLACED, CAMERA)
        toEncoder = link(PLACED, PICTURE)
        val extensions = GLES20.glGetString(GLES20.GL_EXTENSIONS).orEmpty().split(' ')
        if ("GL_EXT_YUV_target" in extensions) fromRaw = try { link(PLACED, RAW) } catch (_: IllegalStateException) { 0 }
    }

    /** The camera's picture onto the encoder's surface as it is, with [conversion] in place of the sampler's own. */
    fun plain(camera: Int, width: Int, height: Int, conversion: YuvConversion?) = camera(camera, AS_IT_IS, 0, width, height, 1f, conversion)

    private fun camera(camera: Int, turn: List<Float>, to: Int, width: Int, height: Int, top: Float, conversion: YuvConversion?) {
        val program = if (conversion != null) fromRaw else fromCamera
        GLES20.glUseProgram(program)
        conversion?.let {
            GLES20.glUniformMatrix3fv(GLES20.glGetUniformLocation(program, "toRgb"), 1, false, it.matrix, 0)
            GLES20.glUniform3fv(GLES20.glGetUniformLocation(program, "offset"), 1, it.offset, 0)
        }
        placed(program, GLES11Ext.GL_TEXTURE_EXTERNAL_OES, camera, turn, to, width, height, top)
    }

    /** Everything [list] needs on the card, made before it is shown so no picture waits for it. [go] is asked before each shader, which can take a phone a while. */
    fun build(list: StepList, go: () -> Boolean): Built {
        val built = Built(
            list,
            list.steps.map { step -> step.passes.map { pass ->
                if (pass.source.isEmpty()) return@map 0
                programs.getOrPut(step.vertex + pass.source) { check(go()) { "stopped" }; link(step.vertex, pass.source) }
            } },
            list.steps.map { step -> step.pictures.map { texture(it.width, it.height, ByteBuffer.wrap(it.bytes).direct()) } },
            list.steps.map { buffer(it.paramBytes) },
        )
        check(GLES20.glGetError() == GLES20.GL_NO_ERROR) { "building the steps" }
        GLES20.glFinish()  // the drawing context only sees what is finished
        return built
    }

    fun show(built: Built?) {
        val old = now
        now = built
        old?.let(::drop)
        val list = built?.list ?: return
        if (list.shape == shape) return
        shape = list.shape
        (listOf(spare) + passed + kept.values).forEach { if (it.isNotEmpty()) GLES20.glDeleteTextures(it.size, it, 0) }
        spare = IntArray(2) { texture(list.width, list.height, null) }
        passed = list.steps.map { s -> IntArray(s.passes.size - 1) {
            val pass = s.passes[it]
            if (pass.source.isEmpty()) texture(1, 1, ByteBuffer.allocateDirect(4)) else texture(pass.width, pass.height, null, pass.soft)
        } }
        kept = list.steps.indices.filter { list.steps[it].last }.associateWith { IntArray(2) { texture(list.width, list.height, null) } }
        lastNs = 0
    }

    /** Lets go of a list that isn't shown. */
    fun drop(old: Built) {
        old.pictures.flatten().takeIf { it.isNotEmpty() }?.let { GLES20.glDeleteTextures(it.size, it.toIntArray(), 0) }
        old.buffers.filter { it != 0 }.takeIf { it.isNotEmpty() }?.let { GLES20.glDeleteBuffers(it.size, it.toIntArray(), 0) }
    }

    /** The camera's picture through every step and out to the encoder's surface, which is bound as framebuffer 0. */
    fun draw(camera: Int, width: Int, height: Int, timeNs: Long, conversion: YuvConversion?) {
        val list = now?.list ?: return
        prepare()
        camera(camera, list.there, spare[0], list.width, list.height, -1f, conversion)
        val drawn = through(timeNs)
        GLES20.glBindFramebuffer(GLES20.GL_FRAMEBUFFER, 0)
        placed(toEncoder, GLES20.GL_TEXTURE_2D, drawn, list.back, 0, width, height, 1f)
        val error = GLES20.glGetError()
        check(error == GLES20.GL_NO_ERROR) { "drawing the steps: $error" }
    }

    private fun prepare() {
        if (frameBuffer == 0) {
            frameBuffer = IntArray(1).also { GLES20.glGenFramebuffers(1, it, 0) }[0]
            frameInfo = buffer(ByteArray(32))
        }
        GLES20.glBindFramebuffer(GLES20.GL_FRAMEBUFFER, frameBuffer)
    }

    /** What [built] takes on this phone in milliseconds, tried on empty pictures in the context it was built in. For a player of its own. */
    fun trial(built: Built, go: () -> Boolean): Double {
        show(built)
        prepare()
        // The first has the driver finish its programs, which no later picture waits for
        val times = List(4) {
            check(go()) { "stopped" }
            val began = System.nanoTime()
            through(1 + it * 33_000_000L)
            GLES20.glFinish()
            (System.nanoTime() - began) / 1e6
        }
        (listOf(spare) + passed + kept.values).forEach { if (it.isNotEmpty()) GLES20.glDeleteTextures(it.size, it, 0) }
        GLES20.glDeleteFramebuffers(1, intArrayOf(frameBuffer), 0)
        GLES20.glDeleteBuffers(1, intArrayOf(frameInfo), 0)
        val error = GLES20.glGetError()
        check(error == GLES20.GL_NO_ERROR) { "trying the steps: $error" }
        return times.drop(1).sorted()[1]
    }

    // The picture in spare[0] through every step; the texture it ends up in
    private fun through(timeNs: Long): Int {
        val built = now!!
        val list = built.list
        if (startNs == 0L) startNs = timeNs
        val hasLast = lastNs != 0L && timeNs - lastNs in 0 until LAST_MAX_AGE_NS
        lastNs = timeNs
        number++
        var input = spare[0]
        val info = ByteBuffer.allocateDirect(32).order(ByteOrder.nativeOrder())
        info.putFloat(list.width.toFloat()).putFloat(list.height.toFloat()).putFloat(shaderSeconds(timeNs - startNs)).putInt(number).putInt(0).putInt(if (hasLast) 1 else 0).rewind()
        GLES20.glBindBuffer(GLES30.GL_UNIFORM_BUFFER, frameInfo)
        GLES20.glBufferData(GLES30.GL_UNIFORM_BUFFER, 32, info, GLES20.GL_DYNAMIC_DRAW)
        GLES30.glBindBufferBase(GLES30.GL_UNIFORM_BUFFER, FRAME, frameInfo)
        list.steps.forEachIndexed { i, step ->
            val own = kept[i]
            val output = own?.get(number and 1) ?: spare.first { it != input }
            if (built.buffers[i] != 0) GLES30.glBindBufferBase(GLES30.GL_UNIFORM_BUFFER, PARAMS, built.buffers[i])
            step.passes.forEachIndexed { k, pass ->
                val program = built.programs[i][k]
                if (program == 0) return@forEachIndexed
                GLES20.glUseProgram(program)
                pass.blocks.forEach { (name, what) ->
                    GLES30.glUniformBlockBinding(program, GLES30.glGetUniformBlockIndex(program, name), if (what == "params") PARAMS else FRAME)
                }
                pass.textures.entries.forEachIndexed { unit, (name, what) ->
                    val nth = what.last().digitToIntOrNull() ?: 0
                    bind(unit, GLES20.GL_TEXTURE_2D, when {
                        what.startsWith("pass") -> passed[i][nth]
                        what.startsWith("picture") -> built.pictures[i][nth]
                        what == "last" -> own?.get(number + 1 and 1) ?: input
                        else -> input
                    })
                    GLES20.glUniform1i(GLES20.glGetUniformLocation(program, name), unit)
                }
                into(if (k == step.passes.size - 1) output else passed[i][k], pass.width, pass.height)
                GLES20.glDrawArrays(GLES20.GL_TRIANGLES, 0, 3)
            }
            input = output
        }
        return input
    }

    private fun into(texture: Int, width: Int, height: Int) {
        if (texture != 0) GLES20.glFramebufferTexture2D(GLES20.GL_FRAMEBUFFER, GLES20.GL_COLOR_ATTACHMENT0, GLES20.GL_TEXTURE_2D, texture, 0)
        GLES20.glViewport(0, 0, width, height)
    }

    // A whole picture copied to another place; [top] is which way up the target is: 1 for a surface, whose first row is the lowest, -1 for a texture
    private fun placed(program: Int, kind: Int, from: Int, turn: List<Float>, to: Int, width: Int, height: Int, top: Float) {
        into(to, width, height)
        GLES20.glUseProgram(program)
        bind(0, kind, from)
        GLES20.glUniform1i(GLES20.glGetUniformLocation(program, "from"), 0)
        GLES20.glUniform1f(GLES20.glGetUniformLocation(program, "top"), top)
        GLES20.glUniform3f(GLES20.glGetUniformLocation(program, "across"), turn[0], turn[1], turn[2])
        GLES20.glUniform3f(GLES20.glGetUniformLocation(program, "down"), turn[3], turn[4], turn[5])
        GLES20.glDrawArrays(GLES20.GL_TRIANGLES, 0, 3)
    }

    private fun bind(unit: Int, kind: Int, texture: Int) {
        GLES20.glActiveTexture(GLES20.GL_TEXTURE0 + unit)
        GLES20.glBindTexture(kind, texture)
    }

    private fun texture(width: Int, height: Int, pixels: ByteBuffer?, soft: Boolean = false): Int {
        val id = IntArray(1).also { GLES20.glGenTextures(1, it, 0) }[0]
        GLES20.glBindTexture(GLES20.GL_TEXTURE_2D, id)
        for (filter in listOf(GLES20.GL_TEXTURE_MIN_FILTER, GLES20.GL_TEXTURE_MAG_FILTER)) GLES20.glTexParameteri(GLES20.GL_TEXTURE_2D, filter, GLES20.GL_LINEAR)
        for (wrap in listOf(GLES20.GL_TEXTURE_WRAP_S, GLES20.GL_TEXTURE_WRAP_T)) GLES20.glTexParameteri(GLES20.GL_TEXTURE_2D, wrap, GLES20.GL_CLAMP_TO_EDGE)
        GLES20.glTexImage2D(GLES20.GL_TEXTURE_2D, 0, if (soft) GLES30.GL_RGBA16F else GLES30.GL_RGBA8, width, height, 0, GLES20.GL_RGBA,
            if (soft) GLES30.GL_HALF_FLOAT else GLES20.GL_UNSIGNED_BYTE, pixels)
        return id
    }

    private fun buffer(bytes: ByteArray): Int {
        if (bytes.isEmpty()) return 0
        val id = IntArray(1).also { GLES20.glGenBuffers(1, it, 0) }[0]
        GLES20.glBindBuffer(GLES30.GL_UNIFORM_BUFFER, id)
        GLES20.glBufferData(GLES30.GL_UNIFORM_BUFFER, bytes.size, ByteBuffer.wrap(bytes).direct(), GLES20.GL_STATIC_DRAW)
        return id
    }

    private fun ByteBuffer.direct(): ByteBuffer = ByteBuffer.allocateDirect(remaining()).also { it.put(this); it.rewind() }

    private companion object {
        val AS_IT_IS = listOf(1f, 0f, 0f, 0f, 1f, 0f)
        const val FRAME = 0
        const val PARAMS = 1
        // core::shader's HISTORY_MAX_AGE_NS
        const val LAST_MAX_AGE_NS = 250_000_000L
        const val PLACED = """#version 300 es
            uniform float top;
            uniform vec3 across;
            uniform vec3 down;
            out vec2 at;
            void main() {
                vec2 uv = vec2(float((gl_VertexID << 1) & 2), float(gl_VertexID & 2));
                gl_Position = vec4(uv.x * 2.0 - 1.0, (1.0 - uv.y * 2.0) * top, 0.0, 1.0);
                at = vec2(dot(across, vec3(uv, 1.0)), dot(down, vec3(uv, 1.0)));
            }"""
        const val CAMERA = """#version 300 es
            #extension GL_OES_EGL_image_external_essl3 : require
            precision highp float;
            uniform samplerExternalOES from;
            in vec2 at;
            out vec4 colour;
            void main() { colour = vec4(texture(from, at).rgb, 1.0); }"""
        const val RAW = """#version 300 es
            #extension GL_OES_EGL_image_external_essl3 : require
            #extension GL_EXT_YUV_target : require
            precision highp float;
            uniform highp __samplerExternal2DY2YEXT from;
            uniform mat3 toRgb;
            uniform vec3 offset;
            in vec2 at;
            out vec4 colour;
            void main() { colour = vec4(clamp(toRgb * (texture(from, at).xyz - offset), 0.0, 1.0), 1.0); }"""
        const val PICTURE = """#version 300 es
            precision highp float;
            uniform sampler2D from;
            in vec2 at;
            out vec4 colour;
            void main() { colour = vec4(texture(from, at).rgb, 1.0); }"""
    }
}

private const val SHADER_LAP_NS = 2 * 3600 * 1_000_000_000L

/** A stream's age as the seconds a shader gets, as the computer's pipeline.rs counts them: from four hours on it repeats the hours from two to four, as a float gets too coarse. */
internal fun shaderSeconds(ageNs: Long): Float =
    ((if (ageNs < 2 * SHADER_LAP_NS) ageNs else SHADER_LAP_NS + ageNs % SHADER_LAP_NS) / 1e9).toFloat()

/** A linked program, or an exception with what the driver said. */
internal fun link(vertex: String, fragment: String): Int {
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
