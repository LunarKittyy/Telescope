package com.telescope

/**
 * What a switch to another lens takes away, down to the part of a value set by hand that is past the new lens's range. The one rule on the phone: [PhoneControls] bumps revisions by it and the
 * camera clears its values by it. The desktop's Camera card follows the same one (docs/lens-reset.json checks both).
 */
data class LensReset(
    val manualExposure: Boolean,
    val aeLock: Boolean,
    val meterPoint: Boolean,
    val manualWb: Boolean,
    val awbLock: Boolean,
    val manualFocus: Boolean,
    val focusPoint: Boolean,
    val afLock: Boolean,
    /** ISO, shutter time and focus distance as the new lens takes them. */
    val iso: Int?,
    val shutterNs: Long?,
    val focusDistance: Float,
    private val exposureCut: Boolean,
    private val focusCut: Boolean,
) {
    val exposureGroup: Boolean get() = manualExposure || aeLock || meterPoint || exposureCut
    val wbGroup: Boolean get() = manualWb || awbLock
    val focusGroup: Boolean get() = manualFocus || focusPoint || afLock || focusCut

    companion object {
        /**
         * True only for what is in use now and [to] can't keep. A point belongs to the old lens's picture, so it always goes.
         * A value past [to]'s range is cut to it and stays cut; a lens that takes no such value leaves it as it was.
         */
        fun of(
            to: CameraEntry,
            iso: Int?,
            shutterNs: Long?,
            focusDistance: Float,
            aeLock: Boolean,
            meterPoint: Boolean,
            wbMode: String,
            awbLock: Boolean,
            focusMode: String,
            afLock: Boolean,
        ): LensReset {
            val fittedIso = if (to.supportsManualSensor) iso?.let { CameraRequestSelection.fitIso(it, to) } ?: iso else iso
            val fittedNs = if (to.supportsManualSensor) shutterNs?.let { CameraRequestSelection.fitShutter(it, to) } ?: shutterNs else shutterNs
            val fittedFocus = if (to.supportsManualFocus) CameraRequestSelection.fitFocusDistance(focusDistance, to) else focusDistance
            val manualExposure = iso != null || shutterNs != null
            return LensReset(
                manualExposure = manualExposure && !to.supportsManualSensor,
                aeLock = aeLock && !to.supportsAeLock,
                meterPoint = meterPoint,
                manualWb = wbMode != PhoneControls.WB_MODE_AUTO && !to.supportsManualWB,
                awbLock = awbLock && !to.supportsAwbLock,
                manualFocus = focusMode == "manual" && !to.supportsManualFocus,
                focusPoint = focusMode == "point",
                afLock = afLock && !to.supportsAfLock,
                iso = fittedIso,
                shutterNs = fittedNs,
                focusDistance = fittedFocus,
                exposureCut = fittedIso != iso || fittedNs != shutterNs,
                focusCut = focusMode == "manual" && fittedFocus != focusDistance,
            )
        }
    }
}
