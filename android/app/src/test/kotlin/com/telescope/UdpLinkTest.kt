package com.telescope

import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertNull
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test

class UdpLinkTest {
    private fun hex(s: String) = s.chunked(2).map { it.toInt(16).toByte() }.toByteArray()

    private fun report(received: Long, highest: Long, bytes: Long = 0, clockMs: Long = 0, frame: Int = -1,
                       sinceMs: Int = 0, gaveUp: Int = 0) = UdpReport(received, highest, bytes, clockMs, frame, sinceMs, gaveUp)

    @Test
    fun `reads the report exactly as the desktop packs it`() {
        // The same values are in the desktop's test_udp_reader.py
        assertEquals(report(5, 6, 40, 2250, 0, 250, 0), UdpReport.parse(hex("04000000050000000600000028000008ca0000000000fa0000")))
        val wrapped = UdpReport.parse(hex("04ffffffff" + "ffffffff" + "00000001" + "00000002" + "ffffffff" + "ffff" + "ffff"))!!
        assertEquals(0xFFFFFFFFL, wrapped.received)
        assertEquals(-1, wrapped.frame)
        assertEquals(65535, wrapped.gaveUp)
        assertTrue(UdpReport.parse(hex("04000000050000000600000028000008ca0000000000fa0000" + "abcd")) != null)  // added fields
        assertNull(UdpReport.parse(hex("04000000050000000600000028000008ca0000000000fa00")))  // short
        assertNull(UdpReport.parse(hex("03000000050000000600000028000008ca0000000000fa0000")))  // another kind
    }

    @Test
    fun `reports initialize counting, scale bytes by desktop clock, and surface report gaps as stalls`() {
        val init = UdpLink()
        assertNull(init.take(0, 0), "nothing before first report")
        init.report(report(0, 0), 10)
        assertTrue(init.reporting)
        assertNull(init.take(250, 0), "first report only starts counting")
        assertNull(init.take(500, 0), "no report since")

        val rate = UdpLink()
        rate.report(report(0, 0, bytes = 0, clockMs = 5_000), 0)
        rate.take(0, 0)
        rate.report(report(100, 100, bytes = 100_000, clockMs = 5_200), 200)
        assertEquals(125_000L, rate.take(250, 0)!!.sentBytes, "bytes scaled to sample window")

        val gapLink = UdpLink()
        gapLink.report(report(0, 0), 0)
        gapLink.take(0, 0)
        gapLink.report(report(100, 100), 100)
        gapLink.take(250, 0)
        assertNull(gapLink.take(500, 0), "one late report waited for")
        val gap = gapLink.take(750, 0)!!
        assertEquals(650L, gap.queueMs, "gap queueMs")
        assertEquals(0L, gap.sentBytes, "gap sentBytes")
        assertTrue(DynamicBitrate.pressureMs(DynamicBitrate.Sample(750, gap.queueMs, 0, 0)) > DynamicBitrate.CLEAR_MS)
    }

    @Test
    fun `loss wraps at 32 bits, counts give-ups, accumulates shares, and carries between samples`() {
        val wrap = UdpLink()
        wrap.report(report(0xFFFFFF00L, 0xFFFFFF00L), 0)
        wrap.take(0, 0)
        wrap.report(report(0xFFFFFF00L + 270 - 0x100000000L, 0xFFFFFF00L + 300 - 0x100000000L), 100)
        assertEquals(0.1, wrap.take(250, 0)!!.loss, 1e-9, "32-bit wrap loss")
        wrap.report(report(0xFFFFFF00L + 10, 0xFFFFFF00L + 20), 300)  // late older report ignored
        wrap.report(report(0xFFFFFF00L + 570 - 0x100000000L, 0xFFFFFF00L + 600 - 0x100000000L), 400)
        assertEquals(0.0, wrap.take(500, 0)!!.loss, 1e-9, "clean after wrap")

        val giveUp = UdpLink()
        giveUp.report(report(0, 0), 0)
        giveUp.take(0, 0)
        giveUp.report(report(100, 100, gaveUp = 1), 100)
        assertEquals(UdpLink.GAVE_UP_LOSS, giveUp.take(250, 0)!!.loss, 1e-9, "give-up counts as loss")

        val share = UdpLink()
        share.report(report(0, 0), 0)
        share.take(0, 0)
        share.report(report(7, 8), 100)
        assertEquals(0.0, share.take(250, 0)!!.loss, 1e-9, "too few datagrams for share")
        share.report(report(7 + 47, 8 + 48), 300)
        val take = share.take(500, 0)!!
        assertEquals(2.0 / 56, take.loss, 1e-9, "share loss")
        assertEquals(2.0 / 56, take.lossLately, 1e-9, "share lossLately")
        share.report(report(54 + 100, 56 + 100), 600)
        val clean = share.take(750, 0)!!
        assertEquals(0.0, clean.loss, 1e-9, "clean sample")
        assertEquals(2.0 / 156, clean.lossLately, 1e-9, "lately remembers recent loss")
        share.report(report(154 + 100, 156 + 100), 3_000)
        assertEquals(0.0, share.take(3_000, 0)!!.lossLately, 1e-9, "lately expires")

        val carry = UdpLink()
        carry.report(report(0, 0), 0)
        carry.take(0, 0)
        carry.report(report(51, 60), 100)
        assertEquals(9.0 / 60, carry.take(250, 0)!!.loss, 1e-9)
        carry.report(report(51 + 17, 60 + 20), 400)
        assertEquals(9.0 / 60, carry.take(500, 0)!!.loss, 1e-9, "carries last share")
        carry.report(report(68 + 5, 80 + 5), 3_000)
        assertEquals(0.0, carry.take(3_000, 0)!!.loss, 1e-9, "expired carry")
        carry.report(report(73 + 5, 85 + 5, gaveUp = 1), 3_100)
        assertEquals(UdpLink.GAVE_UP_LOSS, carry.take(3_250, 0)!!.lossLately, 1e-9, "give-up floors lately")
    }

    @Test
    fun `queue delay tracks trip times and frames waiting on the phone`() {
        val trip = UdpLink()
        trip.sent(1, 0, 0)
        trip.report(report(10, 10, frame = 1, sinceMs = 5), 25)
        trip.take(25, 0)
        trip.sent(2, 30, 33)
        trip.report(report(20, 20, frame = 2, sinceMs = 10), 133)
        assertEquals(70L, trip.take(250, 0)!!.queueMs, "trip queue above baseline")
        trip.sent(3, 300, 300)
        trip.report(report(30, 30, frame = 3), 400)
        trip.sent(4, 400, 400)
        trip.report(report(40, 40, frame = 4), 425)
        assertEquals(5L, trip.take(500, 0)!!.queueMs, "shortest trip in sample wins")
        trip.sent(5, 20_000, 20_000)
        trip.report(report(50, 50, frame = 5), 20_050)
        assertEquals(0L, trip.take(20_100, 0)!!.queueMs, "old baseline expires")

        val local = UdpLink()
        local.report(report(0, 0), 0)
        local.take(0, 0)
        local.sent(1, 100, 180)
        local.report(report(10, 10), 200)
        assertEquals(80L, local.take(250, 0)!!.queueMs, "phone send wait")
        local.report(report(20, 20), 300)
        assertEquals(400L, local.take(500, waitingMs = 400)!!.queueMs, "unsent waiting frame")
    }

    @Test
    fun `the link's speed is what came in while every frame queued on the way`() {
        val link = UdpLink()
        var bytes = 0L
        fun frame(n: Int, tripMs: Long, kb: Int = 50) {  // a report every 100 ms of the desktop's clock, on frame n
            bytes += kb * 1000L
            val now = 1_000L + 100 * n
            link.sent(n, now - tripMs, now - tripMs)
            link.report(report(10L * n, 10L * n, bytes, 100L * n, n), now)
        }
        frame(0, 20, kb = 0)  // the quickest trip
        for (n in 1..3) frame(n, 20)
        assertEquals(0.0, link.peakBps(1_300))  // no queue: the link may well go faster
        for (n in 4..6) frame(n, 80)
        assertEquals(4_000_000.0, link.peakBps(1_600), 1.0)  // 150 KB in 300 ms while queued
        for (n in 7..9) frame(n, if (n == 8) 80 else 20, kb = 100)  // one frame late (waiting on a resend, say)
        assertEquals(4_000_000.0, link.peakBps(1_900), 1.0)
        assertEquals(0.0, link.peakBps(1_600 + UdpLink.PEAK_MS + 1))
    }
}
