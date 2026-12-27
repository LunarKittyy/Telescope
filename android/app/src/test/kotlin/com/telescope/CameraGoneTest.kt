package com.telescope

import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Test

class CameraGoneTest {
    @Test
    fun `each camera error names why there's no picture`() {
        // CameraDevice.StateCallback: in use, too many in use, disabled, device, service
        assertEquals(listOf(CameraGone.OTHER_APP, CameraGone.OTHER_APP, CameraGone.ACCESS_OFF, CameraGone.FAILED, CameraGone.FAILED),
            (1..5).map { CameraGone.ofError(it) })
        // CameraAccessException: disabled, disconnected, error, in use, too many in use. Null is any other exception
        assertEquals(listOf(CameraGone.ACCESS_OFF, CameraGone.FAILED, CameraGone.FAILED, CameraGone.OTHER_APP, CameraGone.OTHER_APP, CameraGone.FAILED),
            listOf(1, 2, 3, 4, 5, null).map { CameraGone.ofReason(it) })
    }

    @Test
    fun `the notification says why there's no picture in place of the computer`() {
        fun says(tooHot: Boolean = false, gone: CameraGone? = null, cameraOff: Boolean = false, micOn: Boolean = false) =
            CameraStreamService.streamingNote(tooHot, gone, cameraOff, micOn)?.let { EnglishStrings.get(it) }
        assertEquals(null, says(micOn = true))
        assertEquals("Another app is using the camera. Streaming goes on when it's free.", says(gone = CameraGone.OTHER_APP, micOn = true))
        assertEquals("Switch on Camera access in this phone's quick settings.", says(gone = CameraGone.ACCESS_OFF))
        assertEquals("The phone is too hot. The stream is paused until it has cooled down.", says(tooHot = true))
        assertEquals("Microphone is streaming, camera off", says(cameraOff = true, micOn = true))
        assertEquals("Camera is off", says(cameraOff = true))
    }

    private fun RetryWait.failing(tries: Int, from: Long): List<Long> {
        var now = from
        return List(tries) { next(now).also { now += it } }
    }

    @Test
    fun `the wait doubles up to ten seconds`() =
        assertEquals(listOf(500L, 1000L, 2000L, 4000L, 8000L, 10_000L, 10_000L), RetryWait().failing(7, from = 100_000))

    @Test
    fun `it starts over when told to or after the camera ran for a while`() {
        val wait = RetryWait()
        wait.failing(6, from = 100_000)
        wait.startOver()
        assertEquals(500, wait.next(126_000))
        assertEquals(1000, wait.next(127_000))
        assertEquals(500, wait.next(150_000))
    }
}
