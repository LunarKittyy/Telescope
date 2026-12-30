package com.telescope

import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertFalse
import org.junit.jupiter.api.Assertions.assertNull
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test

// The mode lists are what real phones report
class OverdriveTest {
    private fun modes(ranges: List<Pair<Int, Int>>, vararg sizes: Pair<Int, Int>) = sizes.map { HighSpeedMode(it.first, it.second, ranges) }

    private val upTo120 = listOf(30 to 120, 120 to 120)
    private val upTo240 = upTo120 + listOf(30 to 240, 240 to 240)
    private val back720 = modes(listOf(30 to 120, 60 to 120, 120 to 120, 30 to 240, 60 to 240, 240 to 240), 1280 to 720, 960 to 540)
    private val with4k = modes(upTo120, 3840 to 2160) + modes(upTo240, 1920 to 1080, 1280 to 720)

    @Test
    fun `the computer's effects stay off the phone only at the full rate of the mode`() {
        assertFalse(Overdrive.takesGate(active = true, fps = 120))
        assertTrue(Overdrive.takesGate(active = true, fps = 60))
        assertTrue(Overdrive.takesGate(active = false, fps = 30))
    }

    @Test
    fun `a lens that stops at 30 gains 60 and 120, only at the mode's sizes`() {
        assertEquals(listOf(OverdriveSize(1280, 720, listOf(60, 120)), OverdriveSize(960, 540, listOf(60, 120))), Overdrive.offered(back720, 30))
        assertEquals(listOf(OverdriveSize(1280, 720, listOf(60, 120))), Overdrive.offered(modes(upTo120, 1280 to 720), 30))
    }

    @Test
    fun `a lens that does 60 anyway only gains 120`() {
        assertEquals(listOf(3840 to 2160, 1920 to 1080, 1280 to 720), Overdrive.offered(with4k, 60).map { it.width to it.height })
        assertTrue(Overdrive.offered(with4k, 60).all { it.rates == listOf(120) })
    }

    @Test
    fun `nothing to offer without modes, or where they add nothing`() {
        assertEquals(emptyList<OverdriveSize>(), Overdrive.offered(emptyList(), 30))
        assertEquals(emptyList<OverdriveSize>(), Overdrive.offered(back720, 120))
        // Only a range that lets the camera drift: Preview beside the stream needs a fixed one
        assertEquals(emptyList<OverdriveSize>(), Overdrive.offered(modes(listOf(30 to 120), 1280 to 720), 30))
    }

    @Test
    fun `a rate the encoder can't do at a size isn't offered there`() {
        val offered = Overdrive.offered(with4k, 30) { w, _, fps -> w < 3840 || fps <= 60 }
        assertEquals(listOf(listOf(60), listOf(60, 120), listOf(60, 120)), offered.map { it.rates })
        assertEquals(2, Overdrive.offered(with4k, 60) { w, _, _ -> w < 3840 }.size)
    }

    @Test
    fun `only a rate past the usual ones runs in the mode`() {
        val offered = Overdrive.offered(back720, 30)
        assertTrue(Overdrive.runs(offered, 1280, 720, 60))
        assertTrue(Overdrive.runs(offered, 1280, 720, 120))
        assertFalse(Overdrive.runs(offered, 1280, 720, 30))
        assertFalse(Overdrive.runs(offered, 1920, 1080, 60))
        assertFalse(Overdrive.runs(Overdrive.offered(with4k, 60), 1920, 1080, 60))
    }

    @Test
    fun `a failure turns it down until the switch goes off and on`() {
        val s = OverdriveSwitch()
        assertFalse(s.allowed)
        assertTrue(s.set(true))
        assertTrue(s.allowed)
        s.failed(Overdrive.REFUSED)
        s.failed(Overdrive.STOPPED)  // the first reason stays
        assertEquals(Overdrive.REFUSED, s.error)
        assertFalse(s.allowed)
        assertFalse(s.set(true))  // the computer sends its settings again after a drop: not a new try
        assertFalse(s.allowed)
        s.set(false)
        assertNull(s.error)
        s.set(true)
        assertTrue(s.allowed)
    }

    @Test
    fun `an app that went away in the middle of a try doesn't try again by itself`() {
        val s = OverdriveSwitch(triedAndDied = true)
        assertNull(s.error)
        s.set(true)
        assertEquals(Overdrive.STOPPED, s.error)
        s.set(false)
        s.set(true)
        assertTrue(s.allowed)
    }

    @Test
    fun `the lens it runs on takes nothing by hand and keeps the rest`() {
        val back = TestCameras.backFull
        assertEquals(back.copy(supportsManualSensor = false, supportsManualWB = false, supportsManualFocus = false), Overdrive.lens(back))
    }

    private fun OverdriveWatch.after(vararg rates: Double) = rates.map { look(100, it) }

    @Test
    fun `a mode that gives no more than the usual one is given up, after a second look`() {
        assertEquals(listOf(OverdriveWatch.Seen.FINE, OverdriveWatch.Seen.FINE), OverdriveWatch(30, 60).after(60.0, 57.2))
        assertEquals(listOf(OverdriveWatch.Seen.UNSURE, OverdriveWatch.Seen.SLOW), OverdriveWatch(30, 60).after(30.0, 29.5))
        assertEquals(listOf(OverdriveWatch.Seen.UNSURE, OverdriveWatch.Seen.SLOW), OverdriveWatch(60, 120).after(60.0, 61.0))
        assertEquals(OverdriveWatch.Seen.FINE, OverdriveWatch(30, 120).look(100, 60.0))  // half of what it promised is still twice the usual
        // A hiccup, or a photo in between, starts the count again
        assertEquals(listOf(OverdriveWatch.Seen.UNSURE, OverdriveWatch.Seen.FINE, OverdriveWatch.Seen.UNSURE), OverdriveWatch(30, 60).after(20.0, 60.0, 20.0))
        val watch = OverdriveWatch(30, 60)
        watch.after(0.0)
        watch.skip()
        assertEquals(OverdriveWatch.Seen.UNSURE, watch.look(100, 0.0))
    }

    @Test
    fun `a picture that never comes or stops later is told from a slow one`() {
        assertEquals(OverdriveWatch.Seen.STOPPED, OverdriveWatch(30, 60).look(0, 0.0))
        assertEquals(listOf(OverdriveWatch.Seen.FINE, OverdriveWatch.Seen.UNSURE, OverdriveWatch.Seen.STOPPED), OverdriveWatch(30, 60).after(60.0, 0.0, 0.0))
    }

    @Test
    fun `an encoder that takes all of the camera's frames is noticed`() {
        assertEquals(OverdriveWatch.Seen.NOT_THINNED, OverdriveWatch(30, 60).look(100, 113.0))
        assertEquals(OverdriveWatch.Seen.FINE, OverdriveWatch(30, 120).look(100, 119.0))
    }

    @Test
    fun `a phone that got too hot stays in the usual mode for a while`() {
        val rest = OverdriveRest()
        assertNull(rest.heat(running = false, tooHot = true, nowMs = 0))  // hot, and not from Overdrive
        assertNull(rest.heat(running = false, tooHot = false, nowMs = 1_000))
        assertFalse(rest.resting(1_000))
        assertNull(rest.heat(running = true, tooHot = true, nowMs = 2_000))
        assertNull(rest.heat(running = false, tooHot = true, nowMs = 3_000))  // hotter still, in the usual mode by now
        assertTrue(rest.resting(4_000))
        assertEquals(OverdriveRest.REST_MS, rest.heat(running = false, tooHot = false, nowMs = 5_000))
        assertTrue(rest.resting(5_000 + OverdriveRest.REST_MS - 1))
        assertFalse(rest.resting(5_000 + OverdriveRest.REST_MS))
        rest.heat(running = true, tooHot = true, nowMs = 0)
        rest.clear()
        assertFalse(rest.resting(1))
    }
}
