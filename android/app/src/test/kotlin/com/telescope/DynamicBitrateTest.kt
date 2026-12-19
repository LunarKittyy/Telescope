package com.telescope

import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertNull
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test

class DynamicBitrateTest {

    private val auto = H264Stream.defaultBitrate(1920, 1080, 30)  // about 8 Mbps
    private val top = H264Stream.dynamicCeiling(1920, 1080, 30)

    // A sample 250 ms after the last: the queue, and Mbps that went out and that the encoder made.
    private var now = 0L
    private fun DynamicBitrate.feed(queueMs: Long, sentMbps: Double, encodedMbps: Double, loss: Double = 0.0): Int? {
        now += 250
        return update(DynamicBitrate.Sample(now, queueMs, (sentMbps * 1_000_000 / 8 / 4).toLong(),
            (encodedMbps * 1_000_000 / 8 / 4).toLong(), loss))
    }

    @Test
    fun `starts at Auto, computes per-size ceilings, and rebounds to smaller sizes`() {
        assertEquals(auto, DynamicBitrate(auto, top).bitrate, "starts at Auto")
        assertEquals(20_200_000, top, "1080p30 ceiling")
        assertEquals(80_800_000, H264Stream.dynamicCeiling(3840, 2160, 30), "4K30 ceiling past Auto cap")
        assertEquals(H264Stream.MAX_BPS, H264Stream.dynamicCeiling(3840, 2160, 60), "4K60 capped at MAX_BPS")
        assertEquals(50_000_000, H264Stream.dynamicCeiling(3840, 2160, 60, encoderMax = 50_000_000), "encoderMax cap")

        val d = DynamicBitrate(auto, top)
        repeat(80) { d.feed(0, d.bitrate / 1e6 * 0.9, d.bitrate / 1e6 * 0.9) }
        assertEquals(top, d.bitrate, "reaches ceiling")
        val small = H264Stream.dynamicCeiling(1280, 720, 30)
        d.rebound(small)
        assertEquals(small, d.bitrate, "rebound clamps to smaller size ceiling")
    }

    @Test
    fun `climbs on active clear links, holds on still scenes, and cuts only on sustained queue`() {
        now = 0L
        val climbing = DynamicBitrate(auto, top)
        repeat(8) { climbing.feed(0, 7.5, 7.5) }
        assertTrue(climbing.bitrate > auto, "climbs when clear and using budget")

        now = 0L
        val still = DynamicBitrate(auto, top)
        repeat(40) { still.feed(0, 1.5, 1.5) }
        assertEquals(auto, still.bitrate, "still scene does not climb")

        now = 0L
        val singleSlow = DynamicBitrate(auto, top)
        repeat(4) { singleSlow.feed(0, 7.5, 7.5) }
        val before = singleSlow.bitrate
        assertNull(singleSlow.feed(100, 5.0, 7.5), "single slow sample does not cut")
        assertEquals(before, singleSlow.bitrate, "unchanged after single slow sample")

        now = 0L
        val queued = DynamicBitrate(auto, top)
        repeat(4) { queued.feed(0, 7.5, 7.5) }
        queued.feed(100, 4.0, 7.5)
        val cut = queued.feed(150, 4.0, 7.5)!!
        assertTrue(cut in 3_000_000..4_500_000, "sustained queue cuts under throughput: $cut")
    }

    @Test
    fun `over udp loss counts like a queue of its own`() {
        fun pressure(loss: Double, queueMs: Long = 0) = DynamicBitrate.pressureMs(DynamicBitrate.Sample(0, queueMs, 0, 0, loss))
        assertEquals(0L, pressure(0.01))  // resends cover it
        assertTrue(pressure(0.05) in DynamicBitrate.CLEAR_MS + 1 until DynamicBitrate.CONGESTED_MS, "${pressure(0.05)}")
        assertEquals(DynamicBitrate.CONGESTED_MS, pressure(DynamicBitrate.LOSS_CONGESTED))
        assertEquals(DynamicBitrate.SEVERE_MS, pressure(DynamicBitrate.LOSS_SEVERE))
        assertEquals(DynamicBitrate.SEVERE_MS, pressure(0.9))
        assertEquals(300L, pressure(0.01, queueMs = 300))  // the longer of the two
        val noisy = DynamicBitrate.pressureMs(DynamicBitrate.Sample(0, 0, 0, 0, loss = 0.05, lossLately = 0.01))
        assertEquals(0L, noisy)  // one noisy sample under the burst level doesn't hold it back
        val burst = DynamicBitrate.pressureMs(DynamicBitrate.Sample(0, 0, 0, 0, loss = 0.3, lossLately = 0.01))
        assertEquals(DynamicBitrate.SEVERE_MS, burst)  // a burst counts at once
    }

    @Test
    fun `over udp lasting loss cuts to under what got through, a little doesn't, and some holds it`() {
        val d = DynamicBitrate(auto, top)
        repeat(4) { d.feed(0, 7.5, 7.5) }
        d.feed(0, 5.0, 7.5, loss = 0.15)
        val cut = d.feed(0, 5.0, 7.5, loss = 0.15)!!
        assertTrue(cut in 4_000_000..6_000_000, "$cut")  // at most 30% at a time, as for a queue

        val calm = DynamicBitrate(auto, top)
        repeat(20) { calm.feed(0, 7.5, 7.5, loss = 0.02) }
        assertTrue(calm.bitrate > auto, "climbs through loss the resends cover")
        val held = DynamicBitrate(auto, top)
        repeat(20) { held.feed(0, 7.5, 7.5, loss = 0.05) }
        assertEquals(auto, held.bitrate, "neither climbs nor cuts in between")
    }

    @Test
    fun `short stalls and reconnecting viewers do not cut, while long stalls drop to floor`() {
        val brief = DynamicBitrate(auto, top)
        repeat(4) { brief.feed(0, 7.5, 7.5) }
        repeat(4) { assertNull(brief.feed(300, 0.0, 7.5), "brief stall sample") }
        assertNull(brief.feed(400, 20.0, 7.5), "backlog draining fast")
        assertNull(brief.feed(100, 15.0, 7.5), "backlog finishing")
        assertEquals(auto, brief.bitrate, "brief stall preserves bitrate")

        val long = DynamicBitrate(auto, top)
        repeat(4) { long.feed(0, 7.5, 7.5) }
        repeat(8) { long.feed(500, 0.0, 7.5) }  // two seconds
        assertEquals(H264Stream.MIN_BPS, long.bitrate, "long stall drops to MIN_BPS")

        val reconnect = DynamicBitrate(auto, top)
        repeat(4) { reconnect.feed(0, 7.5, 7.5) }
        now += 5_000
        assertNull(reconnect.feed(100, 0.2, 7.5), "first sample after gap ignored")
        assertNull(reconnect.feed(0, 7.5, 7.5), "next sample normal")
        assertEquals(auto, reconnect.bitrate, "reconnect gap preserves bitrate")
    }
}
