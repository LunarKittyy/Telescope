package com.telescope

// What Preview's camera controls need from the stream: values to show, changes made as the phone, word of changes

/** The five controls in the row, left to right. */
enum class CameraControl { EV, ISO, SHUTTER, WB, FOCUS }

// Groups are ControlGroup and origins ControlOrigin, both in PhoneControls

/**
 * One control as the row shows it. [value] is in the control's own unit: EV in stops, ISO, shutter in seconds,
 * white balance in kelvin, focus in diopters (0 is infinity). It is NaN when nothing is measured yet.
 * [manual] says the lens can set it by hand; when false, A off holds it (Camera2's lock) so the ruler can't move it.
 * [enabled] false greys it out (EV while exposure is set by hand).
 */
data class ControlReading(
    val auto: Boolean,
    val value: Double,
    val min: Double,
    val max: Double,
    val manual: Boolean = true,
    val enabled: Boolean = true,
    val step: Double = 0.0,
    val point: Boolean = false,
    val canHold: Boolean = true,
)

/** A lens stop on the zoom pill: [zoom] relative to the main lens (1), its 35 mm [mm] (0 if not known). */
data class LensStop(val zoom: Float, val mm: Int)

/** Zoom as the pill and arc show it, relative to the main lens. [mainMm] is the main lens's 35 mm focal length (0 if not known). */
data class ZoomReading(val ratio: Float, val min: Float, val max: Float, val stops: List<LensStop>, val mainMm: Int = 0)

interface CameraControls {
    /** False while the computer's Telescope is too old to follow phone changes: the row shows disabled. */
    val available: Boolean

    // True when the phone has both a back and a front camera to flip between.
    val canFlip: Boolean

    /** True when the lens on has a flash to use as a torch. */
    val canTorch: Boolean get() = false

    /** Whether the torch is on. */
    fun torch(): Boolean = false

    /** Turns the torch on or off. Nothing happens on a lens without a flash. */
    fun setTorch(on: Boolean) {}

    fun reading(control: CameraControl): ControlReading
    // White balance green/magenta tint (-150..150), neutral 0 while auto or held.
    fun wbTint(): ControlReading
    fun zoom(): ZoomReading
    fun previewZoom(): ZoomRequest = ZoomRequest()

    /** A on goes back to auto; A off freezes the control where auto had it (or holds it on a lens without manual). */
    fun setAuto(control: CameraControl, auto: Boolean)

    /** A value from the ruler, in the reading's unit. Turns auto off for that control first if it was on. */
    fun set(control: CameraControl, value: Double)

    // Sets white balance tint (-150..150) while keeping the current kelvin temperature.
    fun setWbTint(value: Double)

    /** Zoom relative to the main lens; the stream picks the lens that covers it. */
    fun setZoom(ratio: Float)

    // Switches between the back and front camera through the lens switch path.
    fun flipCamera()

    // Tap to focus at [x], [y] (0..1) in the camera frame; false when the lens can't or controls are disabled.
    fun focusAt(x: Float, y: Float): Boolean

    // Held focus point (0..1) in the camera frame while in point focus, or null otherwise.
    fun focusPoint(): Pair<Float, Float>?

    fun addListener(listener: Listener)
    fun removeListener(listener: Listener)

    fun interface Listener {
        /** A group changed, from either side; the UI reads the new values. */
        fun changed(group: ControlGroup, origin: ControlOrigin)

        /** The torch went on or off, from either side. */
        fun torchChanged() {}
    }
}
