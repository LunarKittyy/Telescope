package com.telescope

import java.util.concurrent.CopyOnWriteArrayList
import kotlin.math.ln
import kotlin.math.roundToInt

// Preview's CameraControls over the stream's PhoneControls. Readings come from its state. Changes go through its serialized
// handler as the phone, which bumps revs for the computer to adopt. A computer's change reaches the listeners with origin COMPUTER.
class PhoneCameraControls(
    private val controls: PhoneControls,
    private val cameras: () -> List<CameraEntry>,
    // The white balance auto (or a held one) has now, in kelvin; null until a frame measured it
    private val liveKelvin: () -> Double? = { null },
) : CameraControls {

    override val available: Boolean get() = controls.state().enabled
    override val canFlip: Boolean get() = LensZoom.canFlip(cameras())
    override val canTorch: Boolean get() = controls.state().camera?.supportsFlash == true
    override fun torch(): Boolean = controls.state().torch
    override fun setTorch(on: Boolean) {
        if (canTorch) controls.apply("torch", mapOf("value" to if (on) "1" else "0"))
    }

    override fun reading(control: CameraControl): ControlReading {
        val s = controls.state()
        val cam = s.camera ?: return ControlReading(auto = true, value = Double.NaN, min = 0.0, max = 1.0, manual = false, enabled = false)
        val manualExposure = s.manualExposure
        return when (control) {
            CameraControl.EV -> {
                val step = evStep(cam)
                ControlReading(s.aeComp == 0, s.aeComp * step, cam.aeCompMin * step, cam.aeCompMax * step,
                    enabled = !manualExposure && !s.aeLock, step = step)
            }
            CameraControl.ISO -> ControlReading(!manualExposure && !s.aeLock, (if (manualExposure) s.iso else s.frameIso)?.toDouble() ?: Double.NaN,
                cam.isoMin.toDouble(), cam.isoMax.toDouble(), manual = cam.supportsManualSensor,
                canHold = cam.supportsManualSensor || cam.supportsAeLock)
            CameraControl.SHUTTER -> ControlReading(!manualExposure && !s.aeLock,
                (if (manualExposure) s.shutterNs else s.frameShutterNs)?.let { it / NS } ?: Double.NaN,
                cam.shutterMinNs / NS, cam.shutterMaxNs / NS, manual = cam.supportsManualSensor,
                canHold = cam.supportsManualSensor || cam.supportsAeLock)
            CameraControl.WB -> ControlReading(s.wbMode == PhoneControls.WB_MODE_AUTO && !s.awbLock,
                if (s.wbMode == PhoneControls.WB_MODE_KELVIN && s.wbKelvin != null) s.wbKelvin.toDouble() else liveKelvin() ?: Double.NaN,
                PhoneControls.WB_MIN_K.toDouble(), PhoneControls.WB_MAX_K.toDouble(), manual = cam.supportsManualWB,
                canHold = cam.supportsManualWB || cam.supportsAwbLock)
            CameraControl.FOCUS -> {
                val auto = s.focusMode == "continuous" && !s.afLock
                val point = s.focusMode == "point" && !s.afLock
                val value = if (s.focusMode == "manual") s.focusDistance.toDouble() else s.lensFocus?.toDouble() ?: Double.NaN
                ControlReading(auto, value, 0.0, cam.minFocusDistance.toDouble(), manual = cam.supportsManualFocus, point = point,
                    canHold = cam.supportsManualFocus || cam.supportsAfLock)
            }
        }
    }

    override fun wbTint(): ControlReading {
        val s = controls.state()
        val cam = s.camera ?: return ControlReading(auto = true, value = 0.0,
            min = PhoneControls.WB_TINT_MIN.toDouble(), max = PhoneControls.WB_TINT_MAX.toDouble(),
            manual = false, enabled = false)
        val tint = if (s.wbMode == PhoneControls.WB_MODE_KELVIN && s.wbTint != null) s.wbTint.toDouble() else 0.0
        return ControlReading(s.wbMode == PhoneControls.WB_MODE_AUTO && !s.awbLock, tint,
            PhoneControls.WB_TINT_MIN.toDouble(), PhoneControls.WB_TINT_MAX.toDouble(), manual = cam.supportsManualWB)
    }

    override fun previewZoom() = controls.state().zoom

    override fun zoom(): ZoomReading {
        val s = controls.state()
        val family = LensZoom.family(cameras(), s.camera)
        if (family != null) return LensZoom.reading(family, s.camera, s.zoom)
        // No known focal lengths to place lenses by: one stop at the lens's own picture, which the arc then zooms from
        val max = s.camera?.let { LensZoom.maxResidual(it) }?.coerceIn(1f, LensZoom.MAX_RATIO) ?: 1f
        val shown = if (s.zoom.preview.zoom > 1.001f) s.zoom.shown.coerceAtLeast(1f) else s.zoom.shown.coerceIn(1f, max)
        return ZoomReading(shown, 1f, max, listOf(LensStop(1f, 0)))
    }

    // Each gesture reads the state and commits what it derives in one step, so the computer can't change the lens or mode in between
    override fun setAuto(control: CameraControl, auto: Boolean) = controls.transaction { setAutoNow(control, auto) }
    override fun set(control: CameraControl, value: Double) = controls.transaction { setNow(control, value) }
    override fun setWbTint(value: Double) = controls.transaction { setWbTintNow(value) }
    override fun setZoom(ratio: Float) = controls.transaction { setZoomNow(ratio) }
    override fun flipCamera() = controls.transaction { flipCameraNow() }
    override fun focusAt(x: Float, y: Float): Boolean = controls.transaction { focusAtNow(x, y) }
    override fun focusPoint(): Pair<Float, Float>? = controls.state().focusPoint

    private fun setAutoNow(control: CameraControl, auto: Boolean) {
        val s = controls.state()
        val cam = s.camera ?: return
        when (control) {
            CameraControl.EV -> if (auto && s.aeComp != 0) controls.apply("ae_comp", mapOf("value" to "0"))
            CameraControl.ISO, CameraControl.SHUTTER -> {
                val held = s.manualExposure || s.aeLock
                if (auto) {
                    // In Overdrive only the hold goes: what was set by hand before comes back after it
                    if (s.overdrive) { if (s.aeLock) controls.apply("ae_lock", mapOf("value" to "0")); return }
                    // One half set alone is no manual exposure but stays until auto clears it
                    if (held || s.iso != null || s.shutterNs != null) controls.apply("auto")
                } else if (!held) {
                    if (cam.supportsManualSensor) freezeExposure() else if (cam.supportsAeLock) controls.apply("ae_lock", mapOf("value" to "1"))
                }
            }
            CameraControl.WB -> {
                val held = s.wbMode != PhoneControls.WB_MODE_AUTO || s.awbLock
                if (auto) {
                    if (held) if (s.overdrive) controls.apply("awb_lock", mapOf("value" to "0")) else controls.apply("wb_auto")
                } else if (!held) {
                    if (cam.supportsManualWB) controls.apply("wb_hold") else if (cam.supportsAwbLock) controls.apply("awb_lock", mapOf("value" to "1"))
                }
            }
            CameraControl.FOCUS -> {
                val isAuto = s.focusMode == "continuous" && !s.afLock
                val manualOrLock = s.focusMode == "manual" || s.afLock
                if (auto) {
                    if (s.overdrive && s.afLock) controls.apply("af_lock", mapOf("value" to "0"))
                    else if (!isAuto) controls.apply("focus_mode", mapOf("value" to "continuous"))
                } else if (!manualOrLock) {
                    if (cam.supportsManualFocus) freezeFocus(s.lensFocus ?: s.focusDistance) else if (cam.supportsAfLock) controls.apply("af_lock", mapOf("value" to "1"))
                }
            }
        }
    }

    private fun setNow(control: CameraControl, value: Double) {
        if (value.isNaN()) return
        val s = controls.state()
        val cam = s.camera ?: return
        when (control) {
            CameraControl.EV -> {
                if (s.manualExposure || s.aeLock) return
                controls.apply("ae_comp", mapOf("value" to (value / evStep(cam)).roundToInt().toString()))
            }
            CameraControl.ISO -> if (cam.supportsManualSensor) {
                val ns = s.shutterNs ?: s.frameShutterNs ?: DEFAULT_SHUTTER_NS
                controls.apply("exposure", mapOf("iso" to value.roundToInt().toString(), "shutter" to ns.toString()))
            }
            CameraControl.SHUTTER -> if (cam.supportsManualSensor) {
                val iso = s.iso ?: s.frameIso ?: DEFAULT_ISO
                controls.apply("exposure", mapOf("iso" to iso.toString(), "shutter" to (value * NS).toLong().toString()))
            }
            CameraControl.WB -> if (cam.supportsManualWB) {
                controls.apply("wb_kelvin", mapOf("kelvin" to value.roundToInt().toString(), "tint" to (s.wbTint ?: 0f).toString()))
            }
            CameraControl.FOCUS -> if (cam.supportsManualFocus) freezeFocus(value.toFloat())
        }
    }

    private fun setWbTintNow(value: Double) {
        if (!value.isFinite()) return
        val s = controls.state()
        val cam = s.camera ?: return
        if (!cam.supportsManualWB) return
        val kelvin = if (s.wbMode == PhoneControls.WB_MODE_KELVIN && s.wbKelvin != null) s.wbKelvin
            else (liveKelvin() ?: PhoneControls.WB_NEUTRAL_K.toDouble()).roundToInt()
        val tint = value.toFloat().let { if (it == 0f) 0f else it }
        controls.apply("wb_kelvin", mapOf("kelvin" to kelvin.toString(), "tint" to tint.toString()))
    }

    private fun setZoomNow(ratio: Float) {
        val s = controls.state()
        val family = LensZoom.family(cameras(), s.camera)
        if (family == null) {
            val cam = s.camera ?: return
            sendZoom(LensZoom.request(cam, ratio.coerceIn(1f, LensZoom.MAX_RATIO), s.zoom), s.zoom)
            return
        }
        val plan = LensZoom.plan(family, ratio, s.zoom)
        // The lens goes first: its session is rebuilt with the zoom asked of it next, which the stream carries over
        val switching = plan.camera.id != s.camera?.id
        if (switching && !controls.apply("camera", mapOf("id" to plan.camera.id)).ok) return
        sendZoom(plan.zoom, s.zoom, lensChanged = switching)
    }

    private fun flipCameraNow() {
        val s = controls.state()
        val target = LensZoom.flipTarget(cameras(), s.camera) ?: return
        controls.apply("camera", mapOf("id" to target.id))
        sendZoom(ZoomRequest(), s.zoom)
    }

    private fun focusAtNow(x: Float, y: Float): Boolean =
        controls.apply("focus_point", mapOf("x" to x.toString(), "y" to y.toString(), "size" to FOCUS_SIZE.toString())).ok

    // Listeners: one relay on PhoneControls while anybody listens, turned into a call per group whose revision moved

    private val listeners = CopyOnWriteArrayList<CameraControls.Listener>()
    private var seenRevs: Map<ControlGroup, Int> = emptyMap()
    private var seenEnabled = true
    private var seenTorch = false
    private val relay: (PhoneControlState) -> Unit = ::relayChange

    override fun addListener(listener: CameraControls.Listener) {
        synchronized(this) {
            if (listeners.isEmpty()) {
                val s = controls.state()
                seenRevs = s.revs
                seenEnabled = s.enabled
                seenTorch = s.torch
                controls.addListener(relay)
            }
            listeners += listener
        }
    }

    override fun removeListener(listener: CameraControls.Listener) {
        synchronized(this) {
            listeners -= listener
            if (listeners.isEmpty()) controls.removeListener(relay)
        }
    }

    private fun relayChange(s: PhoneControlState) {
        val torchChanged: Boolean
        val calls = synchronized(this) {
            // Read now: a late notice's own state could leave an old value as the last one seen
            val torch = torch()
            torchChanged = torch != seenTorch
            seenTorch = torch
            val moved = ControlGroup.entries.filter { (s.revs[it] ?: 0) != (seenRevs[it] ?: 0) }
                .map { it to (s.origin[it] ?: ControlOrigin.COMPUTER) }
            // The row turns grey or comes back when the computer's version changes, which no group's revision says
            val enabledChanged = s.enabled != seenEnabled
            seenRevs = s.revs
            seenEnabled = s.enabled
            if (enabledChanged) moved + ControlGroup.entries.filter { g -> moved.none { it.first == g } }.map { it to ControlOrigin.PHONE } else moved
        }
        calls.forEach { (group, origin) -> listeners.forEach { it.changed(group, origin) } }
        if (torchChanged) listeners.forEach { it.torchChanged() }
    }

    // Freezing: A off keeps what auto had

    // The camera locks AE and takes ISO and shutter from one locked frame, so the picture doesn't jump; the change lands a few frames later
    private fun freezeExposure() {
        controls.apply("exposure_hold")
    }

    // The distance goes first: it only counts once the mode is manual, and the lens then moves straight to it
    private fun freezeFocus(diopters: Float) {
        controls.apply("focus_distance", mapOf("value" to diopters.toString()))
        controls.apply("focus_mode", mapOf("value" to "manual"))
    }

    private fun sendZoom(z: ZoomRequest, now: ZoomRequest, lensChanged: Boolean = false) {
        if (z == now && !lensChanged) return
        controls.apply("zoom", mapOf("ratio" to z.ratio.toString(), "crop" to z.crop.toString(),
            "x" to z.x.toString(), "y" to z.y.toString(), "preview_crop" to z.preview.zoom.toString()))
    }

    private fun evStep(cam: CameraEntry): Double = cam.aeCompStep.toDouble().takeIf { it > 0.0 } ?: DEFAULT_EV_STEP

    companion object {
        private const val NS = 1e9
        private const val DEFAULT_SHUTTER_NS = 20_000_000L
        private const val DEFAULT_ISO = 100
        private const val DEFAULT_EV_STEP = 1.0 / 6
        private const val FOCUS_SIZE = 0.1f
    }
}

// The kelvin the white balance gains stand for: PhoneControls.kelvinToRggb the other way round.
object WbEstimate {
    fun kelvin(red: Float, blue: Float): Double? {
        if (!(red > 0f) || !(blue > 0f) || !red.isFinite() || !blue.isFinite()) return null
        val t = (ln(red.toDouble() / blue) / ln(2.0) / 2.0).coerceIn(-1.0, 1.0)
        return (PhoneControls.WB_NEUTRAL_K * (1.0 + t)).coerceIn(PhoneControls.WB_MIN_K.toDouble(), PhoneControls.WB_MAX_K.toDouble())
    }
}
