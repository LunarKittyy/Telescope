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
    fun `nothing until a desktop reports, and the first report only starts the count`() {
        val link = UdpLink()
        assertNull(link.take(0, 0))
        link.report(report(0, 0), 10)
        assertTrue(link.reporting)
        assertNull(link.take(250, 0))
        assertNull(link.take(500, 0))  // no report since
    }

    @Test
    fun `loss is what the counters skipped, wrapping at 32 bits`() {
        val link = UdpLink()
        link.report(report(0xFFFFFF00L, 0xFFFFFF00L), 0)
        link.take(0, 0)
        link.report(report(0xFFFFFF00L + 270 - 0x100000000L, 0xFFFFFF00L + 300 - 0x100000000L), 100)
        assertEquals(0.1, link.take(250, 0)!!.loss, 1e-9)
        link.report(report(0xFFFFFF00L + 10, 0xFFFFFF00L + 20), 300)  // an older one, arriving late
        link.report(report(0xFFFFFF00L + 570 - 0x100000000L, 0xFFFFFF00L + 600 - 0x100000000L), 400)
        assertEquals(0.0, link.take(500, 0)!!.loss, 1e-9)
    }

    @Test
    fun `what went missing in an outage isn't loss on the link that's back`() {
        val link = UdpLink()
        link.report(report(0, 0), 0)
        link.take(0, 0)
        link.report(report(10, 500, gaveUp = 3), UdpLink.GAP_MS)
        assertEquals(0.0, link.take(600, 0)!!.loss, 1e-9)
    }

    @Test
    fun `a frame that was sent again in part only looks like a queue on the way when the loss can't explain it`() {
        fun queue(tripMs: Long, holes: List<Int>): Long {
            val link = UdpLink()
            link.report(report(0, 0), 0)
            link.take(0, 0)
            for ((frame, trip) in listOf(1 to 5L, 2 to tripMs)) {
                link.sent(frame, frame * 1000L, frame * 1000L)
                if (frame == 2) link.repaired(2, holes, 10, 2_010)
                link.report(report(10L * frame, 10L * frame, clockMs = frame * 1000L + trip, frame = frame), frame * 1000L + trip)
                if (frame == 1) link.take(1_250, 0)
            }
            return link.take(2_400, 0)!!.queueMs
        }
        assertEquals(0L, queue(100, listOf(3)))
        assertEquals(200L, queue(205, listOf(3)))
        assertEquals(0L, queue(205, listOf(1, 2, 3, 4)))  // that many holes start the spare data: the link is a lossy one
    }

    @Test
    fun `a link that just filled up gets no spare data for a while, since that would fill it again`() {
        val link = UdpLink()
        link.report(report(0, 0), 0)
        link.take(0, 0)
        fun lossAt(ms: Long, waitingMs: Long): Double {
            val n = (ms / 100).toInt()
            link.sent(n, ms - 10, ms - 10)
            link.report(report(80L * n, 100L * n, frame = n), ms)
            link.take(ms, waitingMs)
            return link.spareShare(ms)
        }
        assertEquals(0.0, lossAt(100, waitingMs = DynamicBitrate.CONGESTED_MS))
        for (ms in 200L..5_000L step 100) assertEquals(0.0, lossAt(ms, waitingMs = 0))
        assertTrue(lossAt(5_200, waitingMs = 0) > 0)
    }

    @Test
    fun `a link that loses most of it is full and gets no spare data either`() {
        fun share(lost: Double): Double {
            val link = UdpLink()
            link.report(report(0, 0), 0)
            link.take(0, 0)
            for (n in 1..20) {
                link.sent(n, n * 100L - 10, n * 100L - 10)
                link.report(report((100 * n * (1 - lost)).toLong(), 100L * n, frame = n), n * 100L)
                link.take(n * 100L, 0)
            }
            return link.spareShare(2_000)
        }
        assertEquals(1.0, share(0.5))
        assertEquals(0.0, share(0.7))
    }

    @Test
    fun `spare data goes along while datagrams get lost on a link with room, and not on a full or a good one`() {
        fun share(lost: Long, waitingMs: Long): Double {
            val link = UdpLink()
            link.report(report(0, 0), 0)
            link.take(0, 0)
            link.sent(1, 90, 90)
            link.report(report(1000 - lost, 1000, frame = 1), 100)
            link.take(250, waitingMs)
            return link.spareShare(300)
        }
        assertEquals(0.0, share(lost = 1, waitingMs = 0))
        assertEquals(UdpLink.SPARE_LEAST, share(lost = 20, waitingMs = 0))
        assertEquals(1.0, share(lost = 400, waitingMs = 0))
        assertEquals(0.0, share(lost = 400, waitingMs = UdpLink.SPARE_QUEUE_MS))
    }

    @Test
    fun `with no frame whole on its own spare data starts too, unless there was a queue on the way before`() {
        fun share(tripMs: Long): Double {
            val link = UdpLink()
            link.report(report(0, 0), 0)
            link.take(0, 0)
            for ((n, trip) in listOf(1 to 10L, 2 to tripMs)) {
                link.sent(n, n * 100L, n * 100L)
                link.report(report(100L * n, 100L * n, clockMs = n * 100L + trip, frame = n), n * 100L + trip)
            }
            link.take(250, 0)
            link.report(report(260, 300, clockMs = 350, frame = 3), 350)  // sent again in part
            link.take(500, 0)
            return link.spareShare(500)
        }
        assertTrue(share(tripMs = 12) > 0)
        assertEquals(0.0, share(tripMs = 10 + UdpLink.SPARE_QUEUE_MS))
    }

    @Test
    fun `a frame with many holes starts the spare data at once`() {
        fun share(missing: List<Int>, tripMs: Long = 10, laterMs: Long = 0): Double {
            val link = UdpLink()
            link.report(report(0, 0), 0)
            for ((n, trip) in listOf(1 to 10L, 2 to tripMs)) {
                link.sent(n, n * 100L, n * 100L)
                link.report(report(10L * n, 10L * n, clockMs = n * 100L + trip, frame = n), n * 100L + trip)
            }
            link.repaired(3, missing, 10, 300)
            return link.spareShare(300 + laterMs)
        }
        assertEquals(1.0, share(listOf(2, 3, 4, 8, 9)))
        assertEquals(0.0, share(listOf(2, 3)))
        assertEquals(0.0, share(listOf(5, 6, 7, 8, 9)))  // those may be on their way
        assertEquals(0.0, share(emptyList()))
        assertEquals(0.0, share(listOf(2, 3, 4), tripMs = 10 + UdpLink.SPARE_QUEUE_MS))
        assertEquals(0.0, share(listOf(2, 3, 4), laterMs = UdpLink.SPARE_START_MS))  // no report says that anything got lost
    }

    @Test
    fun `an older report with nothing new in it doesn't turn the clock back`() {
        val link = UdpLink()
        link.report(report(0, 0, clockMs = 1_000), 0)
        link.take(0, 0)
        link.report(report(100, 100, bytes = 100_000, clockMs = 1_250), 250)
        link.report(report(100, 100, bytes = 100_000, clockMs = 1_150), 251)  // overtaken on the way
        assertEquals(100_000, link.take(250, 0)!!.sentBytes)
    }

    @Test
    fun `a long queue on the way that loses a lot means starting over, and not again right away`() {
        fun overruns(tripMs: Long, lost: Double): List<Long> {
            val link = UdpLink()
            link.report(report(0, 0), 0)
            link.take(0, 0)
            val at = ArrayList<Long>()
            for (n in 1..16) {
                val trip = if (n <= 4) 5L else tripMs
                val got = (1..n).sumOf { if (it <= 4) 100.0 else 100 * (1 - lost) }.toLong()
                link.sent(n, n * 250L - trip, n * 250L - trip)
                link.report(report(got, 100L * n, clockMs = n * 250L, frame = n), n * 250L)
                if (link.take(n * 250L, 0)!!.overrun) at.add(n * 250L)
            }
            return at
        }
        assertEquals(listOf(1_250L, 2_250L, 3_250L), overruns(tripMs = 200, lost = 0.5))
        assertEquals(emptyList<Long>(), overruns(tripMs = 5, lost = 0.5))    // a microwave oven
        assertEquals(emptyList<Long>(), overruns(tripMs = 200, lost = 0.05)) // it still gets through, only late
    }

    @Test
    fun `a frame given up on counts as loss even when the counters say little`() {
        val link = UdpLink()
        link.report(report(0, 0), 0)
        link.take(0, 0)
        link.report(report(100, 100, gaveUp = 1), 100)
        assertEquals(UdpLink.GAVE_UP_LOSS, link.take(250, 0)!!.loss, 1e-9)
    }

    @Test
    fun `bytes that got through follow the desktop's clock`() {
        val link = UdpLink()
        link.report(report(0, 0, bytes = 0, clockMs = 5_000), 0)
        link.take(0, 0)
        // 100 KB over 200 ms of the desktop's time, taken 250 ms apart on the phone's: 125 KB went through
        link.report(report(100, 100, bytes = 100_000, clockMs = 5_200), 200)
        assertEquals(125_000L, link.take(250, 0)!!.sentBytes)
    }

    @Test
    fun `a trip longer than the quickest lately is a queue on the way`() {
        val link = UdpLink()
        link.sent(1, 0, 0)
        link.report(report(10, 10, clockMs = 9_025, frame = 1, sinceMs = 5), 25)  // 20 ms: the quickest so far
        link.take(25, 0)
        link.sent(2, 30, 33)
        link.report(report(20, 20, clockMs = 9_133, frame = 2, sinceMs = 10), 133)  // 90 ms
        assertEquals(70L, link.take(250, 0)!!.queueMs)
        link.sent(3, 300, 300)
        link.report(report(30, 30, clockMs = 9_400, frame = 3), 400)
        link.sent(4, 400, 400)
        link.report(report(40, 40, clockMs = 9_425, frame = 4), 425)  // the shortest in a sample counts, like H264ClientQueue's
        assertEquals(5L, link.take(500, 0)!!.queueMs)
        link.sent(5, 20_000, 20_000)
        link.report(report(50, 50, clockMs = 29_050, frame = 5), 20_050)  // the quick trips were too long ago: this is the usual now
        assertEquals(0L, link.take(20_100, 0)!!.queueMs)
    }

    @Test
    fun `a report that took long to get here isn't a queue of video`() {
        val link = UdpLink()
        link.sent(1, 0, 0)
        link.report(report(10, 10, clockMs = 0xFFFFFFFFL, frame = 1), 20)
        link.take(25, 0)
        link.sent(2, 100, 100)
        link.report(report(20, 20, clockMs = 99, frame = 2), 600)  // made 100 ms after the other (the clock wrapped), here 480 ms late
        assertEquals(0L, link.take(600, 0)!!.queueMs)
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

    @Test
    fun `frames waiting on the phone are a queue too`() {
        val link = UdpLink()
        link.report(report(0, 0), 0)
        link.take(0, 0)
        link.sent(1, 100, 180)
        link.report(report(10, 10), 200)
        assertEquals(80L, link.take(250, 0)!!.queueMs)
        link.report(report(20, 20), 300)
        assertEquals(400L, link.take(500, waitingMs = 400)!!.queueMs)  // stuck: nothing went out at all
    }

    @Test
    fun `reports that stop for a while are a sample with nothing through`() {
        val link = UdpLink()
        link.report(report(0, 0), 0)
        link.take(0, 0)
        link.report(report(100, 100), 100)
        link.take(250, 0)
        assertNull(link.take(500, 0))  // one late report: wait for it
        val gap = link.take(750, 0)!!  // 650 ms without one
        assertEquals(650L, gap.queueMs)
        assertEquals(0L, gap.sentBytes)
        assertTrue(DynamicBitrate.pressureMs(DynamicBitrate.Sample(750, gap.queueMs, 0, 0)) > DynamicBitrate.CLEAR_MS)
    }

    @Test
    fun `loss counts once enough datagrams went out, and lately over a couple of seconds`() {
        val link = UdpLink()
        link.report(report(0, 0), 0)
        link.take(0, 0)
        link.report(report(7, 8), 100)  // one of 8 at the floor isn't 12% yet
        assertEquals(0.0, link.take(250, 0)!!.loss, 1e-9)
        link.report(report(7 + 47, 8 + 48), 300)  // 56 now: 2 lost
        val take = link.take(500, 0)!!
        assertEquals(2.0 / 56, take.loss, 1e-9)
        assertEquals(2.0 / 56, take.lossLately, 1e-9)
        link.report(report(54 + 100, 56 + 100), 600)
        val clean = link.take(750, 0)!!
        assertEquals(0.0, clean.loss, 1e-9)
        assertEquals(2.0 / 156, clean.lossLately, 1e-9)
        link.report(report(154 + 100, 156 + 100), 3_000)
        assertEquals(0.0, link.take(3_000, 0)!!.lossLately, 1e-9)  // the old ones are too long ago
    }

    @Test
    fun `samples between loss shares carry the last one, and a give-up floors lately too`() {
        val link = UdpLink()
        link.report(report(0, 0), 0)
        link.take(0, 0)
        link.report(report(51, 60), 100)  // 9 of 60 lost
        assertEquals(9.0 / 60, link.take(250, 0)!!.loss, 1e-9)
        link.report(report(51 + 17, 60 + 20), 400)  // 20 more: not a share yet
        assertEquals(9.0 / 60, link.take(500, 0)!!.loss, 1e-9)
        link.report(report(68 + 5, 80 + 5), 3_000)
        assertEquals(0.0, link.take(3_000, 0)!!.loss, 1e-9)  // too long ago to carry
        link.report(report(73 + 5, 85 + 5, gaveUp = 1), 3_100)
        assertEquals(UdpLink.GAVE_UP_LOSS, link.take(3_250, 0)!!.lossLately, 1e-9)
    }
}
