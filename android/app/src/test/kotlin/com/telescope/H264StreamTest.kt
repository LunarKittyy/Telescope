package com.telescope

import org.junit.jupiter.api.Assertions.assertArrayEquals
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertFalse
import org.junit.jupiter.api.Assertions.assertNull
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test
import java.nio.ByteBuffer

class H264StreamTest {

    private fun p(n: Int) = byteArrayOf(n.toByte())

    @Test
    fun `default and requested bitrates clamp cleanly and packets end with an AUD delimiter`() {
        assertEquals(8_087_040, H264Stream.defaultBitrate(1920, 1080, 30), "1080p30 default")
        assertEquals(1_000_000, H264Stream.defaultBitrate(320, 240, 5), "floor")
        assertEquals(30_000_000, H264Stream.defaultBitrate(3840, 2160, 60), "Auto cap 30 Mbps")

        assertEquals(5_000_000, H264Stream.bitrateFor(5_000_000, 1920, 1080, 30), "requested")
        assertEquals(1_000_000, H264Stream.bitrateFor(10, 1920, 1080, 30), "requested floor")
        assertEquals(80_000_000, H264Stream.bitrateFor(80_000_000, 3840, 2160, 30), "requested 80 Mbps")
        assertEquals(100_000_000, H264Stream.bitrateFor(500_000_000, 3840, 2160, 30), "requested cap")
        assertEquals(H264Stream.defaultBitrate(1280, 720, 30), H264Stream.bitrateFor(0, 1280, 720, 30), "0 uses default")

        assertArrayEquals(byteArrayOf(7, 0, 0, 0, 1, 0x09, 0xF0.toByte()), H264Stream.packet(ByteBuffer.wrap(p(7)), null, 0), "AUD delimiter")
    }

    @Test
    fun `new viewers and config updates start cleanly at a keyframe with config in front`() {
        val q = H264ClientQueue()
        q.offerConfig(p(9))
        assertFalse(q.offer(p(1), key = false), "non-key ignored before first keyframe")
        assertEquals(0, q.size())
        q.offer(p(2), key = true)
        q.offer(p(3), key = false)
        assertArrayEquals(p(9), q.poll(0), "initial config first")
        assertArrayEquals(p(2), q.poll(0), "initial keyframe")
        assertArrayEquals(p(3), q.poll(0), "following frame")
        assertNull(q.poll(0))

        q.offer(p(1), key = true)
        q.offerConfig(p(8))
        assertEquals(0, q.size(), "new config clears backlog")
        q.offer(p(2), key = false)
        q.offer(p(3), key = true)
        assertArrayEquals(p(8), q.poll(0), "new config first")
        assertArrayEquals(p(3), q.poll(0), "next keyframe after config")
    }

    @Test
    fun `overflowing backlog drops and asks for a keyframe, while overflowing keyframe stays with config`() {
        val q = H264ClientQueue(capacity = 3)
        q.offer(p(1), key = true)
        q.offer(p(2), key = false)
        q.offer(p(3), key = false)
        assertTrue(q.offer(p(4), key = false), "overflowing non-key asks for keyframe")
        assertEquals(0, q.size())
        assertFalse(q.offer(p(5), key = false), "drops non-key while waiting")
        q.offer(p(6), key = true)
        assertArrayEquals(p(6), q.poll(0), "resumes on keyframe")

        val qKey = H264ClientQueue(capacity = 3)
        qKey.offerConfig(p(9))
        qKey.offer(p(1), key = true)
        qKey.offer(p(2), key = false)
        qKey.offer(p(3), key = false)
        assertFalse(qKey.offer(p(4), key = true), "overflowing keyframe needs no keyframe ask")
        assertArrayEquals(p(9), qKey.poll(0), "config prepended")
        assertArrayEquals(p(4), qKey.poll(0), "overflowing keyframe kept")
        assertNull(qKey.poll(0))
    }

    @Test
    fun `queue wait metrics track shortest cleared wait and stuck writes`() {
        var now = 0L
        val q = H264ClientQueue(clock = { now })
        q.offer(p(1), key = true)
        q.offer(p(2), key = false)
        now = 100
        q.poll(0); q.written(1, done = true)
        q.offer(p(3), key = false)
        now = 105
        q.poll(0); q.written(1, done = true)
        q.poll(0); q.written(1, done = true)
        assertEquals(5, q.takeQueueMs(), "shortest cleared wait")
        assertEquals(3, q.takeSentBytes(), "sent bytes drained")
        assertEquals(0, q.takeSentBytes(), "sent bytes reset")

        var t = 0L
        val stuck = H264ClientQueue(clock = { t })
        assertEquals(0, stuck.takeQueueMs(), "idle")
        stuck.offer(p(1), key = true)
        stuck.poll(0)
        stuck.written(1, done = false)
        stuck.offer(p(2), key = false)
        t = 50
        stuck.takeQueueMs()
        t = 300
        assertEquals(300, stuck.takeQueueMs(), "stuck write age")
        stuck.written(0, done = true)
        stuck.poll(0); stuck.written(1, done = true)
        t = 400
        assertEquals(300, stuck.takeQueueMs(), "queued packet wait")
    }

    @Test
    fun `backlog age limit drops stale frames while ignoring in-flight keyframe send time`() {
        var now = 0L
        val q = H264ClientQueue(clock = { now })
        q.offer(p(1), key = true)
        now = 1_500
        q.maxWaitMs = Long.MAX_VALUE
        assertFalse(q.offer(p(2), key = false), "no limit keeps old backlog")
        q.maxWaitMs = 1_000
        assertTrue(q.offer(p(3), key = false), "age limit drops and asks for keyframe")
        assertEquals(0, q.size())

        var t = 0L
        val inFlight = H264ClientQueue(clock = { t })
        inFlight.maxWaitMs = 1_000
        inFlight.offer(p(1), key = true)
        inFlight.poll(0)
        inFlight.offer(p(2), key = false)
        t = 1_500
        assertFalse(inFlight.offer(p(3), key = false), "still sending keyframe: kept")
        inFlight.written(1, done = true)
        t = 2_400
        assertFalse(inFlight.offer(p(4), key = false), "900 ms since keyframe sent: kept")
        t = 2_600
        assertTrue(inFlight.offer(p(5), key = false), "remaining backlog now past limit")
    }

    private class Catchup(val maxAgeMs: Long, val firstIsKey: Boolean, val keyAsks: Int, val delivered: Int)

    // 30 fps with a keyframe a second, a viewer that reads nothing for stallMs and then everything at once
    private fun catchUp(maxWaitMs: Long?, stallMs: Long): Catchup {
        var now = 0L
        val q = H264ClientQueue(clock = { now })
        if (maxWaitMs != null) q.maxWaitMs = maxWaitMs
        val offeredAt = HashMap<Int, Long>()
        val keys = HashSet<Int>()
        var wantKey = false
        var asks = 0
        var maxAge = 0L
        var first: Boolean? = null
        var delivered = 0
        var frame = 0
        while (now < stallMs + 2_000) {
            if (now % 33 == 0L) {
                val key = wantKey || frame % 30 == 0
                wantKey = false
                offeredAt[frame] = now
                if (key) keys.add(frame)
                if (q.offer(byteArrayOf((frame shr 8).toByte(), frame.toByte()), key)) { asks++; wantKey = true }
                frame++
            }
            if (now >= stallMs) {
                while (true) {
                    val packet = q.poll(0) ?: break
                    val n = ((packet[0].toInt() and 0xFF) shl 8) or (packet[1].toInt() and 0xFF)
                    if (first == null) first = n in keys
                    maxAge = maxOf(maxAge, now - offeredAt.getValue(n))
                    delivered++
                    q.written(packet.size, done = true)
                }
            }
            now++
        }
        return Catchup(maxAge, first == true, asks, delivered)
    }

    @Test
    fun `a viewer that stalls and catches up sees at most the latency budget of old video in every mode`() {
        val old = catchUp(Long.MAX_VALUE, 2_500)  // what Auto and a fixed bitrate did: no age limit, only 90 packets
        val now = catchUp(null, 2_500)
        println("catch-up after a 2.5 s stall: oldest frame shown %d ms before, %d ms now; keyframe asks %d -> %d; delivered %d -> %d"
            .format(old.maxAgeMs, now.maxAgeMs, old.keyAsks, now.keyAsks, old.delivered, now.delivered))
        assertTrue(old.maxAgeMs >= 2_400)
        assertTrue(now.maxAgeMs <= H264Stream.LATENCY_BUDGET_MS + 33, "oldest frame shown was ${now.maxAgeMs} ms old")
        assertTrue(now.firstIsKey, "recovery starts at a keyframe")
        assertTrue(now.keyAsks >= 1)
        assertTrue(now.delivered > 0)
    }

    private fun hex(vararg v: Int) = ByteArray(v.size) { v[it].toByte() }
    private val seiHead = hex(0, 0, 0, 1, 0x06, 0x05, 25, 0x54, 0x45, 0x4C, 0x45, 0x53, 0x43, 0x4F, 0x50, 0x45, 0x2D, 0x54, 0x49, 0x4D, 0x45, 0x31, 0x31)

    @Test
    fun `capture time SEI wire format encodes plain values, escapes zero runs, and appends crop`() {
        val plain = H264Stream.captureTimeSei(false, 0x0102030405060708L)
        assertArrayEquals(seiHead + hex(1, 1, 2, 3, 4, 5, 6, 7, 8, 0x80), plain, "plain capture time SEI")

        val escaped = H264Stream.captureTimeSei(true, 0x0000000300000000L)
        assertArrayEquals(seiHead + hex(0, 0, 3, 0, 0, 3, 3, 0, 0, 3, 0, 0, 0x80), escaped, "escaped zero-run SEI")
        val body = escaped.copyOfRange(seiHead.size, escaped.size - 1)
        val raw = ArrayList<Byte>()
        var zeros = 0
        for (b in body) {
            if (zeros >= 2 && b.toInt() == 3) { zeros = 0; continue }
            raw.add(b)
            zeros = if (b.toInt() == 0) zeros + 1 else 0
        }
        assertArrayEquals(hex(0, 0, 0, 0, 3, 0, 0, 0, 0), raw.toByteArray(), "unescaped payload round-trip")
        for (i in 0 until body.size - 2) {
            assertFalse(body[i].toInt() == 0 && body[i + 1].toInt() == 0 && body[i + 2].toInt() in 0..2, "no start-code lookalike at $i")
        }

        val withCrop = H264Stream.captureTimeSei(false, 0x0102030405060708L, floatArrayOf(1f, 2f, 0.5f, 0f))
        val crop = hex(0x05, 32) + "TELESCOPE-CROP11".toByteArray(Charsets.US_ASCII) +
            hex(0x3F, 0x80, 0, 0, 0x40, 0, 0, 3, 0, 0x3F, 0, 0, 3, 0, 0, 3, 0, 0, 3, 0, 0x80)
        assertArrayEquals(seiHead + hex(1, 1, 2, 3, 4, 5, 6, 7, 8) + crop, withCrop, "time + escaped crop SEI")
        assertEquals(0, H264Stream.captureTimeSei(null, 1, floatArrayOf(1f, 1f, 0.5f, 0.5f)).size, "crop omitted without time")
        assertArrayEquals(H264Stream.captureTimeSei(true, 5), H264Stream.captureTimeSei(true, 5, null), "null crop matches plain")
    }

    @Test
    fun `building a packet matches the old capture time then delimiter layout`() {
        val codec = hex(0, 0, 0, 1, 0x65, 0x88, 0x84, 0, 0, 1, 9)
        for (realtime in listOf(true, false, null)) {
            for (timeNs in listOf(0L, 5_000L, 0x0102030405060708L)) {
                val old = if (realtime == null) codec else H264Stream.captureTimeSei(realtime, timeNs) + codec
                val expected = old + H264Stream.AUD
                val array = ByteBuffer.wrap(codec)
                assertArrayEquals(expected, H264Stream.packet(array, realtime, timeNs))
                assertEquals(array.limit(), array.position())
                val direct = ByteBuffer.allocateDirect(codec.size + 8)
                direct.position(3)
                direct.put(codec)
                direct.limit(3 + codec.size)
                direct.position(3)
                assertArrayEquals(expected, H264Stream.packet(direct, realtime, timeNs))
                assertEquals(direct.limit(), direct.position())
            }
        }
        assertEquals(0, H264Stream.captureTimeSei(null, 1).size)
    }

    @Test
    fun `the lens goes after the crop in the same SEI, and only with a time`() {
        val share = floatArrayOf(1f, 2f, 0.5f, 0f)
        val plain = H264Stream.captureTimeSei(false, 0x0102030405060708L, share)
        // The id, a NUL and the switch number, 0x01020304
        val lens = hex(0x05, 22) + "TELESCOPE-LENS11".toByteArray(Charsets.US_ASCII) + "2".toByteArray() + hex(0, 1, 2, 3, 4)
        assertArrayEquals(plain.copyOfRange(0, plain.size - 1) + lens + hex(0x80), H264Stream.captureTimeSei(false, 0x0102030405060708L, share, "2", 0x01020304L))
        assertEquals(0, H264Stream.captureTimeSei(null, 1, share, "2").size)
        assertArrayEquals(H264Stream.captureTimeSei(true, 5), H264Stream.captureTimeSei(true, 5, null, "x".repeat(65)))
    }

    @Test
    fun `a capture request keeps the switch number it was built with`() {
        val stamp = SwitchStamp().apply { number = 1 }
        val onItsWay = stamp.tag(5)
        stamp.number = 2
        assertEquals(RequestTag(1, 5), onItsWay)
        assertEquals(RequestTag(2, null), stamp.tag(null))
    }

    @Test
    fun `the crop log keeps each frame's lens with its crop`() {
        val log = CropLog()
        log.put(10_000, crop(1f), "0", 7)
        log.put(43_333, crop(2f), "2")
        val first = log.takeTag(10_000, 0)
        assertEquals("0" to 7L, first?.lens to first?.switch)
        assertEquals("2", log.takeTag(43_333, 0)?.lens)
    }

    private fun crop(c: Float) = floatArrayOf(1f, c, 0.5f, 0.5f)

    @Test
    fun `the crop log hands each frame only the crop logged at its own time`() {
        val log = CropLog(capacity = 3)
        log.put(10_000, crop(1f))
        log.put(43_333, crop(2f))
        // A time cut to microseconds or an offset sampled a little off still finds its frame
        assertArrayEquals(crop(2f), log.take(43_330, 0))
        assertArrayEquals(crop(2f), log.take(43_340, 0), "taking leaves it for a later look")
        assertArrayEquals(crop(1f), log.take(10_000, 0))
        assertNull(log.take(12_000, 0), "a frame between two results gets neither")
        assertNull(log.take(80_000, 0), "a frame whose result hasn't come gets none")
        assertArrayEquals(crop(2f), log.forPreview(80_000), "Preview can use the latest result without waiting")
        assertNull(log.forPreview(1_000_000), "a stale crop must not carry over to another session")
        for (t in 1..3) log.put(43_333L + t * 33_333, crop(3f))
        assertNull(log.take(10_000, 0), "the oldest go once it's full")
    }

    @Test
    fun `crop log waits for late results across frame-rate jumps without stalling on wrong clocks`() {
        val speedUp = CropLog()
        for (k in 0..3) speedUp.put(k * 33_333L, crop(2f))
        val firstFast = 3 * 33_333L + 16_666
        Thread { Thread.sleep(5); speedUp.put(firstFast, crop(3f)) }.start()
        assertArrayEquals(crop(3f), speedUp.take(firstFast, 2_000), "30 -> 60 fps jump waits for new crop")

        val slowDown = CropLog()
        for (k in 0..3) slowDown.put(k * 16_667L, crop(1f))
        val nextSlow = 3 * 16_667L + 66_667
        Thread { Thread.sleep(5); slowDown.put(nextSlow, crop(2f)) }.start()
        assertArrayEquals(crop(2f), slowDown.take(nextSlow, 2_000), "60 -> 15 fps drop waits for late result")

        val log = CropLog()
        log.put(0, crop(1f))
        log.put(33_333, crop(1f))
        for (wrong in longArrayOf(5_000_000_000L, -500_000_000L, 20_000L)) {
            val start = System.nanoTime()
            assertNull(log.take(wrong, 2_000), "wrong clock $wrong")
            assertTrue(System.nanoTime() - start < 500_000_000L, "no wait for $wrong")
        }
        Thread { Thread.sleep(5); log.put(66_666, crop(2f)) }.start()
        assertArrayEquals(crop(2f), log.take(66_670, 2_000), "next frame still found after misses")
    }

    @Test
    fun `crop log picks and waits on the likeliest clock without confusing older frames`() {
        val asleep = 500_000L
        val log = CropLog()
        log.begin(CropLog.offsetsUs(realtime = true, sensorBase = true, asleepUs = asleep))
        log.put(1_000_000, crop(1f))
        Thread { Thread.sleep(5); log.put(1_033_333, crop(2f)) }.start()
        assertArrayEquals(crop(2f), log.take(1_033_333, 2_000), "Android 13 realtime clock waited for")
        assertEquals(asleep, CropLog.offsetsUs(realtime = true, sensorBase = false, asleepUs = asleep)[0], "older clock offset")
        assertArrayEquals(longArrayOf(0L), CropLog.offsetsUs(realtime = false, sensorBase = true, asleepUs = asleep), "monotonic offset")

        val tenFramesAsleep = 333_330L
        val otherClock = CropLog()
        otherClock.begin(longArrayOf(tenFramesAsleep, 0L))
        for (k in 0..9) otherClock.put(1_000_000 + k * 33_333L, crop(1f))
        Thread { Thread.sleep(5); otherClock.put(1_000_000 + tenFramesAsleep, crop(2f)) }.start()
        assertArrayEquals(crop(2f), otherClock.take(1_000_000, 2_000), "older frame on other clock not mistaken for late frame")
    }

    @Test
    fun `crop log promotes a matching alternate clock and resets cleanly on begin`() {
        val asleep = 500_000L
        val log = CropLog()
        log.begin(longArrayOf(0L, asleep))
        for (k in 0..3) log.put(asleep + k * 33_333L, crop(1f))
        for (k in 0..3) assertArrayEquals(crop(1f), log.take(k * 33_333L, 0), "found on alternate clock")
        val next = 4 * 33_333L
        Thread { Thread.sleep(5); log.put(asleep + next, crop(2f)) }.start()
        assertArrayEquals(crop(2f), log.take(next, 2_000), "promoted clock waited for")

        log.begin(longArrayOf(0L))
        assertNull(log.take(0, 0), "begin clears prior entries")
        log.put(0, crop(3f))
        assertArrayEquals(crop(3f), log.take(0, 0), "fresh encoder uses new clock order")
    }
}
