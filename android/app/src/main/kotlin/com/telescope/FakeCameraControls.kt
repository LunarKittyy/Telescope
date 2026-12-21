package com.telescope

// CameraControls without a camera, for tests and for Preview until the stream's controls are wired in
class FakeCameraControls(
    private val manualSensor: Boolean = true,
    private val manualWb: Boolean = true,
    private val manualFocus: Boolean = true,
    override var available: Boolean = true,
    override val canFlip: Boolean = true,
    override val canTorch: Boolean = false,
) : CameraControls {

    private var torchOn = false
    override fun torch() = torchOn
    override fun setTorch(on: Boolean) { if (canTorch) torchOn = on }


    // What auto has the camera at right now: the last frame's numbers, which tests move to stand for a changing scene
    var frameIso = 400.0
    var frameShutter = 1.0 / 50
    var frameKelvin = 5200.0
    var lensFocus = 1.25  // diopters: 0.8 m

    private var exposureAuto = true
    private var iso = frameIso
    private var shutter = frameShutter
    private var ev = 0.0
    private var wbAuto = true
    private var kelvin = frameKelvin
    private var tint = 0.0
    private var focusMode = "continuous"
    private var focus = lensFocus
    private var ratio = 1f
    private var front = false

    var lastFocusPoint: Pair<Float, Float>? = null
        private set

    private val listeners = mutableListOf<CameraControls.Listener>()

    override fun reading(control: CameraControl): ControlReading = when (control) {
        CameraControl.EV -> ControlReading(ev == 0.0, ev, -2.0, 2.0, enabled = exposureAuto, step = 1.0 / 3)
        CameraControl.ISO -> ControlReading(exposureAuto, if (exposureAuto) frameIso else iso, 50.0, 3200.0,
            manual = manualSensor)
        CameraControl.SHUTTER -> ControlReading(exposureAuto, if (exposureAuto) frameShutter else shutter, 1.0 / 8000, 1.0 / 15,
            manual = manualSensor)
        CameraControl.WB -> ControlReading(wbAuto, if (wbAuto) frameKelvin else kelvin, 2000.0, 10000.0, manual = manualWb)
        CameraControl.FOCUS -> ControlReading(focusMode == "continuous", if (focusMode == "manual") focus else lensFocus,
            0.0, 10.0, manual = manualFocus, point = focusMode == "point")
    }

    override fun wbTint(): ControlReading =
        ControlReading(wbAuto, if (wbAuto) 0.0 else tint, -150.0, 150.0, manual = manualWb)

    override fun zoom() = if (front) ZoomReading(ratio, 1f, 4f, listOf(LensStop(1f, 24)), 24)
        else ZoomReading(ratio, 0.6f, 10f, listOf(LensStop(0.6f, 15), LensStop(1f, 24), LensStop(3f, 77)), 24)

    // Off freezes where auto had it (a lens without manual holds there instead, which looks the same from here)
    override fun setAuto(control: CameraControl, auto: Boolean) {
        when (control) {
            CameraControl.EV -> { ev = 0.0; fire(ControlGroup.EXPOSURE) }
            CameraControl.ISO, CameraControl.SHUTTER -> {
                if (auto == exposureAuto) return
                exposureAuto = auto
                if (!auto) { iso = frameIso; shutter = frameShutter }
                fire(ControlGroup.EXPOSURE)
            }
            CameraControl.WB -> {
                if (auto == wbAuto) return
                wbAuto = auto
                if (auto) tint = 0.0 else kelvin = frameKelvin
                fire(ControlGroup.WB)
            }
            CameraControl.FOCUS -> {
                val next = if (auto) "continuous" else "manual"
                if (next == focusMode) return
                focusMode = next
                lastFocusPoint = null
                if (!auto) focus = lensFocus
                fire(ControlGroup.FOCUS)
            }
        }
    }

    override fun set(control: CameraControl, value: Double) {
        val r = reading(control)
        if (!r.manual || !r.enabled) return
        if (control != CameraControl.EV && control != CameraControl.FOCUS && r.auto) setAuto(control, false)
        val v = value.coerceIn(r.min, r.max)
        when (control) {
            CameraControl.EV -> { ev = v; fire(ControlGroup.EXPOSURE) }
            CameraControl.ISO -> { iso = v; fire(ControlGroup.EXPOSURE) }
            CameraControl.SHUTTER -> { shutter = v; fire(ControlGroup.EXPOSURE) }
            CameraControl.WB -> { kelvin = v; fire(ControlGroup.WB) }
            CameraControl.FOCUS -> { focusMode = "manual"; lastFocusPoint = null; focus = v; fire(ControlGroup.FOCUS) }
        }
    }

    override fun setWbTint(value: Double) {
        val r = wbTint()
        if (!r.manual || !r.enabled) return
        if (wbAuto) { wbAuto = false; kelvin = frameKelvin }
        tint = value.coerceIn(r.min, r.max)
        fire(ControlGroup.WB)
    }

    override fun setZoom(ratio: Float) {
        val z = zoom()
        this.ratio = ratio.coerceIn(z.min, z.max)
        fire(ControlGroup.ZOOM)
    }

    override fun flipCamera() {
        if (!canFlip) return
        front = !front
        ratio = 1f
        if (focusMode == "point") {
            focusMode = "continuous"
            lastFocusPoint = null
            fire(ControlGroup.FOCUS)
        }
        fire(ControlGroup.LENS)
    }

    override fun focusAt(x: Float, y: Float): Boolean {
        focusMode = "point"
        lastFocusPoint = x to y
        fire(ControlGroup.FOCUS)
        return true
    }

    override fun focusPoint(): Pair<Float, Float>? = if (focusMode == "point") lastFocusPoint else null

    /** What the computer does: a change the phone's UI hears about with origin COMPUTER. */
    fun computerSets(control: CameraControl, value: Double) {
        when (control) {
            CameraControl.EV -> ev = value
            CameraControl.ISO -> { exposureAuto = false; iso = value }
            CameraControl.SHUTTER -> { exposureAuto = false; shutter = value }
            CameraControl.WB -> { wbAuto = false; kelvin = value }
            CameraControl.FOCUS -> { focusMode = "manual"; lastFocusPoint = null; focus = value }
        }
        fire(groupOf(control), ControlOrigin.COMPUTER)
    }

    // Computer-side tint change, leaving auto with the current frame kelvin.
    fun computerSetsTint(value: Double) {
        if (wbAuto) { wbAuto = false; kelvin = frameKelvin }
        tint = value.coerceIn(-150.0, 150.0)
        fire(ControlGroup.WB, ControlOrigin.COMPUTER)
    }

    override fun addListener(listener: CameraControls.Listener) { listeners += listener }
    override fun removeListener(listener: CameraControls.Listener) { listeners -= listener }

    private fun fire(group: ControlGroup, origin: ControlOrigin = ControlOrigin.PHONE) =
        listeners.toList().forEach { it.changed(group, origin) }

    companion object {
        fun groupOf(control: CameraControl) = when (control) {
            CameraControl.EV, CameraControl.ISO, CameraControl.SHUTTER -> ControlGroup.EXPOSURE
            CameraControl.WB -> ControlGroup.WB
            CameraControl.FOCUS -> ControlGroup.FOCUS
        }
    }
}
