package com.telescope

import android.hardware.camera2.CaptureResult
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertNull
import org.junit.jupiter.api.Test

class CameraStateNamesTest {
    @Test
    fun `focus, exposure, and capability names map known Camera2 codes and omit unknown states`() {
        assertEquals("scanning", afStateName(CaptureResult.CONTROL_AF_STATE_PASSIVE_SCAN))
        assertEquals("scanning", afStateName(CaptureResult.CONTROL_AF_STATE_ACTIVE_SCAN))
        assertEquals("focused", afStateName(CaptureResult.CONTROL_AF_STATE_PASSIVE_FOCUSED))
        assertEquals("locked_unfocused", afStateName(CaptureResult.CONTROL_AF_STATE_NOT_FOCUSED_LOCKED))
        assertEquals("converged", aeStateName(CaptureResult.CONTROL_AE_STATE_CONVERGED))
        assertEquals("flash_required", aeStateName(CaptureResult.CONTROL_AE_STATE_FLASH_REQUIRED))
        assertNull(afStateName(null), "null AF state")
        assertNull(aeStateName(null), "null AE state")
        assertNull(afStateName(99), "unknown AF state")
        assertEquals("RAW", cameraCapabilityName(3))
        assertEquals("DYNAMIC_RANGE_TEN_BIT", cameraCapabilityName(18))
        assertEquals("CAP_99", cameraCapabilityName(99))
    }
}
