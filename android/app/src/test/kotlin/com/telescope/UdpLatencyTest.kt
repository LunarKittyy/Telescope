package com.telescope

import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertFalse
import org.junit.jupiter.api.Assertions.assertNull
import org.junit.jupiter.api.Assertions.assertSame
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test
import java.nio.ByteBuffer

// How old the video on the phone's UDP path can get: its queue, repairs and what Dynamic reads from it
class UdpLatencyTest {

    // ---- the queue's age

    private class Drained(val maxAgeMs: Long, val firstAfterStallIsKey: Boolean, val keyAsks: Int, val sent: Int)

    // A frame every periodMs with a keyframe every `keyEvery`, a sender that takes nothing for stallMs and then everything
    private fun drainAfterStall(maxAgeMs: Long, periodMs: Int, keyEvery: Int, stallMs: Long): Drained {
        var now = 0L
        var asks = 0
        val q = UdpSendQueue(clock = { now }, onNeedKey = { asks++ })
        q.maxAgeMs = maxAgeMs
        var wantKey = false
        var frame = 0
        var maxAge = 0L
        var sent = 0
        var first: Boolean? = null
        while (now < stallMs + 1_500) {
            if (now % periodMs == 0L) {
                val key = wantKey || frame % keyEvery == 0
                if (q.offer(ByteArray(10), key)) wantKey = true else if (key) wantKey = false
                frame++
            }
            if (now >= stallMs) {
                while (true) {
                    val job = q.poll(0) as? UdpJob.Live ?: break
                    if (first == null) first = job.key
                    maxAge = maxOf(maxAge, now - job.atMs)
                    sent++
                }
            }
            now++
        }
        return Drained(maxAge, first == true, asks, sent)
    }

    @Test
    fun `stale and full queues bound age, ask for keyframes immediately, and reuse young keyframes`() {
        // Immediate keyframe ask on stale poll
        var stallNow = 0L
        var stallAsks = 0
        val stallQ = UdpSendQueue(clock = { stallNow }, onNeedKey = { stallAsks++ })
        stallQ.maxAgeMs = 100
        stallQ.offer(ByteArray(10), true)
        stallNow = 1_000
        val started = System.nanoTime()
        assertNull(stallQ.poll(2_000), "stale frame dropped")
        val tookMs = (System.nanoTime() - started) / 1_000_000
        assertEquals(1, stallAsks, "asked for keyframe immediately")
        assertTrue(tookMs < 1_000) { "poll waited $tookMs ms before asking" }

        // Bounded age after 450 ms stall at 15 fps
        val old = drainAfterStall(Long.MAX_VALUE, 66, 15, 450)
        val fresh = drainAfterStall(UdpVideoClient.MAX_AGE_MS, 66, 15, 450)
        assertTrue(old.maxAgeMs >= 400, "unbounded ages past 400ms")
        assertTrue(fresh.maxAgeMs <= UdpVideoClient.MAX_AGE_MS, "oldest frame sent was ${fresh.maxAgeMs} ms old")
        assertTrue(fresh.firstAfterStallIsKey, "restarts on keyframe")
        assertTrue(fresh.keyAsks >= 1)

        // Young keyframe inside stale backlog continues without asking
        var youngNow = 0L
        var youngAsks = 0
        val youngQ = UdpSendQueue(clock = { youngNow }, onNeedKey = { youngAsks++ })
        youngQ.offer(byteArrayOf(1), key = true)
        youngNow = 100; youngQ.offer(byteArrayOf(2), key = false)
        youngNow = 200; youngQ.offer(byteArrayOf(3), key = false)
        youngNow = 250; youngQ.offer(byteArrayOf(4), key = true)
        youngNow = 300; youngQ.offer(byteArrayOf(5), key = false)
        youngNow = 420
        assertEquals(4, (youngQ.poll(0) as UdpJob.Live).frame[0].toInt(), "starts at young keyframe")
        assertEquals(5, (youngQ.poll(0) as UdpJob.Live).frame[0].toInt(), "keeps following frame")
        assertEquals(0, youngAsks, "no keyframe ask needed")

        // Full queue drops everything until next keyframe
        val fullQ = UdpSendQueue(capacity = 3, clock = { 0L })
        fullQ.offer(byteArrayOf(1), key = true)
        fullQ.offer(byteArrayOf(2), key = false)
        fullQ.offer(byteArrayOf(3), key = false)
        assertTrue(fullQ.offer(byteArrayOf(4), key = false), "full queue asks for keyframe")
        assertEquals(0, fullQ.size())
        assertFalse(fullQ.offer(byteArrayOf(5), key = false), "non-key ignored while waiting")
        assertFalse(fullQ.offer(byteArrayOf(6), key = true), "keyframe accepted")
        assertEquals(6, (fullQ.poll(0) as UdpJob.Live).frame[0].toInt())
    }

    // ---- repairs

    @Test
    fun `repair credit accounts for headers and tails, paces without blocking live frames, and allows re-requests`() {
        var now = 0L
        val creditQ = UdpSendQueue(clock = { now })
        creditQ.repairBps = 80_000  // 10 bytes/ms
        val frame = UdpFrame(5, ByteArray(30 * UdpWire.MAX_PAYLOAD + 1), key = false)
        repeat(29) { assertTrue(creditQ.offerRepair(frame, it)) }
        assertFalse(creditQ.offerRepair(frame, 0), "duplicate repair")
        assertFalse(creditQ.offerRepair(frame, -1), "negative index")
        assertFalse(creditQ.offerRepair(frame, frame.count), "out of bounds index")
        assertTrue(creditQ.offerRepair(frame, 30))
        assertTrue(creditQ.offerRepair(frame, 29))
        for (index in (0 until 29).toList() + listOf(30, 29)) {
            val repair = creditQ.poll(0) as UdpJob.Repair
            assertSame(frame, repair.frame)
            assertEquals(index, repair.index)
        }
        assertTrue(creditQ.offerRepair(frame, 0))
        now = 51
        assertNull(creditQ.poll(0), "not enough repair credit at 51 ms")
        now = 52
        assertTrue(creditQ.poll(0) is UdpJob.Repair, "repair credit available at 52 ms")

        var paceNow = 0L
        val paceQ = UdpSendQueue(clock = { paceNow })
        paceQ.repairBps = UdpVideoClient.repairBpsFor(8_000_000)
        paceQ.offer(ByteArray(10), key = true)
        paceQ.poll(0)
        val whole = UdpFrame(1, ByteArray(1000 * UdpWire.MAX_PAYLOAD), key = false)
        repeat(whole.count) { paceQ.offerRepair(whole, it) }
        assertFalse(paceQ.offerRepair(whole, 0), "duplicate datagram waits once")
        var repaired = 0
        var repairedBytes = 0
        var bytesAt100 = 0
        var liveWaited = -1L
        while (paceNow < 600) {
            if (paceNow == 40L) paceQ.offer(ByteArray(10), key = true)
            while (true) {
                when (val job = paceQ.poll(0)) {
                    is UdpJob.Repair -> { repaired++; repairedBytes += UdpWire.fragmentSize(job.frame, job.index) }
                    is UdpJob.Live -> liveWaited = paceNow - job.atMs
                    null -> break
                }
            }
            if (paceNow == 100L) bytesAt100 = repairedBytes
            paceNow++
        }
        assertTrue(bytesAt100 <= UdpVideoClient.REPAIR_BURST + 2_400_000 / 8 / 10 + UdpWire.HEADER + UdpWire.MAX_PAYLOAD, "$bytesAt100 bytes in 100 ms")
        assertTrue(repaired < 400, "$repaired datagrams in all")
        assertTrue(liveWaited in 0..1, "live frame waited $liveWaited ms")

        var reNow = 0L
        val reQ = UdpSendQueue(clock = { reNow })
        val small = UdpFrame(5, ByteArray(2201), key = false)
        assertTrue(reQ.offerRepair(small, 2))
        assertTrue(reQ.poll(0) is UdpJob.Repair)
        assertTrue(reQ.offerRepair(small, 2), "re-requested after sent")
        reNow = UdpVideoClient.REPAIR_TTL_MS + 1
        assertEquals(null, reQ.poll(0), "expired repair dropped")
        assertTrue(reQ.offerRepair(small, 2), "re-requested after expiry")
    }

    @Test
    fun `a keyframe's repairs are not held to the rate, so they all go out before they expire`() {
        fun sentIn(key: Boolean): Int {
            var now = 0L
            val q = UdpSendQueue(clock = { now })
            q.repairBps = UdpVideoClient.repairBpsFor(2_000_000)  // the slowest Dynamic paces at: 2 Mbps
            val frame = UdpFrame(1, ByteArray(140 * UdpWire.MAX_PAYLOAD), key)
            repeat(frame.count) { q.offerRepair(frame, it) }  // a 150 KB keyframe asked for in full
            var n = 0
            while (now < UdpVideoClient.REPAIR_TTL_MS) { while (q.poll(0) is UdpJob.Repair) n++; now++ }
            return n
        }
        val held = sentIn(false)
        val exempt = sentIn(true)
        println("150 KB keyframe asked for again on a thin link: %d of 140 datagrams out before they expire with the quota, %d without".format(held, exempt))
        assertTrue(held < 140)
        assertEquals(140, exempt)
    }

    // On the real client over loopback: a whole-frame request used to go out at once from the thread reading feedback
    @Test
    fun `a whole-frame resend request goes out at a measured pace`() {
        val lo = java.net.InetAddress.getLoopbackAddress()
        val desktop = java.net.DatagramSocket(0, lo).apply { receiveBufferSize = 8 shl 20; soTimeout = 50 }
        val server = java.net.ServerSocket(0, 1, lo)
        val session = java.net.Socket(lo, server.localPort)
        val client = UdpVideoClient(server.accept(), java.net.InetSocketAddress(lo, desktop.localPort), requestKeyFrame = {})
        val hello = client.hello()
        val key = java.util.Base64.getDecoder().decode(Regex("\"key\":\"([^\"]+)\"").find(hello)!!.groupValues[1])
        val phonePort = Regex("\"port\":(\\d+)").find(hello)!!.groupValues[1].toInt()
        val runner = Thread { client.run { null } }.apply { start() }
        val back = UdpSeal(key, UdpWire.TO_PHONE)
        fun tell(plain: ByteArray) {
            val sealed = back.seal(plain)
            desktop.send(java.net.DatagramPacket(sealed, sealed.size, lo, phonePort))
        }
        fun drain(ms: Long): Int {
            var n = 0
            val end = System.nanoTime() + ms * 1_000_000
            val buf = ByteArray(2048)
            while (System.nanoTime() < end) {
                try { desktop.receive(java.net.DatagramPacket(buf, buf.size)); n++ } catch (_: java.net.SocketTimeoutException) {}
            }
            return n
        }
        try {
            tell(byteArrayOf(UdpWire.HELLO))
            client.offer(ByteArray(10) + H264Stream.AUD, key = true)
            client.offer(ByteArray(600_000) { 7 } + H264Stream.AUD, key = false)  // a keyframe's repairs aren't paced, so a plain frame
            val parts = drain(700)
            assertTrue(parts >= 540, "the frame itself: $parts datagrams")
            tell(ByteBuffer.allocate(5).put(UdpWire.NACK).putInt(1).array())  // all of frame 1
            val early = drain(100)
            val total = early + drain(500)
            println("whole-frame NACK for %d datagrams: %d arrived in the first 100 ms, %d in all".format(parts, early, total))
            assertTrue(early < parts / 2, "$early of $parts datagrams within 100 ms")
            assertTrue(total < parts, "$total of $parts datagrams in all")
        } finally {
            client.close(); session.close(); desktop.close(); server.close()
            runner.join(2000)
        }
    }

    // ---- pacing isn't congestion

    private class Climb(val bitrate: Int, val ceiling: Int, val maxPressureMs: Long, val atCeilingMs: Long?, val lateMaxBitrate: Int, val path: List<Int> = emptyList())

    // The real queue, transmitter, pacer, link and Dynamic against a desktop that gets every datagram the moment it
    // goes out, in virtual time. Frames use the whole budget, and pacing is the 1.2 times the video that Dynamic
    // settles on once it has found where the link fills up. Nothing in the path is congested, so Dynamic must climb.
    // [blockedAtBps]: each send blocks as long as its bytes take at that rate; [still]: small frames, a keyframe of 0.25 s of video
    private fun zeroDelay(width: Int, height: Int, fps: Int, seconds: Int, blockedAtBps: Int = 0, still: Boolean = false, startBps: Int = 0, keySeconds: Double = 0.25): Climb {
        val ceiling = H264Stream.dynamicCeiling(width, height, fps)
        val dynamic = DynamicBitrate(if (startBps > 0) startBps else ceiling / 2, ceiling)
        var bitrate = dynamic.bitrate
        val link = UdpLink()
        var nowNs = 0L
        val nowMs = { nowNs / 1_000_000 }
        var wantKey = true
        lateinit var transmitter: UdpTransmitter
        val queue = UdpSendQueue(clock = nowMs, onNeedKey = { wantKey = true }, onStale = { link.stale(it) }, paced = { transmitter.pacedMs })
        var advance: (Long) -> Unit = {}

        // The desktop
        var counter = 0L
        var bytes = 0L
        var whole = -1
        var wholeAtMs = 0L
        val seen = HashMap<Int, Int>()
        val emit = { part: ByteArray, length: Int ->
            if (blockedAtBps > 0) advance(nowNs + length * 8_000_000_000L / blockedAtBps)
            val b = ByteBuffer.wrap(part, 0, length)
            val frame = b.int; b.short; val count = b.short.toInt()
            counter++
            bytes += length
            val n = (seen[frame] ?: 0) + 1
            seen[frame] = n
            if (n == count) { whole = frame; wholeAtMs = nowMs(); seen.remove(frame) }
        }

        var frameNo = 0
        var seq = 0
        var encodedBytes = 0L
        var rateBytes = 0L
        var encodedBps = 0.0
        var maxPressure = 0L
        var atCeiling: Long? = null
        var lateMax = 0
        val path = ArrayList<Int>()
        val periodNs = 1_000_000_000L / fps
        var nextFrame = 0L
        var nextReport = 100_000_000L
        var nextSample = 250_000_000L
        var lastSample = 0L

        fun advanceTo(target: Long) {
            while (true) {
                val next = minOf(nextFrame, nextReport, nextSample)
                if (next > target) break
                nowNs = next
                if (next == nextFrame) {
                    val key = wantKey || frameNo % fps == 0
                    val size = if (!still) bitrate / 8 / fps else if (key) (bitrate / 8 * keySeconds).toInt() else bitrate / 8 / fps / 5
                    if (queue.offer(ByteArray(size) + H264Stream.AUD, key)) wantKey = true else if (key) wantKey = false
                    frameNo++
                    encodedBytes += size
                    rateBytes += size
                    nextFrame += periodNs
                }
                if (next == nextReport) {
                    val r = UdpReport(counter, counter - 1, bytes, nowMs(), whole, (nowMs() - wholeAtMs).toInt(), 0)
                    link.report(r, nowMs())
                    nextReport += 100_000_000L
                }
                if (next == nextSample) {
                    val ms = nowMs()
                    encodedBps = rateBytes * 8_000.0 / (ms - lastSample).coerceAtLeast(1)
                    rateBytes = 0
                    lastSample = ms
                    transmitter.paceBps = (bitrate * UdpVideoClient.PACE_FLOOR).toInt()
                    link.take(ms, queue.oldestAgeMs())?.let { take ->
                        val sample = DynamicBitrate.Sample(ms, take.queueMs, take.sentBytes, encodedBytes, take.loss, take.routerMs, take.lossLately)
                        if (ms > 2_000) maxPressure = maxOf(maxPressure, DynamicBitrate.pressureMs(sample))
                        encodedBytes = 0
                        dynamic.update(sample)?.let { bitrate = it }
                        if (atCeiling == null && bitrate >= ceiling) atCeiling = ms
                        if (ms % 5_000L < 250) path.add(bitrate)
                        if (ms > seconds * 500L) lateMax = maxOf(lateMax, bitrate)
                    }
                    nextSample += 250_000_000L
                }
            }
            nowNs = maxOf(nowNs, target)
        }

        advance = ::advanceTo
        transmitter = UdpTransmitter(link, { nowNs }, { advanceTo(nowNs + it) }, emit)
        transmitter.paceBps = (bitrate * UdpVideoClient.PACE_FLOOR).toInt()
        while (nowNs < seconds * 1_000_000_000L) {
            val job = queue.poll(0)
            if (job is UdpJob.Live) {
                val frame = UdpFrame(seq++, job.frame, job.key)
                transmitter.frame(frame, job.atMs, job.pacedAtMs)
            } else {
                advanceTo(minOf(nextFrame, nextReport, nextSample))
            }
        }
        return Climb(bitrate, ceiling, maxPressure, atCeiling, lateMax, path)
    }

    @Test
    fun `blocking sockets make Dynamic cut while paced keyframes and pacing waits do not read as congestion`() {
        val blocked = zeroDelay(1920, 1080, 30, 60, blockedAtBps = 4_000_000, still = true, startBps = 5_000_000)
        assertTrue(blocked.lateMaxBitrate <= 4_000_000, "blocking socket kept up to ${blocked.lateMaxBitrate}")

        for (start in listOf(5_000_000, 10_000_000)) {
            val paced = zeroDelay(1920, 1080, 30, 60, still = true, startBps = start, keySeconds = 0.4)
            assertTrue(paced.bitrate >= start * 0.9, "paced keyframe at $start ended at ${paced.bitrate}")
            assertTrue(paced.maxPressureMs <= DynamicBitrate.CLEAR_MS, "paced keyframe at $start queue ${paced.maxPressureMs} ms")
        }

        var now = 0L
        var slept = 0L
        var asks = 0
        val stale = ArrayList<Long>()
        val q = UdpSendQueue(clock = { now }, onNeedKey = { asks++ }, onStale = { stale.add(it) }, paced = { slept })
        q.offer(byteArrayOf(1), key = true)
        q.poll(0)
        now = 33; q.offer(byteArrayOf(2), key = false)
        now = 66; q.offer(byteArrayOf(3), key = false)
        now = 450; slept = 400
        assertEquals(17, q.oldestAgeMs(), "pacing subtracted from age")
        assertEquals(2, (q.poll(0) as UdpJob.Live).frame[0].toInt())
        assertEquals(0, asks)
        assertTrue(stale.isEmpty())
        now = 900
        assertEquals(null, q.poll(0), "non-pacing wait is stale")
        assertEquals(1, asks)
        assertTrue(stale.single() >= UdpVideoClient.MAX_AGE_MS)
    }

    @Test
    fun `an unconstrained link at zero delay never reads as queued and Dynamic climbs to its ceiling`() {
        for ((w, h, fps) in listOf(Triple(1920, 1080, 30), Triple(3840, 2160, 30), Triple(3840, 2160, 15))) {
            val r = zeroDelay(w, h, fps, 40)
            println("zero delay %dx%d at %d fps: reported queue at most %d ms, bitrate %.1f of %.1f Mbps, ceiling reached at %s"
                .format(w, h, fps, r.maxPressureMs, r.bitrate / 1e6, r.ceiling / 1e6, r.atCeilingMs?.let { "$it ms" } ?: "never"))
            assertTrue(r.maxPressureMs <= DynamicBitrate.CLEAR_MS, "${w}x$h at $fps fps read a queue of ${r.maxPressureMs} ms")
            assertEquals(r.ceiling, r.bitrate, "${w}x$h at $fps fps stopped at ${r.bitrate}")
        }
    }
}
