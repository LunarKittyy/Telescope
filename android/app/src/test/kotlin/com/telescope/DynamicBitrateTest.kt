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
    fun `starts at Auto's bitrate, tops out at two and a half times it`() {
        assertEquals(auto, DynamicBitrate(auto, top).bitrate)
        assertEquals(20_200_000, top)
        assertEquals(80_800_000, H264Stream.dynamicCeiling(3840, 2160, 30))  // past Auto's 30 Mbps cap
        assertEquals(H264Stream.MAX_BPS, H264Stream.dynamicCeiling(3840, 2160, 60))
        assertEquals(50_000_000, H264Stream.dynamicCeiling(3840, 2160, 60, encoderMax = 50_000_000))
    }

    @Test
    fun `climbs while the link keeps up and the encoder uses its budget`() {
        val d = DynamicBitrate(auto, top)
        repeat(12) { d.feed(0, 7.5, 7.5) }
        assertTrue(d.bitrate > auto)
    }

    @Test
    fun `a single slow sample isn't a full link`() {
        val d = DynamicBitrate(auto, top)
        repeat(4) { d.feed(0, 7.5, 7.5) }
        val before = d.bitrate
        assertNull(d.feed(100, 5.0, 7.5))  // a keyframe, say
        assertEquals(before, d.bitrate)
    }

    @Test
    fun `a queue that stays cuts to under what got through`() {
        val d = DynamicBitrate(auto, top)
        repeat(4) { d.feed(0, 7.5, 7.5) }
        d.feed(100, 4.0, 7.5)
        val cut = d.feed(150, 4.0, 7.5)!!
        assertTrue(cut in 3_000_000..4_500_000, "$cut")
    }

    @Test
    fun `samples over a second apart on a full link are measured like any others`() {
        val d = DynamicBitrate(auto, top)
        repeat(4) { d.feed(0, 7.5, 7.5) }
        d.feed(150, 4.0, 7.5)
        now += 1_250  // reports that got lost
        d.feed(150, 4.0, 7.5)
        val cut = d.feed(150, 4.0, 7.5)!!
        assertTrue(cut < auto, "$cut")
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
    fun `a stall doesn't cut, and neither does the backlog draining after it`() {
        val d = DynamicBitrate(auto, top)
        repeat(4) { d.feed(0, 7.5, 7.5) }
        repeat(4) { assertNull(d.feed(300, 0.0, 7.5)) }  // a second with nothing going out
        assertNull(d.feed(400, 20.0, 7.5))               // back: the backlog goes out fast
        assertNull(d.feed(100, 15.0, 7.5))
        assertEquals(auto, d.bitrate)
    }

    @Test
    fun `a long stall counts as the worst link`() {
        val d = DynamicBitrate(auto, top)
        repeat(4) { d.feed(0, 7.5, 7.5) }
        repeat(8) { d.feed(500, 0.0, 7.5) }  // two seconds
        assertEquals(H264Stream.MIN_BPS, d.bitrate)
    }

    @Test
    fun `once the link is clear again after a long stall the bitrate goes straight back`() {
        val d = DynamicBitrate(auto, top)
        repeat(4) { d.feed(0, 7.5, 7.5) }
        repeat(8) { d.feed(500, 0.0, 7.5) }
        repeat(3) { d.feed(0, 1.0, 1.0) }  // three quarters of a second
        assertTrue(d.bitrate >= auto * 0.98) { "${d.bitrate}" }
    }

    @Test
    fun `loss that sending less doesn't cure costs the bitrate for a moment only`() {
        val d = DynamicBitrate(auto, top)
        repeat(4) { d.feed(0, 7.5, 7.5) }
        val rates = List(60) { val m = d.bitrate / 1e6; d.feed(0, m * 0.6, m, loss = 0.4); d.bitrate }  // a microwave oven for 15 s
        assertTrue(rates.min() < auto)
        val most = DynamicBitrate.LOSS_TRIAL_AFTER_MS + DynamicBitrate.CUT_GAP_MS + DynamicBitrate.LOSS_TRIAL_MS
        assertTrue(rates.count { it < auto * 0.98 } <= most / 250 + 1) { "$rates" }
        repeat(3) { d.feed(DynamicBitrate.SEVERE_MS, 2.0, 8.0, loss = 0.4) }  // and then the link fills up for real
        assertTrue(d.bitrate < auto / 2) { "${d.bitrate}" }
    }

    @Test
    fun `losing most of it is a full link, whatever sending less does`() {
        val d = DynamicBitrate(auto, top)
        repeat(4) { d.feed(0, 7.5, 7.5) }
        repeat(60) { val m = d.bitrate / 1e6; d.feed(0, m * 0.3, m, loss = 0.7) }
        assertTrue(d.bitrate < auto / 4) { "${d.bitrate}" }
    }

    @Test
    fun `loss that goes away with the cut was the link being full`() {
        val d = DynamicBitrate(auto, top)
        repeat(4) { d.feed(0, 7.5, 7.5) }
        // Room for 4 Mbps in front of a router that queues nothing
        repeat(24) { val m = d.bitrate / 1e6; d.feed(0, minOf(m, 4.0), m, loss = maxOf(0.0, 1 - 4.0 / m)) }
        assertTrue(d.bitrate <= 4_500_000) { "${d.bitrate}" }
    }

    @Test
    fun `a viewer coming back after a while isn't a stall`() {
        val d = DynamicBitrate(auto, top)
        repeat(4) { d.feed(0, 7.5, 7.5) }
        now += 5_000  // the computer reconnected: the first sample covers the time nobody watched
        assertNull(d.feed(100, 0.2, 7.5))
        assertNull(d.feed(0, 7.5, 7.5))
        assertEquals(auto, d.bitrate)
    }

    @Test
    fun `a step up that makes the wait grow goes straight back and isn't tried again soon`() {
        val d = DynamicBitrate(auto, top)
        repeat(12) { d.feed(0, 7.5, 7.5) }
        val good = auto
        val up = d.bitrate
        assertTrue(up > good, "$up")
        assertNull(d.feed(30, 7.5, 7.5))       // a little wait: could be noise
        val back = d.feed(40, 7.5, 7.5)!!         // growing: back at once, before it reaches a full link's 60 ms
        assertTrue(back in good * 95 / 100..good, "$back")
        repeat(30) { d.feed(0, 7.5, 7.5) }      // seven seconds that keep up
        assertTrue(d.bitrate < up, "the rate that failed stays out of reach: ${d.bitrate}")
    }

    @Test
    fun `a still scene doesn't climb`() {
        val d = DynamicBitrate(auto, top)
        repeat(40) { d.feed(0, 1.5, 1.5) }
        assertEquals(auto, d.bitrate)
    }

    @Test
    fun `a smaller size keeps the bitrate under its own ceiling`() {
        val d = DynamicBitrate(auto, top)
        repeat(120) { d.feed(0, d.bitrate / 1e6 * 0.9, d.bitrate / 1e6 * 0.9) }
        assertEquals(top, d.bitrate)
        val small = H264Stream.dynamicCeiling(1280, 720, 30)
        d.rebound(small)
        assertEquals(small, d.bitrate)
    }

    @Test
    fun `a bigger size starts like a new stream when only the small one held the bitrate down`() {
        val d = DynamicBitrate(1_000_000, 1_000_000)
        repeat(20) { d.feed(0, 1.0, 1.0) }
        d.rebound(auto, auto)
        assertTrue(d.bitrate >= auto * 98 / 100, "${d.bitrate}")
    }

    @Test
    fun `a bigger size keeps the bitrate a full link was cut to`() {
        val d = DynamicBitrate(auto, auto)
        repeat(4) { d.feed(0, 7.5, 7.5) }
        d.feed(100, 2.0, 7.5)
        d.feed(150, 2.0, 7.5)
        val cut = d.bitrate
        assertTrue(cut < 3_000_000, "$cut")
        d.rebound(20_000_000, 20_000_000)
        assertEquals(cut, d.bitrate)
    }
}
