package com.telescope

import android.hardware.camera2.CameraMetadata
import org.junit.jupiter.api.Assertions.assertFalse
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test

class TorchSettleTest {
    private fun TorchSettle.frames(n: Int, state: Int? = CameraMetadata.FLASH_STATE_FIRED) = repeat(n) { frame(state) }

    @Test
    fun `the torch counts as back after enough frames in a row with it firing`() {
        val torch = TorchSettle()
        torch.frames(TorchSettle.FRAMES - 1)
        assertFalse(torch.settled)
        torch.frames(1)
        assertTrue(torch.settled)
    }

    @Test
    fun `a frame without it or a new session starts the count again`() {
        val torch = TorchSettle()
        torch.frames(TorchSettle.FRAMES - 1)
        torch.frames(1, CameraMetadata.FLASH_STATE_READY)
        torch.frames(1)
        assertFalse(torch.settled)
        torch.frames(TorchSettle.FRAMES)
        torch.reset()
        assertFalse(torch.settled)
    }

    @Test
    fun `a phone that doesn't report the flash has its frames counted`() {
        val torch = TorchSettle()
        torch.frames(TorchSettle.FRAMES, null)
        assertTrue(torch.settled)
    }
}
