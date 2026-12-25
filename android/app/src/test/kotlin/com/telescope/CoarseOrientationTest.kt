package com.telescope

import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Test

class CoarseOrientationTest {
    private val upright = floatArrayOf(0f, 9.8f, 0f)
    private val onItsSide = floatArrayOf(9.8f, 0f, 0f)
    private val flat = floatArrayOf(0f, 0f, 9.8f)

    // What a turn upright, on its side, flat and back reports, with a sample every gapMs
    private fun reports(gapMs: Long, accelerometer: Boolean): List<Int> {
        val coarse = CoarseOrientation()
        val samples = listOf(upright, onItsSide, flat, upright).flatMap { held -> List((3_000 / gapMs).toInt()) { held } }
        return samples.mapIndexedNotNull { i, v -> coarse.feed(v, accelerometer, i * gapMs) }
    }

    @Test
    fun `a faster sensor reports the same turns, each once`() {
        for (accelerometer in listOf(false, true)) {
            assertEquals(listOf(0, 270, 0), reports(200L, accelerometer))
            assertEquals(listOf(0, 270, 0), reports(33L, accelerometer))
        }
    }

    @Test
    fun `samples between the slow ones are left out of the smoothing`() {
        val coarse = CoarseOrientation()
        assertEquals(0, coarse.feed(upright, true, 0L))
        // Were these smoothed in, the phone would count as turned before the next slow sample
        for (at in 33L..165L step 33L) assertEquals(null, coarse.feed(onItsSide, true, at))
        assertEquals(null, coarse.feed(onItsSide, true, 200L))
    }
}
