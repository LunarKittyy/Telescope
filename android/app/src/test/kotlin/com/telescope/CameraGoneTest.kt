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
