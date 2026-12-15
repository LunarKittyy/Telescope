package com.telescope

import java.util.concurrent.TimeUnit
import java.util.concurrent.locks.ReentrantLock
import kotlin.concurrent.withLock
import kotlin.math.pow

// Control groups shared between the phone UI and the computer; desktop-only settings have no group.
enum class ControlGroup(val wire: String) {
    EXPOSURE("exposure"),
    WB("wb"),
    FOCUS("focus"),
    ZOOM("zoom"),
    LENS("lens");

    companion object {
        fun fromWire(name: String): ControlGroup? = entries.firstOrNull { it.wire == name }
        fun zeroRevsWire(): Map<String, Int> = entries.associate { it.wire to 0 }
        fun defaultOriginWire(): Map<String, String> = entries.associate { it.wire to ControlOrigin.COMPUTER.wire }
    }
}

// Who made the last change to a control group.
enum class ControlOrigin(val wire: String) {
    PHONE("phone"),
    COMPUTER("computer"),
}

// Current values, revisions, origins, locks and availability for the phone UI.
data class PhoneControlState(
    val camera: CameraEntry?,
    val autoExposure: Boolean,
    val iso: Int?,
    val shutterNs: Long?,
    val frameIso: Int?,
    val frameShutterNs: Long?,
    val aeComp: Int,
    val wbMode: String,
    val wbKelvin: Int?,
    val wbTint: Float?,
    val focusMode: String,
    val focusDistance: Float,
    val lensFocus: Float?,
    val zoom: ZoomRequest,
    val revs: Map<ControlGroup, Int>,
    val origin: Map<ControlGroup, ControlOrigin>,
    val locked: Set<ControlGroup>,
    val enabled: Boolean,
)

// Snapshot of camera control values needed by PhoneControls for lock checks, side effects and UI state.
data class TargetSnapshot(
    val camera: CameraEntry?,
    val iso: Int?,
    val shutterNs: Long?,
    val frameIso: Int?,
    val frameShutterNs: Long?,
    val aeComp: Int,
    val wbMode: String,
    val wbKelvin: Int?,
    val wbTint: Float?,
    val focusMode: String,
    val focusDistance: Float,
    val lensFocus: Float?,
    val hasMeterPoint: Boolean,
    val zoom: ZoomRequest,
)

// Camera operations driven by PhoneControls; implemented by CameraStreamService and faked in unit tests.
interface ControlTarget {
    fun cameras(): List<CameraEntry>
    fun snapshot(): TargetSnapshot
    fun switchCamera(entry: CameraEntry, clearMeterPoint: Boolean)
    fun switchResolution(width: Int, height: Int)
    fun setIso(iso: Int)
    fun setShutter(ns: Long)
    fun setExposure(iso: Int, ns: Long)
    fun setAuto()
    fun setAeComp(steps: Int)
    fun setMeterPoint(x: Float, y: Float, size: Float): Boolean
    fun setWbAuto()
    fun setWbGains(r: Float, ge: Float, go: Float, b: Float)
    fun setWbKelvin(kelvin: Int, tint: Float, gains: FloatArray)
    fun holdWb(): Boolean
    fun setFocusMode(mode: String, clearMeterPoint: Boolean)
    fun setFocusDistance(diopters: Float)
    fun setFocusPoint(x: Float, y: Float, size: Float, alsoMeter: Boolean): Boolean
    fun setZoom(zoom: ZoomRequest)
    fun setLowLight(on: Boolean)
    fun setOis(on: Boolean)
    fun setJpegQuality(quality: Int)
    fun setFpsTarget(fps: Int)
    fun setBitrate(bps: Int)
    fun setCleanVideo(on: Boolean)
    fun setNrMode(mode: Int)
    fun setEdgeMode(mode: Int)
    fun setBlackLevelLock(on: Boolean)
    fun setTorch(on: Boolean)
    fun setCameraOn(on: Boolean)
    fun requestKeyFrame()
}

// Parsed GET /v1/changes query (?revs=<e>,<w>,<f>,<z>,<l>&locks=<comma list>); null revs answers immediately.
internal data class ChangesQuery(val revs: IntArray?, val locks: Set<String>) {
    companion object {
        fun parse(query: String): ChangesQuery {
            val rawRevs = MjpegServer.queryParam(query, "revs")?.let(::decodeCommas)
            val parsedRevs = rawRevs?.split(',')?.takeIf { it.size == ControlGroup.entries.size }?.let { parts ->
                val out = IntArray(parts.size)
                for (i in parts.indices) {
                    out[i] = parts[i].toIntOrNull() ?: return@let null
                }
                out
            }
            val rawLocks = MjpegServer.queryParam(query, "locks")?.let(::decodeCommas).orEmpty()
            val locks = rawLocks.split(',').filter { it.isNotEmpty() }.toSet()
            return ChangesQuery(parsedRevs, locks)
        }

        private fun decodeCommas(text: String): String = text.replace("%2C", ",", ignoreCase = true)
    }
}

// Serialized control handler shared by HTTP /v1/control and the phone UI.
class PhoneControls(
    private val target: ControlTarget,
    initialEnabled: Boolean = true,
    private val clock: () -> Long = IntervalClock::nowMs,
) {
    private val lock = ReentrantLock()
    private val changed = lock.newCondition()
    private val revs = IntArray(ControlGroup.entries.size)
    private val origins = Array(ControlGroup.entries.size) { ControlOrigin.COMPUTER }
    private val locked = mutableSetOf<ControlGroup>()
    private var enabled = initialEnabled
    private var closed = false
    private val listeners = mutableSetOf<(PhoneControlState) -> Unit>()

    // Apply a control as the phone, going through the same lock checks and revision bumps as HTTP.
    fun apply(action: String, params: Map<String, String> = emptyMap()): ControlResult =
        execute(params + ("action" to action), ControlOrigin.PHONE)

    // Apply a control from HTTP /v1/control (subject to locks and optional stale rev checks).
    fun handleHttp(params: Map<String, String>): ControlResult =
        execute(params, ControlOrigin.COMPUTER)

    // Lock or unlock a control group from the phone UI; wakes /v1/changes and notifies listeners.
    fun setLocked(group: ControlGroup, isLocked: Boolean) {
        val snapshot: PhoneControlState
        val notify: List<(PhoneControlState) -> Unit>
        lock.withLock {
            val moved = if (isLocked) locked.add(group) else locked.remove(group)
            if (!moved) return
            changed.signalAll()
            snapshot = stateLocked()
            notify = listeners.toList()
        }
        notify.forEach { it(snapshot) }
    }

    // Update whether phone UI controls are enabled for this stream; notifies listeners on change.
    fun setEnabled(isEnabled: Boolean) {
        val snapshot: PhoneControlState
        val notify: List<(PhoneControlState) -> Unit>
        lock.withLock {
            if (enabled == isEnabled) return
            enabled = isEnabled
            snapshot = stateLocked()
            notify = listeners.toList()
        }
        notify.forEach { it(snapshot) }
    }

    // Read the current values, revisions, origins, locks and enabled flag.
    fun state(): PhoneControlState = lock.withLock { stateLocked() }

    // Register a listener called when control values, revisions, locks or enabled state change.
    fun addListener(listener: (PhoneControlState) -> Unit) {
        lock.withLock { listeners += listener }
    }

    // Remove a previously registered change listener.
    fun removeListener(listener: (PhoneControlState) -> Unit) {
        lock.withLock { listeners -= listener }
    }

    // Current revisions, origins and locks as wire maps/lists for /v1/state and /v1/changes.
    fun changesSnapshot(): ChangesResult = lock.withLock { changesLocked() }

    // Long poll for GET /v1/changes: answers immediately if query differs, else holds up to timeoutMs.
    fun waitForChanges(
        query: String,
        timeoutMs: Long = CHANGES_TIMEOUT_MS,
        stillAllowed: () -> Boolean = { true },
    ): ChangesResult? {
        val parsed = ChangesQuery.parse(query)
        val deadlineMs = clock() + timeoutMs
        lock.withLock {
            while (!closed && stillAllowed() && matchesLocked(parsed)) {
                val remaining = deadlineMs - clock()
                if (remaining <= 0L) break
                try {
                    changed.await(minOf(remaining, POLL_SLICE_MS), TimeUnit.MILLISECONDS)
                } catch (_: InterruptedException) {
                    Thread.currentThread().interrupt()
                    return null
                }
            }
            if (closed) return null
            return changesLocked()
        }
    }

    // End this stream's control session and wake any waiting /v1/changes calls.
    fun close() {
        lock.withLock {
            closed = true
            locked.clear()
            listeners.clear()
            changed.signalAll()
        }
    }

    private fun execute(params: Map<String, String>, origin: ControlOrigin): ControlResult {
        var snapshot: PhoneControlState? = null
        var notify: List<(PhoneControlState) -> Unit> = emptyList()
        val result = lock.withLock {
            var bumped = false
            fun bump(group: ControlGroup) {
                revs[group.ordinal]++
                origins[group.ordinal] = origin
                bumped = true
            }
            val outcome = try {
                applyLocked(params, origin, ::bump)
            } catch (e: Exception) {
                err(e.message ?: "exception")
            }
            if (bumped) {
                changed.signalAll()
                snapshot = stateLocked()
                notify = listeners.toList()
            }
            outcome
        }
        snapshot?.let { snap -> notify.forEach { it(snap) } }
        return result
    }

    private fun applyLocked(
        params: Map<String, String>,
        origin: ControlOrigin,
        bump: (ControlGroup) -> Unit,
    ): ControlResult {
        val snap = target.snapshot()
        return when (val action = params["action"]) {
            "camera" -> {
                if (ControlGroup.LENS in locked) return lockedResult(ControlGroup.LENS)
                val id = params["id"] ?: return err("no id")
                val entry = target.cameras().find { it.id == id } ?: return err("unknown id $id")
                val cur = snap.camera
                val switching = cur == null || cur.id != entry.id
                val manualExp = snap.iso != null || snap.shutterNs != null
                val expDropped = switching && manualExp && !entry.supportsManualSensor
                val wbDropped = switching && snap.wbMode != WB_MODE_AUTO && !entry.supportsManualWB
                val focusDropped = switching && ((snap.focusMode == "manual" && !entry.supportsManualFocus) || snap.focusMode == "point")
                if (switching) {
                    if (ControlGroup.EXPOSURE in locked && expDropped) return lockedResult(ControlGroup.EXPOSURE)
                    if (ControlGroup.WB in locked && wbDropped) return lockedResult(ControlGroup.WB)
                    if (ControlGroup.FOCUS in locked && focusDropped) return lockedResult(ControlGroup.FOCUS)
                }
                checkStaleLocked(ControlGroup.LENS, params, origin)?.let { return it }
                if (!switching) return ControlResult(ok = true)
                val clearMeter = ControlGroup.EXPOSURE !in locked
                val meterCleared = clearMeter && snap.hasMeterPoint
                target.switchCamera(entry, clearMeter)
                bump(ControlGroup.LENS)
                if (expDropped || meterCleared) bump(ControlGroup.EXPOSURE)
                if (wbDropped) bump(ControlGroup.WB)
                if (focusDropped) bump(ControlGroup.FOCUS)
                ControlResult(ok = true)
            }
            "resolution" -> {
                val w = params["width"]?.toIntOrNull() ?: return err("bad width")
                val h = params["height"]?.toIntOrNull() ?: return err("bad height")
                if (w <= 0 || h <= 0) return err("bad size")
                val cam = snap.camera ?: return err("camera not ready")
                val (fw, fh) = CameraRequestSelection.closestSize(w, h, cam.supportedSizes.map { it.width to it.height })
                target.switchResolution(fw, fh)
                ControlResult(ok = true)
            }
            "exposure" -> {
                checkGroupLocked(ControlGroup.EXPOSURE, params, origin)?.let { return it }
                val cam = snap.camera ?: return err("camera not ready")
                val iso = params["iso"]?.toIntOrNull()?.let { CameraRequestSelection.fitIso(it, cam) }
                    ?: return err("bad iso")
                val ns = params["shutter"]?.toLongOrNull()?.let { CameraRequestSelection.fitShutter(it, cam) }
                    ?: return err("bad shutter")
                target.setExposure(iso, ns)
                bump(ControlGroup.EXPOSURE)
                ControlResult(ok = true)
            }
            "iso" -> {
                checkGroupLocked(ControlGroup.EXPOSURE, params, origin)?.let { return it }
                val cam = snap.camera ?: return err("camera not ready")
                val iso = params["value"]?.toIntOrNull()?.let { CameraRequestSelection.fitIso(it, cam) }
                    ?: return err("bad iso")
                target.setIso(iso)
                bump(ControlGroup.EXPOSURE)
                ControlResult(ok = true)
            }
            "shutter" -> {
                checkGroupLocked(ControlGroup.EXPOSURE, params, origin)?.let { return it }
                val cam = snap.camera ?: return err("camera not ready")
                val ns = params["value"]?.toLongOrNull()?.let { CameraRequestSelection.fitShutter(it, cam) }
                    ?: return err("bad shutter")
                target.setShutter(ns)
                bump(ControlGroup.EXPOSURE)
                ControlResult(ok = true)
            }
            "auto" -> {
                checkGroupLocked(ControlGroup.EXPOSURE, params, origin)?.let { return it }
                target.setAuto()
                bump(ControlGroup.EXPOSURE)
                ControlResult(ok = true)
            }
            "ae_comp" -> {
                checkGroupLocked(ControlGroup.EXPOSURE, params, origin)?.let { return it }
                val v = params["value"]?.toIntOrNull() ?: return err("bad value")
                val cam = snap.camera ?: return err("camera not ready")
                target.setAeComp(CameraRequestSelection.fitAeComp(v, cam))
                bump(ControlGroup.EXPOSURE)
                ControlResult(ok = true)
            }
            "meter_point" -> {
                checkGroupLocked(ControlGroup.EXPOSURE, params, origin)?.let { return it }
                val x = params["x"].finite() ?: return err("bad x")
                val y = params["y"].finite() ?: return err("bad y")
                val size = params["size"].finite() ?: 0.1f
                if (!target.setMeterPoint(x, y, size)) return err("this lens can't meter on a point")
                bump(ControlGroup.EXPOSURE)
                ControlResult(ok = true)
            }
            "wb_gains" -> {
                checkGroupLocked(ControlGroup.WB, params, origin)?.let { return it }
                val r = params["r"].finite() ?: return err("bad r")
                val ge = params["ge"].finite() ?: return err("bad ge")
                val go = params["go"].finite() ?: return err("bad go")
                val b = params["b"].finite() ?: return err("bad b")
                if (!listOf(r, ge, go, b).all(CameraRequestSelection::validWbGain)) return err("bad gains")
                target.setWbGains(r, ge, go, b)
                bump(ControlGroup.WB)
                ControlResult(ok = true)
            }
            "wb_kelvin" -> {
                checkGroupLocked(ControlGroup.WB, params, origin)?.let { return it }
                val kelvin = params["kelvin"]?.toIntOrNull()?.coerceIn(WB_MIN_K, WB_MAX_K)
                    ?: return err("bad kelvin")
                val tint = if ("tint" in params) {
                    params["tint"].finite()?.coerceIn(WB_TINT_MIN, WB_TINT_MAX) ?: return err("bad tint")
                } else {
                    0f
                }
                val gains = kelvinToRggb(kelvin.toDouble(), tint.toDouble())
                target.setWbKelvin(kelvin, tint, gains)
                bump(ControlGroup.WB)
                ControlResult(ok = true)
            }
            "wb_hold" -> {
                checkGroupLocked(ControlGroup.WB, params, origin)?.let { return it }
                if (!target.holdWb()) return err("no_measurement")
                bump(ControlGroup.WB)
                ControlResult(ok = true)
            }
            "wb_auto" -> {
                checkGroupLocked(ControlGroup.WB, params, origin)?.let { return it }
                target.setWbAuto()
                bump(ControlGroup.WB)
                ControlResult(ok = true)
            }
            "focus_mode" -> {
                checkGroupLocked(ControlGroup.FOCUS, params, origin)?.let { return it }
                val mode = params["value"] ?: return err("no value")
                if (mode != "continuous" && mode != "manual") return err("bad mode")
                val clearMeter = ControlGroup.EXPOSURE !in locked
                val meterCleared = clearMeter && snap.hasMeterPoint
                target.setFocusMode(mode, clearMeter)
                bump(ControlGroup.FOCUS)
                if (meterCleared) bump(ControlGroup.EXPOSURE)
                ControlResult(ok = true)
            }
            "focus_distance" -> {
                checkGroupLocked(ControlGroup.FOCUS, params, origin)?.let { return it }
                val d = params["value"].finite() ?: return err("bad distance")
                val cam = snap.camera ?: return err("camera not ready")
                target.setFocusDistance(CameraRequestSelection.fitFocusDistance(d, cam))
                bump(ControlGroup.FOCUS)
                ControlResult(ok = true)
            }
            "focus_point" -> {
                val focusLocked = ControlGroup.FOCUS in locked
                val expLocked = ControlGroup.EXPOSURE in locked
                if (focusLocked && expLocked) return lockedResult(ControlGroup.FOCUS)
                if (!focusLocked) checkStaleLocked(ControlGroup.FOCUS, params, origin)?.let { return it }
                val x = params["x"].finite() ?: return err("bad x")
                val y = params["y"].finite() ?: return err("bad y")
                val size = params["size"].finite() ?: 0.1f
                if (focusLocked) {
                    if (!target.setMeterPoint(x, y, size)) return lockedResult(ControlGroup.FOCUS)
                    bump(ControlGroup.EXPOSURE)
                    ControlResult(ok = true)
                } else {
                    val cam = snap.camera ?: return err("camera not ready")
                    val alsoMeter = !expLocked
                    if (!target.setFocusPoint(x, y, size, alsoMeter)) return err("this lens can't focus on a point")
                    bump(ControlGroup.FOCUS)
                    if (alsoMeter && ((cam.maxAeRegions > 0 && snap.iso == null) || snap.hasMeterPoint)) {
                        bump(ControlGroup.EXPOSURE)
                    }
                    ControlResult(ok = true)
                }
            }
            "zoom" -> {
                checkGroupLocked(ControlGroup.ZOOM, params, origin)?.let { return it }
                val ratio = params["ratio"].finite() ?: return err("bad ratio")
                val crop = params["crop"].finite() ?: return err("bad crop")
                val x = params["x"].finite() ?: return err("bad x")
                val y = params["y"].finite() ?: return err("bad y")
                target.setZoom(ZoomRequest(ratio.coerceAtLeast(1f), crop.coerceAtLeast(1f), x.coerceIn(0f, 1f), y.coerceIn(0f, 1f)))
                bump(ControlGroup.ZOOM)
                ControlResult(ok = true)
            }
            "low_light" -> {
                target.setLowLight(params["value"] == "1")
                ControlResult(ok = true)
            }
            "ois" -> {
                target.setOis(params["value"] == "1")
                ControlResult(ok = true)
            }
            "jpeg_quality" -> {
                val q = params["value"]?.toIntOrNull() ?: return err("bad value")
                target.setJpegQuality(q.coerceIn(1, 100))
                ControlResult(ok = true)
            }
            "fps_target" -> {
                val fps = params["value"]?.toIntOrNull() ?: return err("bad value")
                target.setFpsTarget(fps.coerceIn(1, 120))
                ControlResult(ok = true)
            }
            "bitrate" -> {
                val bps = params["value"]?.toIntOrNull() ?: return err("bad value")
                val dynamic = bps == H264Stream.DYNAMIC
                target.setBitrate(if (dynamic) bps else bps.coerceAtLeast(0))
                ControlResult(ok = true)
            }
            "clean_video" -> {
                target.setCleanVideo(params["value"] == "1")
                ControlResult(ok = true)
            }
            "nr_mode" -> {
                val m = params["value"]?.toIntOrNull() ?: return err("bad value")
                target.setNrMode(m.coerceIn(0, 4))
                ControlResult(ok = true)
            }
            "edge_mode" -> {
                val m = params["value"]?.toIntOrNull() ?: return err("bad value")
                target.setEdgeMode(m.coerceIn(0, 3))
                ControlResult(ok = true)
            }
            "black_level_lock" -> {
                target.setBlackLevelLock(params["value"] == "1")
                ControlResult(ok = true)
            }
            "torch" -> {
                target.setTorch(params["value"] == "1")
                ControlResult(ok = true)
            }
            "camera_on" -> {
                target.setCameraOn(params["value"] == "1")
                ControlResult(ok = true)
            }
            "keyframe" -> {
                target.requestKeyFrame()
                ControlResult(ok = true)
            }
            else -> err("unknown action '$action'")
        }
    }

    private fun checkGroupLocked(group: ControlGroup, params: Map<String, String>, origin: ControlOrigin): ControlResult? {
        if (group in locked) return lockedResult(group)
        return checkStaleLocked(group, params, origin)
    }

    private fun checkStaleLocked(group: ControlGroup, params: Map<String, String>, origin: ControlOrigin): ControlResult? {
        if (origin != ControlOrigin.COMPUTER) return null
        val raw = params["rev"] ?: return null
        val clientRev = raw.toIntOrNull() ?: return err("bad rev")
        val current = revs[group.ordinal]
        if (current > clientRev && origins[group.ordinal] == ControlOrigin.PHONE) {
            return ControlResult(ok = false, error = "stale", group = group.wire, rev = current)
        }
        return null
    }

    private fun matchesLocked(query: ChangesQuery): Boolean {
        val wanted = query.revs ?: return false
        for (i in wanted.indices) {
            if (revs[i] != wanted[i]) return false
        }
        if (query.locks.size != locked.size) return false
        return locked.all { it.wire in query.locks }
    }

    private fun changesLocked(): ChangesResult = ChangesResult(
        revs = ControlGroup.entries.associate { it.wire to revs[it.ordinal] },
        origin = ControlGroup.entries.associate { it.wire to origins[it.ordinal].wire },
        locked = ControlGroup.entries.filter { it in locked }.map { it.wire },
    )

    private fun stateLocked(): PhoneControlState {
        val snap = target.snapshot()
        return PhoneControlState(
            camera = snap.camera,
            autoExposure = snap.iso == null,
            iso = snap.iso,
            shutterNs = snap.shutterNs,
            frameIso = snap.frameIso,
            frameShutterNs = snap.frameShutterNs,
            aeComp = snap.aeComp,
            wbMode = snap.wbMode,
            wbKelvin = snap.wbKelvin,
            wbTint = snap.wbTint,
            focusMode = snap.focusMode,
            focusDistance = snap.focusDistance,
            lensFocus = snap.lensFocus,
            zoom = snap.zoom,
            revs = ControlGroup.entries.associateWith { revs[it.ordinal] },
            origin = ControlGroup.entries.associateWith { origins[it.ordinal] },
            locked = locked.toSet(),
            enabled = enabled,
        )
    }

    private fun lockedResult(group: ControlGroup) = ControlResult(ok = false, error = "locked", group = group.wire)
    private fun err(msg: String) = ControlResult(ok = false, error = msg)
    private fun String?.finite(): Float? = this?.toFloatOrNull()?.takeIf { it.isFinite() }

    companion object {
        const val WB_MODE_AUTO = "auto"
        const val WB_MODE_KELVIN = "kelvin"
        const val WB_MODE_HOLD = "hold"
        const val WB_MODE_GAINS = "gains"

        const val WB_MIN_K = 2000
        const val WB_MAX_K = 10000
        const val WB_NEUTRAL_K = 5500
        const val WB_TINT_MIN = -150f
        const val WB_TINT_MAX = 150f

        const val CHANGES_TIMEOUT_MS = 20_000L
        private const val POLL_SLICE_MS = 1_000L

        // Camera2 RGGB channel gains for a temperature (K) and tint (-150 green to +150 magenta); matches Rust kelvin_to_rggb.
        fun kelvinToRggb(kelvin: Double, tint: Double): FloatArray {
            val t = ((kelvin - WB_NEUTRAL_K.toDouble()) / WB_NEUTRAL_K.toDouble()).coerceIn(-1.0, 1.0)
            val r = maxOf(2.0 * 2.0.pow(t), 0.3)
            val b = maxOf(2.0 * 2.0.pow(-t), 0.3)
            val g = (1.0 - tint / 500.0).coerceIn(0.5, 2.5)
            return floatArrayOf(r.toFloat(), g.toFloat(), g.toFloat(), b.toFloat())
        }
    }
}
