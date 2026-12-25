package com.telescope

import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertFalse
import org.junit.jupiter.api.Assertions.assertNull
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test

class PreviewLookTest {
    private fun space(standard: Int, transfer: Int, range: Int) = (standard shl 16) or (transfer shl 22) or (range shl 27)

    // [y], [u], [v] in 0..255 through the conversion, back in 0..255
    private fun YuvConversion.rgb(y: Int, u: Int = 128, v: Int = 128) = List(3) { row ->
        val yuv = listOf(y, u, v)
        val value = (0..2).sumOf { (matrix[it * 3 + row] * (yuv[it] / 255f - offset[it])).toDouble() }
        Math.round(value.coerceIn(0.0, 1.0) * 255).toInt()
    }

    private fun conversion(dataSpace: Int) = previewConversion(33, true, dataSpace)

    @Test
    fun `the pass converts only on Android 13 with raw sampling`() {
        assertNull(previewConversion(32, true, space(1, 3, 2)))
        assertNull(previewConversion(33, false, space(1, 3, 2)))
    }

    @Test
    fun `video range is stretched to full`() {
        for (space in listOf(space(1, 3, 2), 0x104)) {
            val c = conversion(space)!!
            assertEquals(listOf(255, 255, 255), c.rgb(235))
            assertEquals(listOf(0, 0, 0), c.rgb(16))
        }
    }

    @Test
    fun `the matrix follows the dataspace`() {
        val red709 = conversion(space(1, 3, 2))!!.rgb(63, 102, 240)
        val red601 = conversion(space(4, 3, 2))!!.rgb(81, 90, 240)
        for (red in listOf(red709, red601)) assertTrue(red[0] >= 254 && red[1] <= 1 && red[2] <= 1, "$red")
    }

    @Test
    fun `full range goes through as it is on the way to the computer, and nothing is guessed there either`() {
        for (space in listOf(space(2, 3, 1), 0x101)) {
            val c = previewConversion(33, true, space, fullToo = true)!!
            assertEquals(listOf(255, 255, 255), c.rgb(255))
            assertEquals(listOf(16, 16, 16), c.rgb(16))
        }
        assertNull(previewConversion(33, true, space(2, 3, 0), fullToo = true))
    }

    @Test
    fun `full range and unsaid buffers are left alone`() {
        for (space in listOf(0, 0x101, space(2, 3, 1), space(0, 3, 2), space(1, 3, 0), space(3, 3, 2), space(1, 3, 3))) {
            assertNull(conversion(space), "$space")
        }
    }

    @Test
    fun `the pass is given up after three failed camera frames in a row`() {
        val failures = DrawFailures()
        assertFalse(failures.givesUp(drawn = false, newFrame = true))
        assertFalse(failures.givesUp(drawn = false, newFrame = false), "a redraw isn't a camera frame")
        assertFalse(failures.givesUp(drawn = false, newFrame = true))
        assertFalse(failures.givesUp(drawn = true, newFrame = true))
        repeat(2) { assertFalse(failures.givesUp(drawn = false, newFrame = true)) }
        assertTrue(failures.givesUp(drawn = false, newFrame = true))
    }

    @Test
    fun `HDR and wide gamut are left alone`() {
        assertNull(conversion(space(6, 7, 2)))
        assertNull(conversion(space(6, 8, 2)))
        assertNull(conversion(space(6, 3, 2)))
    }

    @Test
    fun `the defaults are the desktop's, red peaking at 5 and zebras at 95 percent`() {
        val look = PreviewLook()
        assertFalse(look.peaking)
        assertFalse(look.zebras)
        assertEquals(PeakingColour.RED, look.peakingColour)
        assertEquals(62, look.edgeFrom)  // (200 - 5 * 15) / 2
        assertEquals(242, look.zebraFrom)  // 95% of 255 is 242.25
    }

    @Test
    fun `a higher peaking level outlines softer edges`() {
        assertEquals(92, PreviewLook(peakingLevel = 1).edgeFrom)
        assertEquals(25, PreviewLook(peakingLevel = 10).edgeFrom)
        assertEquals(25, PreviewLook(peakingLevel = 99).edgeFrom)  // held to the range
        assertEquals(92, PreviewLook(peakingLevel = -3).edgeFrom)
    }

    @Test
    fun `zebra levels round half to even and stay in 70 to 100`() {
        assertEquals(178, PreviewLook(zebraLevel = 70).zebraFrom)  // 178.5 goes to the even one
        assertEquals(255, PreviewLook(zebraLevel = 100).zebraFrom)
        assertEquals(178, PreviewLook(zebraLevel = 10).zebraFrom)
        assertEquals(255, PreviewLook(zebraLevel = 400).zebraFrom)
    }
}

class MagnifyTest {
    @Test
    fun `no zoom shows the whole picture wherever the centre is`() {
        val w = Magnify.window(1f, 0.2f, 0.9f)
        assertEquals(1f, w.scale, 1e-6f)
        assertEquals(0f, w.left, 1e-6f)
        assertEquals(0f, w.top, 1e-6f)
    }

    @Test
    fun `three times shows a third of the picture around the point`() {
        val w = Magnify.window(3f, 0.5f, 0.5f)
        assertEquals(1f / 3f, w.scale, 1e-6f)
        assertEquals(1f / 3f, w.left, 1e-6f)
        assertEquals(1f / 3f, w.top, 1e-6f)
    }

    @Test
    fun `the window stays inside the picture near an edge`() {
        val w = Magnify.window(3f, 0.02f, 0.99f)
        assertEquals(0f, w.left, 1e-6f)
        assertEquals(1f - 1f / 3f, w.top, 1e-6f)
    }

    @Test
    fun `a tap in the view lands where the window shows it`() {
        val w = Magnify.window(3f, 0.5f, 0.5f)
        val (x, y) = Magnify.toPicture(w, 0.5f, 0.5f)
        assertEquals(0.5f, x, 1e-6f)
        assertEquals(0.5f, y, 1e-6f)
        val (cx, cy) = Magnify.toPicture(w, 1f, 0f)
        assertEquals(2f / 3f, cx, 1e-6f)
        assertEquals(1f / 3f, cy, 1e-6f)
    }

    @Test
    fun `a window cannot zoom out past the picture`() {
        assertEquals(1f, Magnify.window(0.2f, 0.5f, 0.5f).scale, 1e-6f)
    }
}

class PreviewMotionTest {
    private val on = MagnifyAim(true, 0.3f, 0.6f)
    private val off = MagnifyAim(false)

    private fun run(motion: PreviewMotion, ms: Int, aim: MagnifyAim, look: PreviewLook = PreviewLook()): PreviewMotion.Frame {
        var frame = motion.step(0f, aim, look, true)
        repeat(ms / 16) { frame = motion.step(0.016f, aim, look, true) }
        return frame
    }

    @Test
    fun `nothing on means a plain still picture`() {
        val motion = PreviewMotion()
        val frame = motion.step(0.016f, off, PreviewLook(), true)
        assertEquals(1f, frame.window.scale, 1e-6f)
        assertEquals(0f, frame.edgeMix, 0f)
        assertEquals(0f, frame.zebraMix, 0f)
        assertFalse(motion.moving)
    }

    @Test
    fun `magnify grows to five times without a jump, centres on the point and comes back`() {
        val motion = PreviewMotion()
        var last = 1f
        var biggestStep = 0f
        repeat(40) {
            val s = motion.step(0.016f, on, PreviewLook(), true).window.scale
            assertTrue(s <= last + 1e-6f, "only ever gets smaller on the way in")
            biggestStep = max(biggestStep, last - s)
            last = s
        }
        assertEquals(1f / 5f, last, 0.01f)
        assertTrue(biggestStep < 0.2f, "no frame jumps: $biggestStep")
        // Up, it centres on the point: centre 0.3 of a fifth-size window runs from 0.3 - 1/10, held inside
        val up = run(motion, 800, on)
        assertEquals(0.3f - 1f / 10f, up.window.left, 0.01f)
        assertEquals(0.6f - 1f / 10f, up.window.top, 0.01f)
        val back = run(motion, 800, off)
        assertEquals(1f, back.window.scale, 1e-3f)
        assertFalse(motion.moving)
    }

    private fun max(a: Float, b: Float) = if (a > b) a else b

    @Test
    fun `turning magnify off half way turns back from where it is`() {
        val motion = PreviewMotion()
        repeat(6) { motion.step(0.016f, on, PreviewLook(), true) }
        val mid = motion.step(0.016f, on, PreviewLook(), true).window.scale
        assertTrue(mid < 1f && mid > 1f / 5f)
        val next = motion.step(0.016f, off, PreviewLook(), true).window.scale
        assertTrue(abs(next - mid) < 0.05f, "no snap: $mid then $next")
        assertTrue(motion.moving)
    }

    @Test
    fun `peaking and zebras fade in and out`() {
        val motion = PreviewMotion()
        val look = PreviewLook(peaking = true, zebras = true)
        val first = motion.step(0.016f, off, look, true)
        assertTrue(first.edgeMix < 0.5f && first.zebraMix < 0.5f, "starts from nothing, no flash")
        val up = run(motion, 600, off, look)
        assertEquals(1f, up.edgeMix, 1e-3f)
        assertEquals(1f, up.zebraMix, 1e-3f)
        val down = run(motion, 600, off, PreviewLook())
        assertEquals(0f, down.edgeMix, 1e-3f)
        assertEquals(0f, down.zebraMix, 1e-3f)
        assertFalse(motion.moving)
    }

    @Test
    fun `without animation everything lands at once`() {
        val motion = PreviewMotion()
        val frame = motion.step(0.016f, on, PreviewLook(peaking = true), false)
        assertEquals(1f / 5f, frame.window.scale, 1e-6f)
        assertEquals(1f, frame.edgeMix, 1e-6f)
        assertFalse(motion.moving)
    }

    private fun abs(v: Float) = if (v < 0) -v else v
}
