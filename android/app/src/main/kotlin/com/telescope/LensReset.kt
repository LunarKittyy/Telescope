package com.telescope

/**
 * What a switch to another lens takes away. The one rule on the phone: [PhoneControls] bumps revisions by it and the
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
) {
    val exposureGroup: Boolean get() = manualExposure || aeLock || meterPoint
    val wbGroup: Boolean get() = manualWb || awbLock
    val focusGroup: Boolean get() = manualFocus || focusPoint || afLock

    companion object {
        /** True only for what is in use now and [to] can't keep. A point belongs to the old lens's picture, so it always goes. */
        fun of(
            to: CameraEntry,
            manualExposure: Boolean,
            aeLock: Boolean,
            meterPoint: Boolean,
            wbMode: String,
            awbLock: Boolean,
            focusMode: String,
            afLock: Boolean,
        ) = LensReset(
            manualExposure = manualExposure && !to.supportsManualSensor,
            aeLock = aeLock && !to.supportsAeLock,
            meterPoint = meterPoint,
            manualWb = wbMode != PhoneControls.WB_MODE_AUTO && !to.supportsManualWB,
            awbLock = awbLock && !to.supportsAwbLock,
            manualFocus = focusMode == "manual" && !to.supportsManualFocus,
            focusPoint = focusMode == "point",
            afLock = afLock && !to.supportsAfLock,
        )
    }
}
