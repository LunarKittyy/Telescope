package com.telescope

import org.junit.jupiter.api.Assertions.assertEquals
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
    fun `rungs step down through usual rates, never under 15, and filter by supported camera rates`() {
        assertEquals(listOf(60, 30, 24, 20, 15), DynamicFrameRate(60).rungs, "60 fps")
        assertEquals(listOf(30, 24, 20, 15), DynamicFrameRate(30).rungs, "30 fps")
        assertEquals(listOf(24, 20, 15), DynamicFrameRate(24).rungs, "24 fps")
        assertEquals(listOf(15), DynamicFrameRate(15).rungs, "15 fps")
        assertEquals(listOf(10), DynamicFrameRate(10).rungs, "10 fps")
        assertEquals(listOf(30, 24, 15), DynamicFrameRate(30) { it != 20 }.rungs, "camera skips 20")
        assertEquals(listOf(30), DynamicFrameRate(30) { false }.rungs, "camera supports no lower caps")
    }

    @Test
    fun `thin links step down after settling waits while adequate links, short dips, and post-stall windows hold`() {
        val afterStall = DynamicFrameRate(30)
        val stall = now
        val postStallSteps = mutableListOf<Int>()
        repeat(14 * 4) {
            now += 250
            afterStall.update(now, 500_000, w, h, lastStallCutMs = stall)?.let { postStallSteps += it }
        }
        assertEquals(emptyList<Int>(), postStallSteps, "post-stall window ignored")
        assertEquals(listOf(15), afterStall.hold(0.5, 5), "still thin well after stall")

        val adequate = DynamicFrameRate(30)
        assertEquals(emptyList<Int>(), adequate.hold(8.0, 120), "adequate link keeps rate")
        assertEquals(30, adequate.fps)
        assertNull(adequate.cap)

        val direct = DynamicFrameRate(30)
        assertEquals(listOf(20), direct.hold(2.0, 60), "steps straight to first rung 2 Mbps fits")
        assertEquals(20, direct.cap)

        val settling = DynamicFrameRate(30)
        assertEquals(emptyList<Int>(), settling.hold(2.5, 3), "under DOWN_MS wait")
        assertEquals(listOf(24), settling.hold(2.5, 2), "steps to 24")
        assertEquals(emptyList<Int>(), settling.hold(1.0, 9), "settling between steps")
        assertEquals(listOf(15), settling.hold(1.0, 2), "steps to 15 after settle")

        val dips = DynamicFrameRate(30)
        repeat(10) {
            dips.hold(1.0, 3)
            dips.hold(8.0, 1)
        }
        assertNull(dips.cap, "short dips do not cap")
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
    fun `thermal rate caps enforce severe and critical limits without touching lower or unsupported rates`() {
        assertEquals(null, HeatStep.cap(2, 30), "moderate untouched")
        assertEquals(24, HeatStep.cap(HeatStep.SEVERE, 30), "severe caps 30 to 24")
        assertEquals(15, HeatStep.cap(HeatStep.CRITICAL, 60), "critical caps 60 to 15")
        assertEquals(15, HeatStep.cap(6, 30), "shutdown caps like critical")
        assertEquals(null, HeatStep.cap(HeatStep.SEVERE, 24), "already at severe cap")
        assertEquals(null, HeatStep.cap(HeatStep.CRITICAL, 15), "already at critical cap")
        assertEquals(20, HeatStep.cap(HeatStep.SEVERE, 30) { it != 24 }, "picks next supported rate under cap")
        assertEquals(null, HeatStep.cap(HeatStep.SEVERE, 30) { false }, "no supported rate under cap")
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
    fun `critical drops size to 720p in matching aspect when supported and skips smaller or unavailable sizes`() {
        assertEquals(1280 to 720, HeatStep.size(HeatStep.CRITICAL, 1920 to 1080, sizes), "16:9 1080p -> 720p")
        assertEquals(960 to 720, HeatStep.size(HeatStep.CRITICAL, 1440 to 1080, sizes), "4:3 1080p -> 720p")
        assertEquals(null, HeatStep.size(HeatStep.SEVERE, 1920 to 1080, sizes), "severe keeps size when fps left")
        assertEquals(1280 to 720, HeatStep.size(6, 3840 to 2160, sizes), "shutdown drops 4K to 720p")
        assertEquals(null, HeatStep.size(HeatStep.CRITICAL, 1280 to 720, sizes), "already 720p")
        assertEquals(null, HeatStep.size(HeatStep.CRITICAL, 640 to 480, sizes), "already below 720p")
        val without720 = listOf(1920 to 1080, 960 to 720)
        assertEquals(null, HeatStep.size(HeatStep.CRITICAL, 1920 to 1080, without720), "no matching aspect 720p")
        assertEquals(null, HeatStep.size(HeatStep.CRITICAL, 1920 to 1080, sizes) { w, _ -> w != 1280 }, "encoder refuses 1280")
        assertEquals(1280 to 720, HeatStep.effective(HeatStep.CRITICAL, 1920 to 1080, sizes), "effective drops when offered")
        assertEquals(1920 to 1080, HeatStep.effective(HeatStep.CRITICAL, 1920 to 1080, without720), "effective keeps when lens lacks 720p")
        assertEquals(1920 to 1080, HeatStep.effective(HeatStep.SEVERE, 1920 to 1080, sizes), "effective keeps at severe")
    }

    @Test
    fun `severe drops size only when no fps step remains and restores size as it cools`() {
        assertEquals(null, HeatStep.size(HeatStep.SEVERE, 1920 to 1080, sizes, fpsLeft = true), "severe with fpsLeft")
        assertEquals(1280 to 720, HeatStep.size(HeatStep.SEVERE, 1920 to 1080, sizes, fpsLeft = false), "severe without fpsLeft")
        assertEquals(null, HeatStep.size(2, 1920 to 1080, sizes, fpsLeft = false), "moderate without fpsLeft")
        assertEquals(1920 to 1080, HeatStep.effective(HeatStep.SEVERE, 1920 to 1080, sizes, fpsLeft = true))
        assertEquals(1280 to 720, HeatStep.effective(HeatStep.SEVERE, 1920 to 1080, sizes, fpsLeft = false))
        assertEquals(1280 to 720, HeatStep.effective(HeatStep.SEVERE, 1920 to 1080, sizes, fpsLeft = HeatStep.cap(HeatStep.SEVERE, 24) != null), "24 fps has no rate step")
        assertEquals(1920 to 1080, HeatStep.effective(2, 1920 to 1080, sizes, fpsLeft = HeatStep.cap(2, 24) != null), "restores at moderate")
    }

    @Test
    fun `pauses at critical and resumes capped at severe`() {
        assertEquals(false, HeatStep.paused(HeatStep.SEVERE, false), "not paused at severe")
        assertEquals(true, HeatStep.paused(HeatStep.CRITICAL, false), "pauses at critical")
        assertEquals(true, HeatStep.paused(6, false), "pauses at shutdown")
        assertEquals(true, HeatStep.paused(HeatStep.CRITICAL, true), "stays paused at critical")
        assertEquals(false, HeatStep.paused(HeatStep.SEVERE, true), "resumes at severe")
        assertEquals(false, HeatStep.paused(0, true), "resumes when cool")
        assertEquals(24, HeatStep.cap(HeatStep.SEVERE, 30), "resumed stream remains rate-capped at severe")
    }
}
