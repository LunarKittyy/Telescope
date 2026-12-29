package com.telescope

import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertFalse
import org.junit.jupiter.api.Assertions.assertNull
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test

class DynamicFrameRateTest {

    private val w = 1920
    private val h = 1080

    // Feeds the same bitrate every 250 ms for seconds; returns every rate it stepped to, in order.
    private var now = 0L
    private fun DynamicFrameRate.hold(mbps: Double, seconds: Int): List<Int> {
        val steps = mutableListOf<Int>()
        repeat(seconds * 4) {
            now += 250
            update(now, (mbps * 1_000_000).toInt(), w, h)?.let { steps += it }
        }
        return steps
    }

    @Test
    fun `steps down through the usual rates and never under 15`() {
        assertEquals(listOf(120, 60, 30, 24, 20, 15), DynamicFrameRate(120).rungs)
        assertEquals(listOf(60, 30, 24, 20, 15), DynamicFrameRate(60).rungs)
        assertEquals(listOf(30, 24, 20, 15), DynamicFrameRate(30).rungs)
        assertEquals(listOf(24, 20, 15), DynamicFrameRate(24).rungs)
        assertEquals(listOf(15), DynamicFrameRate(15).rungs)
        assertEquals(listOf(10), DynamicFrameRate(10).rungs)
    }

    @Test
    fun `only rates the camera can be held to are rungs`() {
        assertEquals(listOf(30, 24, 15), DynamicFrameRate(30) { it != 20 }.rungs)
        assertEquals(listOf(30), DynamicFrameRate(30) { false }.rungs)
    }

    @Test
    fun `a thin bitrate right after a stall isn't a slow link`() {
        val r = DynamicFrameRate(30)
        val stall = now
        val steps = mutableListOf<Int>()
        repeat(14 * 4) {  // DynamicBitrate's floor and climb back after the stall
            now += 250
            r.update(now, 500_000, w, h, lastStallCutMs = stall)?.let { steps += it }
        }
        assertEquals(emptyList<Int>(), steps)
        assertEquals(listOf(15), r.hold(0.5, 5))  // still thin well after it: that's the link
    }

    @Test
    fun `a link that carries Auto's bitrate keeps the rate asked for`() {
        val r = DynamicFrameRate(30)
        assertEquals(emptyList<Int>(), r.hold(8.0, 120))
        assertEquals(30, r.fps)
        assertNull(r.cap)
    }

    @Test
    fun `a thin link steps straight down to the first rung the bitrate is enough for`() {
        val r = DynamicFrameRate(30)
        // Auto at 1080p30 is about 8 Mbps; 2 Mbps is a quarter of it. 20 fps is the first rung it's enough for.
        assertEquals(listOf(20), r.hold(2.0, 60))
        assertEquals(20, r.cap)
    }

    // A picture whose encoder makes needs Mbps of it at 30 fps, however much more it may
    private fun DynamicFrameRate.holdStill(mbps: Double, needs: Double, seconds: Int): List<Int> {
        val steps = mutableListOf<Int>()
        repeat(seconds * 4) {
            now += 250
            val bitrate = (mbps * 1_000_000).toInt()
            update(now, bitrate, w, h, output = minOf(bitrate, (needs * 1_000_000 * fps / 30).toInt()))?.let { steps += it }
        }
        return steps
    }

    @Test
    fun `a still scene that needs little keeps its frames on a thin link`() {
        assertEquals(emptyList<Int>(), DynamicFrameRate(30).holdStill(0.7, needs = 0.6, seconds = 60))
    }

    @Test
    fun `a camera with only 15 and 30 fps gets back to 30 where the bitrate stops climbing on a still scene`() {
        val r = DynamicFrameRate(30) { it == 15 }
        assertEquals(listOf(15), r.holdStill(0.5, needs = 0.7, seconds = 20))
        assertEquals(listOf(30), r.holdStill(0.7, needs = 0.7, seconds = 6))
    }

    @Test
    fun `a still scene gets its frames back once they fit, without going back and forth`() {
        val r = DynamicFrameRate(30)
        assertEquals(listOf(15), r.holdStill(0.5, needs = 0.7, seconds = 20))
        assertEquals(emptyList<Int>(), r.holdStill(0.45, needs = 0.7, seconds = 60))
        assertEquals(listOf(30), r.holdStill(1.0, needs = 0.7, seconds = 6))
        assertEquals(emptyList<Int>(), r.holdStill(0.85, needs = 0.7, seconds = 60))
    }

    @Test
    fun `waits before stepping, and between steps`() {
        val r = DynamicFrameRate(30)
        assertEquals(emptyList<Int>(), r.hold(2.5, 3))  // under DOWN_MS of a thin link
        assertEquals(listOf(24), r.hold(2.5, 2))  // 24 fps is enough for 2.5 Mbps
        assertEquals(emptyList<Int>(), r.hold(1.0, 9))  // thinner, but settling after the step
        assertEquals(listOf(15), r.hold(1.0, 2))
    }

    @Test
    fun `a short dip doesn't count`() {
        val r = DynamicFrameRate(30)
        repeat(10) {
            r.hold(1.0, 3)
            r.hold(8.0, 1)
        }
        assertNull(r.cap)
    }

    @Test
    fun `climbs back once the link has room, more slowly than it came down`() {
        val r = DynamicFrameRate(30)
        r.hold(1.0, 60)
        assertEquals(15, r.fps)
        // Room for 20 but not yet for 24 (60% of Auto at 24 is about 3.9 Mbps)
        assertEquals(listOf(20), r.hold(3.5, 40))
        assertEquals(listOf(24, 30), r.hold(8.0, 60))
        assertNull(r.cap)
    }

    @Test
    fun `doesn't flap around a threshold`() {
        val r = DynamicFrameRate(30)
        var steps = 0
        // Wobbling either side of 35% of Auto at 30 fps, every other second
        repeat(60) { i -> steps += r.hold(if (i % 2 == 0) 2.6 else 3.1, 1).size }
        assertTrue(steps <= 1, "$steps steps")
    }

    @Test
    fun `on a slow link with the real Dynamic bitrate it ends at fewer, fuller frames`() {
        val fps = 30
        val dyn = DynamicBitrate(H264Stream.defaultBitrate(w, h, fps), H264Stream.dynamicCeiling(w, h, fps))
        val rate = DynamicFrameRate(fps)
        val linkBps = 1_800_000.0
        var backlogBits = 0.0
        var t = 0L
        var queueMs = 0L
        repeat(4 * 90) {
            t += 250
            // The encoder makes about what it's asked for; the link takes what it can of the backlog
            val encoded = dyn.bitrate * 0.25 * 0.9
            backlogBits += encoded
            val sent = minOf(backlogBits, linkBps * 0.25)
            backlogBits -= sent
            queueMs = (backlogBits / linkBps * 1000).toLong()
            dyn.update(DynamicBitrate.Sample(t, queueMs, (sent / 8).toLong(), (encoded / 8).toLong()))
            rate.update(t, dyn.bitrate, w, h)
        }
        assertTrue(rate.fps < fps, "still at ${rate.fps} fps with ${dyn.bitrate} bps")
        assertTrue(queueMs < 200, "video still queueing: $queueMs ms")
    }
}

class HeatStepTest {
    @Test
    fun `severe caps at 24 and critical at 15, cooler leaves the rate alone`() {
        assertEquals(null, HeatStep.cap(2, 30))
        assertEquals(24, HeatStep.cap(HeatStep.SEVERE, 30))
        assertEquals(15, HeatStep.cap(HeatStep.CRITICAL, 60))
        assertEquals(15, HeatStep.cap(6, 30))  // shutdown is past critical
    }

    @Test
    fun `a rate already under the cap isn't touched`() {
        assertEquals(null, HeatStep.cap(HeatStep.SEVERE, 24))
        assertEquals(null, HeatStep.cap(HeatStep.CRITICAL, 15))
    }

    @Test
    fun `it caps at the fastest rate the camera can be held to under the limit`() {
        assertEquals(20, HeatStep.cap(HeatStep.SEVERE, 30) { it != 24 })
        assertEquals(null, HeatStep.cap(HeatStep.SEVERE, 30) { false })
    }

    @Test
    fun `a forecast of severe heat eases off early, and nothing else changes Android's own status`() {
        assertEquals(HeatStep.SEVERE, HeatStep.status(0, 1.02f))
        assertEquals(1, HeatStep.status(1, 0.7f))
        assertEquals(HeatStep.CRITICAL, HeatStep.status(HeatStep.CRITICAL, 1.5f))  // already hotter than the forecast
        assertEquals(0, HeatStep.status(0, Float.NaN))  // no forecast on this phone
        assertEquals(0, HeatStep.status(0, Float.POSITIVE_INFINITY))
    }

    private val sizes = listOf(3840 to 2160, 1920 to 1080, 1440 to 1080, 1280 to 720, 960 to 720, 640 to 480)

    @Test
    fun `critical drops to 720p in the same shape, anything cooler keeps the size`() {
        assertEquals(1280 to 720, HeatStep.size(HeatStep.CRITICAL, 1920 to 1080, sizes))
        assertEquals(960 to 720, HeatStep.size(HeatStep.CRITICAL, 1440 to 1080, sizes))
        assertEquals(null, HeatStep.size(HeatStep.SEVERE, 1920 to 1080, sizes))
        assertEquals(1280 to 720, HeatStep.size(6, 3840 to 2160, sizes))  // shutdown is past critical
    }

    @Test
    fun `a size already at 720p or under, or without a smaller one in its shape, isn't touched`() {
        assertEquals(null, HeatStep.size(HeatStep.CRITICAL, 1280 to 720, sizes))
        assertEquals(null, HeatStep.size(HeatStep.CRITICAL, 640 to 480, sizes))
        assertEquals(null, HeatStep.size(HeatStep.CRITICAL, 1920 to 1080, listOf(1920 to 1080, 960 to 720)))
    }

    @Test
    fun `it skips sizes the encoder can't take`() {
        assertEquals(null, HeatStep.size(HeatStep.CRITICAL, 1920 to 1080, sizes) { w, _ -> w != 1280 })
    }

    @Test
    fun `the size on a new lens follows what that lens offers`() {
        val without720 = listOf(1920 to 1080, 960 to 720)
        assertEquals(1280 to 720, HeatStep.effective(HeatStep.CRITICAL, 1920 to 1080, sizes))
        assertEquals(1920 to 1080, HeatStep.effective(HeatStep.CRITICAL, 1920 to 1080, without720))
        assertEquals(1920 to 1080, HeatStep.effective(HeatStep.SEVERE, 1920 to 1080, sizes))
    }

    @Test
    fun `severe drops the size only once the rate has no lower step left`() {
        assertEquals(null, HeatStep.size(HeatStep.SEVERE, 1920 to 1080, sizes, fpsLeft = true))
        assertEquals(1280 to 720, HeatStep.size(HeatStep.SEVERE, 1920 to 1080, sizes, fpsLeft = false))
        assertEquals(null, HeatStep.size(2, 1920 to 1080, sizes, fpsLeft = false))  // moderate is no reason
        assertEquals(1920 to 1080, HeatStep.effective(HeatStep.SEVERE, 1920 to 1080, sizes, fpsLeft = true))
        assertEquals(1280 to 720, HeatStep.effective(HeatStep.SEVERE, 1920 to 1080, sizes, fpsLeft = false))
    }

    @Test
    fun `it steps back up as it cools, size first back once the rate is capped again`() {
        // Asked 24 fps: severe has no rate step, so it drops the size; at moderate both are back
        assertEquals(1280 to 720, HeatStep.effective(HeatStep.SEVERE, 1920 to 1080, sizes, fpsLeft = HeatStep.cap(HeatStep.SEVERE, 24) != null))
        assertEquals(1920 to 1080, HeatStep.effective(2, 1920 to 1080, sizes, fpsLeft = HeatStep.cap(2, 24) != null))
    }

    @Test
    fun `it pauses at critical and resumes only once cooled to severe`() {
        assertEquals(false, HeatStep.paused(HeatStep.SEVERE, false))
        assertEquals(true, HeatStep.paused(HeatStep.CRITICAL, false))
        assertEquals(true, HeatStep.paused(6, false))  // shutdown is past critical
        // Hysteresis: still paused at critical, resumed at severe or cooler
        assertEquals(true, HeatStep.paused(HeatStep.CRITICAL, true))
        assertEquals(false, HeatStep.paused(HeatStep.SEVERE, true))
        assertEquals(false, HeatStep.paused(0, true))
    }

    @Test
    fun `after resuming at severe it is capped, not at full again`() {
        assertEquals(false, HeatStep.paused(HeatStep.SEVERE, true))
        assertEquals(24, HeatStep.cap(HeatStep.SEVERE, 30))
    }

    @Test
    fun `a heat report that comes after the stop is not taken for one the next stream was told`() {
        val told = HeatTold()
        told.begin()
        assertTrue(told.isNews(HeatStep.SEVERE))
        assertFalse(told.isNews(HeatStep.SEVERE))
        told.end()
        assertFalse(told.isNews(HeatStep.CRITICAL))
        told.begin()
        assertTrue(told.isNews(HeatStep.CRITICAL))
    }
}
