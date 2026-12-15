package com.telescope

import java.nio.ByteBuffer
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertFalse
import org.junit.jupiter.api.Assertions.assertNull
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test

class PreviewPassTest {
    private fun pixels(green: Int) = ByteBuffer.wrap(ByteArray(16 * 4) {
        when (it % 4) {
            1 -> green.toByte()
            3 -> 255.toByte()
            else -> 0
        }
    })

    @Test
    fun `every pixel must match the same zero YUV conversion within two levels`() {
        for (g in listOf(136, 77, 84)) {
            val rgba = pixels(g).put(0, 2).put(1, (g - 2).toByte()).put(2, 2)
            assertEquals(g, zeroYuvGreen(rgba))
            assertNull(zeroYuvGreen(rgba.put(61, (g + 3).toByte())))
        }
        assertNull(zeroYuvGreen(pixels(136).put(60, 3)))
        assertNull(zeroYuvGreen(pixels(136).put(62, 3)))
        assertNull(zeroYuvGreen(pixels(136).put(61, 77)))
        for (g in listOf(0, 128, 150, 255)) assertNull(zeroYuvGreen(pixels(g)))
    }

    @Test
    fun `only three distinct zero frames after warmup fail the pass`() {
        var reads = 0
        val reports = mutableListOf<Pair<Int, ByteBuffer?>>()
        val probe = PreviewProbe({ frame, rgb -> reports += frame to rgb }) { reads++; pixels(135) }
        for (time in 1L..3L) assertFalse(probe.failed(time))
        assertEquals(0, reads)
        for (time in listOf(4L, 4L, 4L, 5L)) assertFalse(probe.failed(time))
        assertTrue(probe.failed(6L))
        assertEquals(3, reads)
        assertEquals(listOf(4 to pixels(135)), reports)
    }

    @Test
    fun `a different picture or an unavailable read ends probing for this pass`() {
        for (second in listOf(pixels(136).put(62, 20), pixels(77), null)) {
            var reads = 0
            val probe = PreviewProbe { if (++reads == 2) second else pixels(136) }
            for (time in 1L..20L) assertFalse(probe.failed(time))
            assertEquals(2, reads)
        }
    }
}

class PreviewPassHostTest {
    @Test
    fun `a failed lens stays plain across size changes and switches while other lenses keep GL`() {
        val lenses = PreviewPassHost.Lenses()
        val wide = PreviewPassHost.Shape("4", 1920, 1080, 90)
        val main = wide.copy(camera = "0")
        assertTrue(lenses.begin(wide))
        assertTrue(lenses.fail(wide))
        assertFalse(lenses.reuse(wide))
        assertFalse(lenses.begin(wide))
        assertTrue(lenses.begin(main))
        assertTrue(lenses.reuse(main.copy()))
        assertFalse(lenses.begin(main, enabled = false))
        assertFalse(lenses.reuse(main))
        assertFalse(lenses.fail(main))
        assertTrue(lenses.begin(main))
        assertFalse(lenses.begin(wide.copy(width = 1280, height = 720)))
        val next = main.copy()
        assertTrue(lenses.begin(next))
        assertFalse(lenses.fail(main))
        assertTrue(lenses.active(next))
    }
}
