package com.telescope

import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Test

class FrameRateTest {

    @Test
    fun `counts fps over the window, requires half a window, expires stale frames, and uses monotonic clock`() {
        var now = 0L
        val rate = FrameRate(clock = { now })
        assertEquals(0.0, rate.fps(), "empty")
        repeat(141) { rate.tick(); now += 1000 / 47 }
        now -= 1000 / 47
        assertEquals(47.0, rate.fps(), 1.0, "47 fps window")

        var t = 0L
        val windowed = FrameRate(clock = { t })
        repeat(10) { windowed.tick(); t += 33 }
        assertEquals(0.0, windowed.fps(), "under half window")
        repeat(40) { windowed.tick(); t += 33 }
        assertEquals(30.0, windowed.fps(), 1.0, "30 fps settled")
        t += 5_000
        assertEquals(0.0, windowed.fps(), "expired frames forgotten")

        val live = FrameRate(windowMs = 200)
        val start = System.nanoTime()
        while (System.nanoTime() - start < 150_000_000L) { live.tick(); Thread.sleep(10) }
        assertEquals(100.0, live.fps(), 30.0, "default monotonic clock")
    }
}
