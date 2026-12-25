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
    fun `default bitrate is about 8 Mbps at 1080p30 and clamped`() {
        assertEquals(8_087_040, H264Stream.defaultBitrate(1920, 1080, 30))
        assertEquals(1_000_000, H264Stream.defaultBitrate(320, 240, 5))
        assertEquals(30_000_000, H264Stream.defaultBitrate(3840, 2160, 60))  // Auto stays at most 30
    }

    @Test
    fun `a requested bitrate wins over the default and is clamped`() {
        assertEquals(5_000_000, H264Stream.bitrateFor(5_000_000, 1920, 1080, 30))
        assertEquals(1_000_000, H264Stream.bitrateFor(10, 1920, 1080, 30))
        assertEquals(80_000_000, H264Stream.bitrateFor(80_000_000, 3840, 2160, 30))
        assertEquals(100_000_000, H264Stream.bitrateFor(500_000_000, 3840, 2160, 30))
        assertEquals(H264Stream.defaultBitrate(1280, 720, 30), H264Stream.bitrateFor(0, 1280, 720, 30))
    }

    @Test
    fun `each frame is followed by a delimiter`() {
        assertArrayEquals(byteArrayOf(7, 0, 0, 0, 1, 0x09, 0xF0.toByte()), H264Stream.packet(ByteBuffer.wrap(p(7)), null, 0))
    }

    @Test
    fun `a new viewer starts at a keyframe with the config in front`() {
        val q = H264ClientQueue()
        q.offerConfig(p(9))
        assertFalse(q.offer(p(1), key = false))
        assertEquals(0, q.size())
        q.offer(p(2), key = true)
        q.offer(p(3), key = false)
        assertArrayEquals(p(9), q.poll(0))
        assertArrayEquals(p(2), q.poll(0))
        assertArrayEquals(p(3), q.poll(0))
        assertNull(q.poll(0))
    }

    @Test
    fun `an overflowing backlog is dropped and asks for a keyframe`() {
        val q = H264ClientQueue(capacity = 3)
        q.offer(p(1), key = true)
        q.offer(p(2), key = false)
        q.offer(p(3), key = false)
        assertTrue(q.offer(p(4), key = false))
        assertEquals(0, q.size())
        assertFalse(q.offer(p(5), key = false))
        q.offer(p(6), key = true)
        assertArrayEquals(p(6), q.poll(0))
    }

    @Test
    fun `an overflowing keyframe is kept, with the config in front`() {
        val q = H264ClientQueue(capacity = 3)
        q.offerConfig(p(9))
        q.offer(p(1), key = true)
        q.offer(p(2), key = false)
        q.offer(p(3), key = false)
        assertFalse(q.offer(p(4), key = true))
        assertArrayEquals(p(9), q.poll(0))
        assertArrayEquals(p(4), q.poll(0))
        assertNull(q.poll(0))
    }

    @Test
    fun `a new config replaces the backlog and waits for the next keyframe`() {
        val q = H264ClientQueue()
        q.offer(p(1), key = true)
        q.offerConfig(p(8))
        assertEquals(0, q.size())
        q.offer(p(2), key = false)
        q.offer(p(3), key = true)
        assertArrayEquals(p(8), q.poll(0))
        assertArrayEquals(p(3), q.poll(0))
    }

    @Test
    fun `the queue measures the shortest wait, not a burst that clears`() {
        var now = 0L
        val q = H264ClientQueue(clock = { now })
        q.offer(p(1), key = true)
        q.offer(p(2), key = false)
        now = 100
        q.poll(0); q.written(1, done = true)  // waited 100 ms: a keyframe's burst
        q.offer(p(3), key = false)
        now = 105
        q.poll(0); q.written(1, done = true)  // waited 105
        q.poll(0); q.written(1, done = true)  // waited 5: the queue emptied
        assertEquals(5, q.takeQueueMs())
        assertEquals(3, q.takeSentBytes())
        assertEquals(0, q.takeSentBytes())
    }

    @Test
    fun `with nothing going out the wait is the oldest packet's or the stuck write's`() {
        var now = 0L
        val q = H264ClientQueue(clock = { now })
        assertEquals(0, q.takeQueueMs())  // idle
        q.offer(p(1), key = true)
        q.poll(0)
        q.written(1, done = false)  // part of it went out, then the write got stuck
        q.offer(p(2), key = false)
        now = 50
        q.takeQueueMs()             // the poll above counts once
        now = 300
        assertEquals(300, q.takeQueueMs())
        q.written(0, done = true)
        q.poll(0); q.written(1, done = true)
        now = 400
        assertEquals(300, q.takeQueueMs())  // p(2) waited 300 before going out
    }

    @Test
    fun `a backlog older than its limit overflows like a full one`() {
        var now = 0L
        val q = H264ClientQueue(clock = { now })
        q.offer(p(1), key = true)
        now = 1_500
        q.maxWaitMs = Long.MAX_VALUE
        assertFalse(q.offer(p(2), key = false))  // no limit: kept
        q.maxWaitMs = 1_000
        assertTrue(q.offer(p(3), key = false))   // over it: dropped, and a keyframe asked for
        assertEquals(0, q.size())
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

    @Test
    fun `a keyframe that takes a while to go out doesn't count as lag`() {
        var now = 0L
        val q = H264ClientQueue(clock = { now })
        q.maxWaitMs = 1_000
        q.offer(p(1), key = true)
        q.poll(0)                                // the keyframe starts going out
        q.offer(p(2), key = false)
        now = 1_500
        assertFalse(q.offer(p(3), key = false))  // still sending it: kept
        q.written(1, done = true)
        now = 2_400
        assertFalse(q.offer(p(4), key = false))  // 900 ms since it went: kept
        now = 2_600
        assertTrue(q.offer(p(5), key = false))   // the rest still waiting after that: real lag
    }

    private fun hex(vararg v: Int) = ByteArray(v.size) { v[it].toByte() }
    private val seiHead = hex(0, 0, 0, 1, 0x06, 0x05, 25, 0x54, 0x45, 0x4C, 0x45, 0x53, 0x43, 0x4F, 0x50, 0x45, 0x2D, 0x54, 0x49, 0x4D, 0x45, 0x31, 0x31)

    @Test
    fun `capture time SEI has the exact bytes for a plain value`() {
        val sei = H264Stream.captureTimeSei(false, 0x0102030405060708L)
        assertArrayEquals(seiHead + hex(1, 1, 2, 3, 4, 5, 6, 7, 8, 0x80), sei)
    }

    @Test
    fun `capture time SEI escapes zero runs in the payload`() {
        val sei = H264Stream.captureTimeSei(true, 0x0000000300000000L)
        assertArrayEquals(seiHead + hex(0, 0, 3, 0, 0, 3, 3, 0, 0, 3, 0, 0, 0x80), sei)
        // Removing emulation prevention gives the clock byte and time back
        val body = sei.copyOfRange(seiHead.size, sei.size - 1)
        val raw = ArrayList<Byte>()
        var zeros = 0
        for (b in body) {
            if (zeros >= 2 && b.toInt() == 3) { zeros = 0; continue }
            raw.add(b)
            zeros = if (b.toInt() == 0) zeros + 1 else 0
        }
        assertArrayEquals(hex(0, 0, 0, 0, 3, 0, 0, 0, 0), raw.toByteArray())
        // No start-code lookalike inside the escaped payload
        for (i in 0 until body.size - 2) assertFalse(body[i].toInt() == 0 && body[i + 1].toInt() == 0 && body[i + 2].toInt() in 0..2)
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

    @Test fun an_h265_packet_has_the_same_stamp_in_its_own_units() {
        val old = H264Stream.packet(ByteBuffer.wrap(p(7)), true, 5)
        val new = H264Stream.packet(ByteBuffer.wrap(p(7)), true, 5, format = LightFormat.H265)
        // SEI prefix (type 39) in place of 6, and H.265's access unit delimiter
        assertArrayEquals(byteArrayOf(0, 0, 0, 1, 0x4E, 1), new.copyOf(6))
        assertArrayEquals(byteArrayOf(0, 0, 0, 1, 0x46, 1, 0x50), new.copyOfRange(new.size - 7, new.size))
        assertArrayEquals(old.copyOfRange(5, old.size - H264Stream.AUD.size), new.copyOfRange(6, new.size - 7))
    }

    @Test
    fun `a crop goes after the time in the same SEI, escaped, and only with a time`() {
        val sei = H264Stream.captureTimeSei(false, 0x0102030405060708L, floatArrayOf(1f, 2f, 0.5f, 0f))
        val crop = hex(0x05, 32) + "TELESCOPE-CROP11".toByteArray(Charsets.US_ASCII) +
            // 1.0, 2.0, 0.5 and 0.0 as floats, with an 03 after each 00 00 that a 00 follows
            hex(0x3F, 0x80, 0, 0, 0x40, 0, 0, 3, 0, 0x3F, 0, 0, 3, 0, 0, 3, 0, 0, 3, 0, 0x80)
        assertArrayEquals(seiHead + hex(1, 1, 2, 3, 4, 5, 6, 7, 8) + crop, sei)
        assertEquals(0, H264Stream.captureTimeSei(null, 1, floatArrayOf(1f, 1f, 0.5f, 0.5f)).size)
        assertArrayEquals(H264Stream.captureTimeSei(true, 5), H264Stream.captureTimeSei(true, 5, null))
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
    fun `the first frame at a new rate never gets the crop of the frame before`() {
        // 30 fps at 2x, then 60 fps at 3x: the first 60 fps frame is 16.7 ms after the last 2x one, and its result is late
        val log = CropLog()
        for (k in 0..3) log.put(k * 33_333L, crop(2f))
        val first = 3 * 33_333L + 16_666
        Thread { Thread.sleep(5); log.put(first, crop(3f)) }.start()
        assertArrayEquals(crop(3f), log.take(first, 2_000))
    }

    @Test
    fun `a late result after a drop to a slow rate is still waited for`() {
        // 60 fps, then 15: the next frame comes 66.7 ms after the last result, more than twice the 60 fps interval
        val log = CropLog()
        for (k in 0..3) log.put(k * 16_667L, crop(1f))
        val next = 3 * 16_667L + 66_667
        Thread { Thread.sleep(5); log.put(next, crop(2f)) }.start()
        assertArrayEquals(crop(2f), log.take(next, 2_000))
    }

    @Test
    fun `the crop log waits only for the result that is next due`() {
        val log = CropLog()
        log.put(0, crop(1f))
        log.put(33_333, crop(1f))
        // A time on the wrong clock (far from every result) or one whose result has been passed never holds the caller
        for (wrong in longArrayOf(5_000_000_000L, -500_000_000L, 20_000L)) {
            val start = System.nanoTime()
            assertNull(log.take(wrong, 2_000))
            assertTrue(System.nanoTime() - start < 500_000_000L, "no wait for $wrong")
        }
        // Misses in a row change nothing: the next frame is still found
        Thread { Thread.sleep(5); log.put(66_666, crop(2f)) }.start()
        assertArrayEquals(crop(2f), log.take(66_670, 2_000))
    }

    @Test
    fun `an Android 13 camera on the realtime clock is matched however briefly the phone slept`() {
        // The encoder keeps the sensor's clock, so its times are the results' own even with only 500 ms asleep
        val asleep = 500_000L
        val log = CropLog()
        log.begin(CropLog.offsetsUs(realtime = true, sensorBase = true, asleepUs = asleep))
        log.put(1_000_000, crop(1f))
        Thread { Thread.sleep(5); log.put(1_033_333, crop(2f)) }.start()
        assertArrayEquals(crop(2f), log.take(1_033_333, 2_000), "the likeliest clock gets the wait")
        // An older one moves them to the monotonic clock
        assertEquals(asleep, CropLog.offsetsUs(realtime = true, sensorBase = false, asleepUs = asleep)[0])
        assertArrayEquals(longArrayOf(0L), CropLog.offsetsUs(realtime = false, sensorBase = true, asleepUs = asleep))
    }

    @Test
    fun `an older frame on the other clock is never taken for a late frame`() {
        // Asleep for exactly ten frames: on the other clock this frame's time is the first frame's, long logged
        val asleep = 333_330L
        val log = CropLog()
        log.begin(longArrayOf(asleep, 0L))
        for (k in 0..9) log.put(1_000_000 + k * 33_333L, crop(1f))
        Thread { Thread.sleep(5); log.put(1_000_000 + asleep, crop(2f)) }.start()
        assertArrayEquals(crop(2f), log.take(1_000_000, 2_000), "the likeliest clock's result is waited for first")
    }

    @Test
    fun `a new encoder starts over with its own clock`() {
        val asleep = 500_000L
        val log = CropLog()
        log.begin(longArrayOf(0L, asleep))
        for (k in 0..3) log.put(asleep + k * 33_333L, crop(1f))
        for (k in 0..3) log.take(k * 33_333L, 0)
        // Promoted to the other clock; a lens switch begins again, and the log is empty with the new order
        log.begin(longArrayOf(0L))
        assertNull(log.take(0, 0))
        log.put(0, crop(3f))
        assertArrayEquals(crop(3f), log.take(0, 0))
    }

    @Test
    fun `a clock that keeps matching when the likeliest doesn't becomes the likeliest`() {
        val asleep = 500_000L
        val log = CropLog()
        // Taken to keep the sensor's clock, but this camera moved its frames to the monotonic one
        log.begin(longArrayOf(0L, asleep))
        for (k in 0..3) log.put(asleep + k * 33_333L, crop(1f))
        for (k in 0..3) assertArrayEquals(crop(1f), log.take(k * 33_333L, 0), "found on the other clock")
        // Now promoted, a late result on it is waited for
        val next = 4 * 33_333L
        Thread { Thread.sleep(5); log.put(asleep + next, crop(2f)) }.start()
        assertArrayEquals(crop(2f), log.take(next, 2_000))
    }
}
