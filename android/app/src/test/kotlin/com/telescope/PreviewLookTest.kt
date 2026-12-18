package com.telescope

import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertFalse
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test
import java.nio.ByteBuffer

class PreviewLookTest {
    private fun pixels(vararg rawAndShown: Pair<Int, Int>) = ByteBuffer.allocate(rawAndShown.size * 4).apply {
        rawAndShown.forEachIndexed { i, (raw, shown) -> put(i * 4, raw.toByte()); put(i * 4 + 1, shown.toByte()) }
    }

    @Test
    fun `video range is stretched only when the GPU hasn't`() {
        assertEquals(true, needsRangeExpansion(pixels(235 to 235, 30 to 30)))
        assertEquals(false, needsRangeExpansion(pixels(235 to 255, 30 to 16)))
        assertEquals(false, needsRangeExpansion(pixels(255 to 255, 30 to 30)), "full range stream")
        assertEquals(null, needsRangeExpansion(pixels(120 to 120, 110 to 110)), "too grey to tell")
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
