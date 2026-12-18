package com.telescope

import android.hardware.camera2.CameraMetadata

// A new session puts the torch out: a photo read out while it comes back on is half black
class TorchSettle {
    companion object {
        const val FRAMES = 8        // frames in a row with the torch firing before it counts as back
        const val MAX_WAIT_MS = 1_500L  // and a photo waits no longer than this for them
    }

    private var lit = 0

    val settled get() = lit >= FRAMES

    fun reset() { lit = 0 }

    // One frame of the session; a phone that doesn't report the flash just has its frames counted
    fun frame(flashState: Int?) {
        lit = if (flashState == null || flashState == CameraMetadata.FLASH_STATE_FIRED) (lit + 1).coerceAtMost(FRAMES) else 0
    }
}
