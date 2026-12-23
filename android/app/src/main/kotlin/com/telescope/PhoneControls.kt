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
        fun zeroRevsWire(): Map<String, Int> = entries.associate { it.wire to 0 }
        fun defaultOriginWire(): Map<String, String> = entries.associate { it.wire to ControlOrigin.COMPUTER.wire }
    }
}

// Who made the last change to a control group.
enum class ControlOrigin(val wire: String) {
    PHONE("phone"),
    COMPUTER("computer"),
}

// Current values, revisions, origins, Camera2 auto-hold locks, orientation and availability for the phone UI.
data class PhoneControlState(
    val camera: CameraEntry?,
    val autoExposure: Boolean,
    val iso: Int?,
    val shutterNs: Long?,
    val frameIso: Int?,
    val frameShutterNs: Long?,
    val aeComp: Int,
    val aeLock: Boolean,
    val wbMode: String,
    val wbKelvin: Int?,
    val wbTint: Float?,
    val awbLock: Boolean,
    val focusMode: String,
    val focusDistance: Float,
    val lensFocus: Float?,
    val afLock: Boolean,
    val zoom: ZoomRequest,
    val revs: Map<ControlGroup, Int>,
    val origin: Map<ControlGroup, ControlOrigin>,
    val orientation: Int,
    val enabled: Boolean,
    val focusPoint: Pair<Float, Float>? = null,
    val torch: Boolean = false,
    val overdrive: Boolean = false,  // the slow motion mode runs the camera, so only holds work
) {
    /** Exposure is by hand: both halves set on a lens that takes them. One half alone leaves AE running. */
    val manualExposure: Boolean get() = iso != null && shutterNs != null && camera?.supportsManualSensor == true
}

// Snapshot of camera control values needed by PhoneControls for side effects and UI state.
data class TargetSnapshot(
    val camera: CameraEntry?,
    val iso: Int?,
    val shutterNs: Long?,
    val frameIso: Int?,
    val frameShutterNs: Long?,
    val aeComp: Int,
    val aeLock: Boolean,
    val wbMode: String,
    val wbKelvin: Int?,
    val wbTint: Float?,
    val awbLock: Boolean,
    val focusMode: String,
    val focusDistance: Float,
    val lensFocus: Float?,
    val afLock: Boolean,
    val hasMeterPoint: Boolean,
    val zoom: ZoomRequest,
    val focusPoint: Pair<Float, Float>? = null,
    val torch: Boolean = false,
    val overdrive: Boolean = false,
) {
    /** Same predicate the camera requests use: both halves set on a lens that takes them. */
    val manualExposure: Boolean get() = iso != null && shutterNs != null && camera?.supportsManualSensor == true
}

// What holdExposure did: nothing to hold from, the manual pair is in, or it is waiting on the camera (the target then runs settleExposure)
enum class ExposureHold { FAILED, DONE, PENDING }

// Camera operations driven by PhoneControls; implemented by CameraStreamService and faked in unit tests.
interface ControlTarget {
    fun cameras(): List<CameraEntry>
    fun snapshot(): TargetSnapshot
    fun switchCamera(entry: CameraEntry)
    /** The computer numbers its camera controls; this one has just been asked for (after [switchCamera], if it needed one). */
    fun noteSwitch(number: Long) {}
    fun switchResolution(width: Int, height: Int)
    fun setIso(iso: Int)
    fun setShutter(ns: Long)
    fun setExposure(iso: Int, ns: Long)
    fun setAuto()
    fun setAeComp(steps: Int)
    fun setAeLock(on: Boolean)
    fun setMeterPoint(x: Float, y: Float, size: Float): Boolean
    fun setWbAuto()
    fun setWbGains(r: Float, ge: Float, go: Float, b: Float)
    fun setWbKelvin(kelvin: Int, tint: Float, gains: FloatArray)
    fun holdWb(): Boolean
    fun holdExposure(): ExposureHold
    fun setAwbLock(on: Boolean)
    fun setFocusMode(mode: String)
    fun setFocusDistance(diopters: Float)
    fun setAfLock(on: Boolean)
    fun setFocusPoint(x: Float, y: Float, size: Float): Boolean
    fun setZoom(zoom: ZoomRequest)
    fun setLowLight(on: Boolean)
    fun setOis(on: Boolean)
    fun setJpegQuality(quality: Int)
    fun setFpsTarget(fps: Int)
    fun setOverdrive(on: Boolean, fps: Int?, size: Pair<Int, Int>?)
    fun setBitrate(bps: Int)
    fun setCleanVideo(on: Boolean)
    fun setNrMode(mode: Int)
    fun setEdgeMode(mode: Int)
    fun setBlackLevelLock(on: Boolean)
    fun setTorch(on: Boolean)
    fun setCameraOn(on: Boolean)
    fun requestKeyFrame()
}

// Parsed GET /v1/changes query (?revs=<e>,<w>,<f>,<z>,<l>[&orientation=N]); null revs answers immediately.
internal data class ChangesQuery(val revs: IntArray?, val orientation: Int?) {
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
            val orientation = MjpegServer.queryParam(query, "orientation")?.toIntOrNull()
            return ChangesQuery(parsedRevs, orientation)
        }

        private fun decodeCommas(text: String): String = text.replace("%2C", ",", ignoreCase = true)
    }
}

// Serialized control handler shared by HTTP /v1/control and the phone UI; last change wins, revs are for adoption only.
class PhoneControls(
    private val target: ControlTarget,
    initialEnabled: Boolean = true,
    private val clock: () -> Long = IntervalClock::nowMs,
    appliedBefore: Pair<String, Long> = "" to 0L,
    private val onApplied: (String, Long) -> Unit = { _, _ -> },
) {
    private val lock = ReentrantLock()
    private val changed = lock.newCondition()
    private val revs = IntArray(ControlGroup.entries.size)
    private val origins = Array(ControlGroup.entries.size) { ControlOrigin.COMPUTER }
    // The session and number of the computer's last lens or zoom command taken in: a state tells the computer whether it was read after it
    private var applied = appliedBefore
    private var pendingExposureOrigin = ControlOrigin.PHONE
    // Null until the phone has said how it is held, so the computer never takes a guess for the way the stream started
    private var orientation: Int? = null
    private var enabled = initialEnabled
    private var closed = false
    private val listeners = mutableSetOf<(PhoneControlState) -> Unit>()
    // Inside transaction(): listeners hear the last change once, after it, not each step with the lock held
    private var transactionDepth = 0
    private var transactionSnapshot: PhoneControlState? = null

    // Apply a control as the phone, bumping revisions with origin "phone" and waking /v1/changes.
    fun apply(action: String, params: Map<String, String> = emptyMap()): ControlResult =
        execute(params + ("action" to action), ControlOrigin.PHONE)

    // Apply a control from HTTP /v1/control (never refused for group revs or locks; last change wins).
    fun handleHttp(params: Map<String, String>): ControlResult =
        execute(params, ControlOrigin.COMPUTER)

    // A step of an AE handoff that holdExposure left pending (a frame or the timer), run under the control lock so a computer's write
    // can't land between the camera taking the exposure (or holding it with the AE lock) and its revision. Either is the exposure group changing after the gesture returned.
    fun settleExposure(step: () -> AeEnd) {
        val snapshot: PhoneControlState
        val notify: List<(PhoneControlState) -> Unit>
        lock.withLock {
            if (step() == AeEnd.NONE) return
            revs[ControlGroup.EXPOSURE.ordinal]++
            origins[ControlGroup.EXPOSURE.ordinal] = pendingExposureOrigin
            pendingExposureOrigin = ControlOrigin.PHONE
            changed.signalAll()
            snapshot = stateLocked()
            notify = listeners.toList()
        }
        notify.forEach { it(snapshot) }
    }

    // The camera itself changed what can be set by hand (Overdrive came on or let go): both sides take in what these groups show now
    fun lensChanged() {
        val snapshot: PhoneControlState
        val notify: List<(PhoneControlState) -> Unit>
        lock.withLock {
            for (group in listOf(ControlGroup.EXPOSURE, ControlGroup.WB, ControlGroup.FOCUS)) {
                revs[group.ordinal]++
                origins[group.ordinal] = ControlOrigin.PHONE
            }
            changed.signalAll()
            snapshot = stateLocked()
            notify = listeners.toList()
        }
        notify.forEach { it(snapshot) }
    }

    // Update the phone's quantized orientation (0, 90, 180 or 270); wakes /v1/changes and notifies listeners on change.
    fun setOrientation(degrees: Int) {
        val normalized = DeviceOrientation.normalize(degrees)
        val snapshot: PhoneControlState
        val notify: List<(PhoneControlState) -> Unit>
        lock.withLock {
            if (orientation == normalized) return
            orientation = normalized
            changed.signalAll()
            snapshot = stateLocked()
            notify = listeners.toList()
        }
        notify.forEach { it(snapshot) }
    }

    // Current quantized orientation (0, 90, 180 or 270 degrees clockwise from upright).
    fun orientation(): Int? = lock.withLock { orientation }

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

    // Read the current values, revisions, origins, orientation and enabled flag.
    fun state(): PhoneControlState = lock.withLock { stateLocked() }

    // Register a listener called when control values, revisions, orientation or enabled state change.
    fun addListener(listener: (PhoneControlState) -> Unit) {
        lock.withLock { listeners += listener }
    }

    // Remove a previously registered change listener.
    fun removeListener(listener: (PhoneControlState) -> Unit) {
        lock.withLock { listeners -= listener }
    }

    // Current revisions, origins and orientation for /v1/state and /v1/changes.
    fun changesSnapshot(): ChangesResult = lock.withLock { changesLocked() }

    // One phone gesture as a single step: block reads state and applies several controls with no HTTP command in between.
    fun <T> transaction(block: () -> T): T {
        var snapshot: PhoneControlState? = null
        var notify: List<(PhoneControlState) -> Unit> = emptyList()
        val result = lock.withLock {
            transactionDepth++
            try {
                block()
            } finally {
                transactionDepth--
                if (transactionDepth == 0) {
                    snapshot = transactionSnapshot
                    transactionSnapshot = null
                    notify = listeners.toList()
                }
            }
        }
        snapshot?.let { snap -> notify.forEach { it(snap) } }
        return result
    }

    // "" to 0 before any computer has sent one.
    fun applied(): Pair<String, Long> = lock.withLock { applied }

    // Runs block with no control change in between, so values read inside it match the revisions read inside it.
    fun <T> consistent(block: () -> T): T = lock.withLock(block)

    // Long poll for GET /v1/changes: answers immediately if revs or orientation differ, else holds up to timeoutMs.
    fun waitForChanges(
        query: String,
        timeoutMs: Long = CHANGES_TIMEOUT_MS,
        stillAllowed: () -> Boolean = { true },
    ): ChangesResult? {
        val parsed = ChangesQuery.parse(query)
        val deadlineMs = clock() + timeoutMs
        lock.withLock {
            // Omitted orientation means the caller has none yet, so wait while unknown and answer at once once a reading exists.
            val expectedOrientation = parsed.orientation
            while (!closed && stillAllowed() && matchesLocked(parsed.revs, expectedOrientation)) {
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
            val session = params["session"].takeIf { origin == ControlOrigin.COMPUTER }
            val seq = params["seq"]?.toLongOrNull()
            val outcome = try {
                // A copy that arrives late mustn't undo what came after it
                if (session == applied.first && seq != null && seq <= applied.second) ControlResult(ok = true)
                // The row greys out, but a tap or open ruler can still arrive: the computer's old version can't follow the phone
                else if (origin == ControlOrigin.PHONE && !enabled) err("controls_disabled")
                else applyLocked(params, origin, ::bump)
            } catch (e: Exception) {
                err(e.message ?: "exception")
            }
            // One that moved nothing or was refused counts too: what the state shows now is after it
            if (session != null && seq != null && (session != applied.first || seq > applied.second)) {
                applied = session to seq
                onApplied(session, seq)
            }
            if (bumped) changed.signalAll()
            // The torch belongs to no group, so only the phone's own listeners hear of it
            if (bumped || (params["action"] == "torch" && outcome.ok)) {
                if (transactionDepth > 0) {
                    transactionSnapshot = stateLocked()
                } else {
                    snapshot = stateLocked()
                    notify = listeners.toList()
                }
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
                val id = params["id"] ?: return err("no id")
                val entry = target.cameras().find { it.id == id } ?: return err("unknown id $id")
                val cur = snap.camera
                val switch = params["switch"]?.toLongOrNull()
                if (cur != null && cur.id == entry.id) {
                    switch?.let(target::noteSwitch)
                    return ControlResult(ok = true, switch = switch)
                }
                val reset = LensReset.of(entry, iso = snap.iso, shutterNs = snap.shutterNs, focusDistance = snap.focusDistance, aeLock = snap.aeLock,
                    meterPoint = snap.hasMeterPoint, wbMode = snap.wbMode, awbLock = snap.awbLock, focusMode = snap.focusMode, afLock = snap.afLock)
                // The computer's switch starts the new lens unzoomed: no frame of it gets the crop made for the last one, and its own zoom follows
                if (params["reset_zoom"] == "1") {
                    target.setZoom(ZoomRequest())
                    bump(ControlGroup.ZOOM)
                }
                target.switchCamera(entry)
                switch?.let(target::noteSwitch)
                bump(ControlGroup.LENS)
                if (reset.exposureGroup) bump(ControlGroup.EXPOSURE)
                if (reset.wbGroup) bump(ControlGroup.WB)
                if (reset.focusGroup) bump(ControlGroup.FOCUS)
                ControlResult(ok = true, switch = switch)
            }
            "resolution" -> {
                val w = params["width"]?.toIntOrNull() ?: return err("bad width")
                val h = params["height"]?.toIntOrNull() ?: return err("bad height")
                if (w <= 0 || h <= 0) return err("bad size")
                val cam = snap.camera ?: return err("camera not ready")
                val (fw, fh) = cam.pickSize(w, h)
                target.switchResolution(fw, fh)
                ControlResult(ok = true)
            }
            "exposure" -> {
                val cam = snap.camera ?: return err("camera not ready")
                val iso = params["iso"]?.toIntOrNull()?.let { CameraRequestSelection.fitIso(it, cam) }
                    ?: return err("bad iso")
                val ns = params["shutter"]?.toLongOrNull()?.let { CameraRequestSelection.fitShutter(it, cam) }
                    ?: return err("bad shutter")
                target.setExposure(iso, ns)
                bump(ControlGroup.EXPOSURE)
                ControlResult(ok = true)
            }
            // Freeze exposure from a locked AE frame so turning Auto off doesn't jump brightness.
            "exposure_hold" -> {
                when (target.holdExposure()) {
                    ExposureHold.FAILED -> { pendingExposureOrigin = ControlOrigin.PHONE; err("no_measurement") }
                    ExposureHold.DONE -> { pendingExposureOrigin = ControlOrigin.PHONE; bump(ControlGroup.EXPOSURE); ControlResult(ok = true) }
                    ExposureHold.PENDING -> { pendingExposureOrigin = origin; ControlResult(ok = true) }
                }
            }
            "iso" -> {
                val cam = snap.camera ?: return err("camera not ready")
                val iso = params["value"]?.toIntOrNull()?.let { CameraRequestSelection.fitIso(it, cam) }
                    ?: return err("bad iso")
                target.setIso(iso)
                bump(ControlGroup.EXPOSURE)
                ControlResult(ok = true)
            }
            "shutter" -> {
                val cam = snap.camera ?: return err("camera not ready")
                val ns = params["value"]?.toLongOrNull()?.let { CameraRequestSelection.fitShutter(it, cam) }
                    ?: return err("bad shutter")
                target.setShutter(ns)
                bump(ControlGroup.EXPOSURE)
                ControlResult(ok = true)
            }
            "auto" -> {
                target.setAuto()
                bump(ControlGroup.EXPOSURE)
                ControlResult(ok = true)
            }
            "ae_comp" -> {
                val v = params["value"]?.toIntOrNull() ?: return err("bad value")
                val cam = snap.camera ?: return err("camera not ready")
                target.setAeComp(CameraRequestSelection.fitAeComp(v, cam))
                bump(ControlGroup.EXPOSURE)
                ControlResult(ok = true)
            }
            "ae_lock" -> {
                target.setAeLock(params["value"] == "1")
                bump(ControlGroup.EXPOSURE)
                ControlResult(ok = true)
            }
            "meter_point" -> {
                val x = params["x"].finite() ?: return err("bad x")
                val y = params["y"].finite() ?: return err("bad y")
                val size = params["size"].finite() ?: 0.1f
                if (!target.setMeterPoint(x, y, size)) return err("this lens can't meter on a point")
                ControlResult(ok = true)
            }
            "wb_gains" -> {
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
                if (!target.holdWb()) return err("no_measurement")
                bump(ControlGroup.WB)
                ControlResult(ok = true)
            }
            "wb_auto" -> {
                target.setWbAuto()
                bump(ControlGroup.WB)
                ControlResult(ok = true)
            }
            "awb_lock" -> {
                target.setAwbLock(params["value"] == "1")
                bump(ControlGroup.WB)
                ControlResult(ok = true)
            }
            "focus_mode" -> {
                val mode = params["value"] ?: return err("no value")
                if (mode != "continuous" && mode != "manual") return err("bad mode")
                val meterCleared = snap.hasMeterPoint
                target.setFocusMode(mode)
                bump(ControlGroup.FOCUS)
                if (meterCleared) bump(ControlGroup.EXPOSURE)
                ControlResult(ok = true)
            }
            "focus_distance" -> {
                val d = params["value"].finite() ?: return err("bad distance")
                val cam = snap.camera ?: return err("camera not ready")
                target.setFocusDistance(CameraRequestSelection.fitFocusDistance(d, cam))
                bump(ControlGroup.FOCUS)
                ControlResult(ok = true)
            }
            "af_lock" -> {
                val on = params["value"] == "1"
                val meterCleared = on && snap.focusMode == "point" && snap.hasMeterPoint
                target.setAfLock(on)
                bump(ControlGroup.FOCUS)
                if (meterCleared) bump(ControlGroup.EXPOSURE)
                ControlResult(ok = true)
            }
            "focus_point" -> {
                val x = params["x"].finite() ?: return err("bad x")
                val y = params["y"].finite() ?: return err("bad y")
                val size = params["size"].finite() ?: 0.1f
                val cam = snap.camera ?: return err("camera not ready")
                if (!target.setFocusPoint(x, y, size)) return err("this lens can't focus on a point")
                bump(ControlGroup.FOCUS)
                if ((cam.maxAeRegions > 0 && !snap.manualExposure) || snap.hasMeterPoint) {
                    bump(ControlGroup.EXPOSURE)
                }
                ControlResult(ok = true)
            }
            "zoom" -> {
                val ratio = params["ratio"].finite() ?: return err("bad ratio")
                val crop = params["crop"].finite() ?: return err("bad crop")
                val x = params["x"].finite() ?: return err("bad x")
                val y = params["y"].finite() ?: return err("bad y")
                val preview = PreviewCrop(
                    (params["preview_crop"].finite() ?: 1f).coerceAtLeast(1f),
                    (params["preview_x"].finite() ?: 0.5f).coerceIn(0f, 1f),
                    (params["preview_y"].finite() ?: 0.5f).coerceIn(0f, 1f),
                )
                val next = ZoomRequest(ratio.coerceAtLeast(1f), crop.coerceAtLeast(1f), x.coerceIn(0f, 1f), y.coerceIn(0f, 1f), preview)
                // Repackaging the phone's own framing into a split/preview crop isn't a new computer zoom.
                val samePhoneFraming = origin == ControlOrigin.COMPUTER &&
                    origins[ControlGroup.ZOOM.ordinal] == ControlOrigin.PHONE &&
                    kotlin.math.abs(next.shown - snap.zoom.shown) <= snap.zoom.shown * 0.01f + 0.005f &&
                    kotlin.math.abs(next.x - snap.zoom.x) <= 0.01f &&
                    kotlin.math.abs(next.y - snap.zoom.y) <= 0.01f &&
                    kotlin.math.abs(next.preview.x - snap.zoom.preview.x) <= 0.01f &&
                    kotlin.math.abs(next.preview.y - snap.zoom.preview.y) <= 0.01f
                target.setZoom(next)
                if (!samePhoneFraming) bump(ControlGroup.ZOOM)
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
            // The rate and size that go with it come along, so the camera opens once for all three
            "overdrive" -> {
                val fps = params["fps"]?.toIntOrNull()?.coerceIn(1, 120)
                val w = params["width"]?.toIntOrNull()?.takeIf { it > 0 }
                val h = params["height"]?.toIntOrNull()?.takeIf { it > 0 }
                target.setOverdrive(params["value"] == "1", fps, if (w != null && h != null) w to h else null)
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

    private fun matchesLocked(wantedRevs: IntArray?, expectedOrientation: Int?): Boolean {
        val wanted = wantedRevs ?: return false
        for (i in wanted.indices) {
            if (revs[i] != wanted[i]) return false
        }
        // Not known yet: nothing to wake for
        return orientation == null || orientation == expectedOrientation
    }

    private fun changesLocked(): ChangesResult = ChangesResult(
        revs = ControlGroup.entries.associate { it.wire to revs[it.ordinal] },
        origin = ControlGroup.entries.associate { it.wire to origins[it.ordinal].wire },
        orientation = orientation,
    )

    private fun stateLocked(): PhoneControlState {
        val snap = target.snapshot()
        return PhoneControlState(
            camera = snap.camera,
            autoExposure = !snap.manualExposure,
            iso = snap.iso,
            shutterNs = snap.shutterNs,
            frameIso = snap.frameIso,
            frameShutterNs = snap.frameShutterNs,
            aeComp = snap.aeComp,
            aeLock = snap.aeLock,
            wbMode = snap.wbMode,
            wbKelvin = snap.wbKelvin,
            wbTint = snap.wbTint,
            awbLock = snap.awbLock,
            focusMode = snap.focusMode,
            focusDistance = snap.focusDistance,
            lensFocus = snap.lensFocus,
            afLock = snap.afLock,
            zoom = snap.zoom,
            revs = ControlGroup.entries.associateWith { revs[it.ordinal] },
            origin = ControlGroup.entries.associateWith { origins[it.ordinal] },
            orientation = orientation ?: 0,
            enabled = enabled,
            focusPoint = if (snap.focusMode == "point") snap.focusPoint else null,
            torch = snap.torch,
            overdrive = snap.overdrive,
        )
    }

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
