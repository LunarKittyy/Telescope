package com.telescope

import org.junit.jupiter.api.Assertions.assertArrayEquals
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertNull
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Assertions.assertFalse
import org.junit.jupiter.api.Assertions.assertSame
import org.junit.jupiter.api.Test
import java.nio.ByteBuffer

class UdpVideoTest {
    private val key = ByteArray(32) { it.toByte() }
    private fun hex(s: String) = s.chunked(2).map { it.toInt(16).toByte() }.toByteArray()

    private fun oldFragment(seq: Int, data: ByteArray, key: Boolean, index: Int): ByteArray {
        val count = maxOf(1, (data.size + UdpWire.MAX_PAYLOAD - 1) / UdpWire.MAX_PAYLOAD)
        val from = index * UdpWire.MAX_PAYLOAD
        val to = minOf(data.size, from + UdpWire.MAX_PAYLOAD)
        return ByteBuffer.allocate(UdpWire.HEADER + to - from).apply {
            putInt(seq); putShort(index.toShort()); putShort(count.toShort()); put((if (key) UdpWire.FLAG_KEY else 0).toByte())
            put(data, from, to - from)
        }.array()
    }

    private class Session(authorized: () -> Boolean = { true }, timeoutMs: Long = 2000L) : java.io.Closeable {
        val desktop = java.net.DatagramSocket(0, java.net.InetAddress.getLoopbackAddress())
        private val listener = java.net.ServerSocket(0, 1, java.net.InetAddress.getLoopbackAddress())
        private val session = java.net.Socket(java.net.InetAddress.getLoopbackAddress(), listener.localPort)
        val client = UdpVideoClient(listener.accept(),
            java.net.InetSocketAddress(java.net.InetAddress.getLoopbackAddress(), desktop.localPort),
            stillAuthorized = authorized, feedbackTimeoutMs = timeoutMs, requestKeyFrame = {})
        private val hello = client.hello()
        private val key = java.util.Base64.getDecoder().decode(Regex("\"key\":\"([^\"]+)\"").find(hello)!!.groupValues[1])
        private val port = Regex("\"port\":(\\d+)").find(hello)!!.groupValues[1].toInt()
        private val out = UdpSeal(key, UdpWire.TO_PHONE)
        val runner = Thread { client.run { null } }.apply { start() }

        fun tell(plain: ByteArray) {
            val sealed = out.seal(plain)
            desktop.send(java.net.DatagramPacket(sealed, sealed.size, java.net.InetAddress.getLoopbackAddress(), port))
        }

        fun hello() {
            tell(byteArrayOf(UdpWire.HELLO))
            val deadline = System.nanoTime() + 1_000_000_000L
            while (!client.hasActiveViewer() && System.nanoTime() < deadline) Thread.sleep(5)
            assertTrue(client.hasActiveViewer())
        }

        override fun close() {
            client.close(); session.close(); desktop.close(); listener.close()
            runner.join(2000)
        }
    }

    @Test
    fun `revoking pairing or feedback timeout cuts off an existing udp session`() {
        val authorized = java.util.concurrent.atomic.AtomicBoolean(true)
        Session(authorized::get).use { session ->
            session.hello()
            authorized.set(false)
            session.runner.join(1500)
            assertFalse(session.runner.isAlive, "revoked session stops")
            assertFalse(session.client.hasActiveViewer(), "revoked session clears viewer")
        }
        Session(timeoutMs = 100L).use { session ->
            session.runner.join(1000)
            assertFalse(session.runner.isAlive, "silent desktop session times out")
        }
    }

    @Test
    fun `the desktop's reports reach Dynamic, and an older desktop's silence counts as nothing measured`() {
        fun report(received: Int, highest: Int) = ByteBuffer.allocate(UdpReport.SIZE).put(UdpWire.REPORT)
            .putInt(received).putInt(highest).putInt(0).putInt(0).putInt(-1).putShort(0).putShort(0).array()
        Session().use { session ->
            session.hello()
            assertFalse(session.client.reporting)
            assertNull(session.client.takeLink())
            session.tell(report(0, 0))
            val deadline = System.nanoTime() + 1_000_000_000L
            while (!session.client.reporting && System.nanoTime() < deadline) Thread.sleep(5)
            assertTrue(session.client.reporting)
            assertNull(session.client.takeLink())  // the first one only starts the count
            session.tell(report(90, 100))
            var take: UdpLink.Take? = null
            while (take == null && System.nanoTime() < deadline + 1_000_000_000L) { Thread.sleep(5); take = session.client.takeLink() }
            assertEquals(0.1, take!!.loss, 1e-9)
        }
    }

    @Test
    fun `pacing spreads bytes, handles oversleep without banking idle time, and computes paceFor bounds`() {
        val pacer = UdpPacer(burst = 10_000)  // 8 Mbps: 1000 bytes/ms
        assertEquals(0L, pacer.waitNs(10_000, 8_000_000, 0), "initial burst")
        assertEquals(0L, pacer.waitNs(1_000, 8_000_000, 0), "under 1 ms owed")
        assertEquals(1_000_000L, pacer.waitNs(1_000, 8_000_000, 0), "paced wait")
        pacer.woke(40_000_000)
        repeat(39) { assertEquals(0L, pacer.waitNs(1_000, 8_000_000, 40_000_000), "catch up oversleep") }
        assertTrue(pacer.waitNs(1_000, 8_000_000, 40_000_000) > 0, "resumes pacing after catchup")
        assertEquals(0L, pacer.waitNs(5_000, 0, 41_000_000), "pacing off")
        assertEquals(0L, pacer.waitNs(10_000, 8_000_000, 600_000_000_000L), "long idle grants one burst")
        assertEquals(0L, pacer.waitNs(1_000, 8_000_000, 600_000_000_000L))
        assertEquals(1_000_000L, pacer.waitNs(1_000, 8_000_000, 600_000_000_000L), "no idle banking")
        val steady = UdpPacer(burst = 10_000)
        steady.waitNs(10_000, 100_000_000, 0)
        assertEquals(0L, steady.waitNs(1_000, 100_000_000, 900_000_000_000L), "no long-run overflow")

        val lateLast = UdpPacer(burst = 10_000)
        lateLast.waitNs(10_000, 8_000_000, 0)
        lateLast.waitNs(1_000, 8_000_000, 0)
        assertEquals(1_000_000L, lateLast.waitNs(1_000, 8_000_000, 0))
        lateLast.woke(5_000_000)
        var atOnce = 0
        while (lateLast.waitNs(1_000, 8_000_000, 33_000_000) <= 0) atOnce++
        assertTrue(atOnce * 1_000 <= 10_000 + 1_000, "overslept last datagram does not bank idle: $atOnce")

        assertEquals(UdpVideoClient.PACE_MIN_BPS, UdpVideoClient.paceFor(100_000.0), "pace floor")
        assertEquals((6_000_000 * UdpVideoClient.PACE).toInt(), UdpVideoClient.paceFor(500_000.0, 6_000_000), "follows Dynamic bitrate")
        assertEquals((8_000_000 * UdpVideoClient.PACE).toInt(), UdpVideoClient.paceFor(8_000_000.0, 6_000_000), "follows encoded rate")
        assertEquals((4_000_000 * UdpVideoClient.PACE_OVER_LINK).toInt(), UdpVideoClient.paceFor(2_500_000.0, 3_000_000, 4_000_000.0), "link-bounded pace")
        assertEquals((3_000_000 * UdpVideoClient.PACE_FLOOR).toInt(), UdpVideoClient.paceFor(2_500_000.0, 3_000_000, 1_000_000.0), "link pace floor")
        assertEquals((3_000_000 * UdpVideoClient.PACE).toInt(), UdpVideoClient.paceFor(2_500_000.0, 3_000_000, 50_000_000.0), "link pace cap")
    }

    @Test
    fun `udp viewers count as watching and close with the h264 encoder`() {
        Session().use { session ->
            session.hello()
            val server = MjpegServer(0, { "{}" }, { "{}" }, tokens = { listOf("secret") })
            val field = MjpegServer::class.java.getDeclaredField("udpClients").apply { isAccessible = true }
            @Suppress("UNCHECKED_CAST")
            (field.get(server) as MutableList<UdpVideoClient>).add(session.client)
            assertTrue(server.hasActiveViewer())
            server.closeH264Clients()
            assertFalse(server.hasActiveViewer())
            session.runner.join(1500)
            assertFalse(session.runner.isAlive)
        }
    }

    @Test
    fun `seals match the desktop wire vector and reused-buffer sealing matches fresh arrays`() {
        // The same vector is in the desktop's test_udp_reader.py
        val seal = UdpSeal(key, UdpWire.TO_DESKTOP)
        repeat(5) { seal.seal(ByteArray(0)) }
        assertArrayEquals(hex("00000000000000055e76b1e3a4fb9044e263c4c95177c93d06d25e7b83374ba48c"), seal.seal("telescope".toByteArray()), "desktop vector")

        val a = UdpSeal(key, UdpWire.TO_DESKTOP)
        val b = UdpSeal(key, UdpWire.TO_DESKTOP)
        val buf = ByteArray(2048) { 7 }
        val plain = ByteArray(UdpWire.HEADER + UdpWire.MAX_PAYLOAD) { it.toByte() }
        for (size in listOf(plain.size, 810, 10, 0)) {
            val length = a.sealInto(plain, buf, size)
            assertEquals(8 + size + UdpSeal.TAG, length, "sealed length for $size")
            assertArrayEquals(b.seal(plain.copyOf(size)), buf.copyOf(length), "reused buffer matches for $size")
        }
        assertEquals(-1, a.sealInto(ByteArray(100), ByteArray(50)), "too-small output buffer")
        val length = a.sealInto(plain, buf)
        assertArrayEquals(b.seal(plain), buf.copyOf(length), "full-array sealInto")
    }

    @Test
    fun `opens what the other side sealed once and rejects replays, forgeries, wrong keys, and expired counters`() {
        val desktop = UdpSeal(key, UdpWire.TO_PHONE)
        val phone = UdpSeal(key, UdpWire.TO_PHONE)
        val a = desktop.seal(byteArrayOf(UdpWire.HELLO))
        val b = desktop.seal(byteArrayOf(UdpWire.KEYFRAME))
        assertArrayEquals(byteArrayOf(UdpWire.KEYFRAME), phone.open(b), "newest")
        assertArrayEquals(byteArrayOf(UdpWire.HELLO), phone.open(a), "late but new")
        assertNull(phone.open(a), "replayed")
        val forged = b.copyOf().also { it[it.size - 1] = (it[it.size - 1] + 1).toByte() }
        assertNull(phone.open(forged), "forged tag")
        assertNull(UdpSeal(ByteArray(32), UdpWire.TO_PHONE).open(desktop.seal(byteArrayOf(1))), "wrong key")
        assertNull(UdpSeal(key, UdpWire.TO_DESKTOP).open(desktop.seal(byteArrayOf(1))), "wrong direction")

        val d2 = UdpSeal(key, UdpWire.TO_PHONE)
        val p2 = UdpSeal(key, UdpWire.TO_PHONE)
        val old = d2.seal(byteArrayOf(1))
        repeat(UdpSeal.WINDOW + 1) { p2.open(d2.seal(byteArrayOf(2))) }
        assertNull(p2.open(old), "outside replay window")
    }

    @Test
    fun `fragments match header and payload wire bytes and transmitter reuses one buffer for live and repair`() {
        val buf = ByteArray(UdpWire.HEADER + UdpWire.MAX_PAYLOAD) { 7 }
        for (isKey in listOf(false, true)) {
            for (size in listOf(0, 1, 1100, 1101, 3000, 300_000)) {
                val data = ByteArray(size) { (it % 251).toByte() }
                val frame = UdpFrame(0x89ABCDEF.toInt(), data, isKey)
                assertEquals(maxOf(1, (size + 1099) / 1100), frame.count, "count for key=$isKey size=$size")
                val back = java.io.ByteArrayOutputStream()
                for (index in 0 until frame.count) {
                    val length = UdpWire.writeFragment(frame, index, buf)
                    assertEquals(UdpWire.fragmentSize(frame, index), length)
                    assertArrayEquals(oldFragment(frame.seq, data, isKey, index), buf.copyOf(length), "fragment $index of $size")
                    back.write(buf, UdpWire.HEADER, length - UdpWire.HEADER)
                }
                assertArrayEquals(data, back.toByteArray(), "reassembled size=$size")
            }
        }

        val frame = UdpFrame(7, ByteArray(3000) { (it % 251).toByte() }, key = true)
        val parts = mutableListOf<ByteArray>()
        var buffer: ByteArray? = null
        val transmitter = UdpTransmitter(UdpLink(), { 0L }, {}, { plain, length ->
            buffer?.let { assertSame(it, plain) }
            buffer = plain
            parts.add(plain.copyOf(length))
        })
        transmitter.frame(frame, 0, 0)
        transmitter.repair(frame, 2)
        val empty = UdpFrame(8, ByteArray(0), key = false)
        transmitter.frame(empty, 0, 0)
        assertEquals(5, parts.size)
        repeat(frame.count) { assertArrayEquals(oldFragment(frame.seq, frame.data, frame.key, it), parts[it]) }
        assertArrayEquals(parts[2], parts[3], "repair matches original fragment")
        assertArrayEquals(oldFragment(empty.seq, empty.data, empty.key, 0), parts[4], "empty frame fragment")
    }

    @Test
    fun `the desktop's udp port comes from the query`() {
        assertEquals(5000, MjpegServer.udpPort("port=5000"))
        assertEquals(5000, MjpegServer.udpPort("x=1&port=5000"))
        assertNull(MjpegServer.udpPort(""))
        assertNull(MjpegServer.udpPort("port=0"))
        assertNull(MjpegServer.udpPort("port=70000"))
        assertNull(MjpegServer.udpPort("port=abc"))
    }

    @Test
    fun `sends frames to the desktop, sends lost pieces again, and stops when the session ends`() {
        val desktop = java.net.DatagramSocket(0, java.net.InetAddress.getLoopbackAddress()).apply { soTimeout = 2000 }
        val server = java.net.ServerSocket(0, 1, java.net.InetAddress.getLoopbackAddress())
        val session = java.net.Socket(java.net.InetAddress.getLoopbackAddress(), server.localPort)
        val phoneSide = server.accept()
        val keyAsks = java.util.concurrent.atomic.AtomicInteger()
        val client = UdpVideoClient(phoneSide, java.net.InetSocketAddress(java.net.InetAddress.getLoopbackAddress(), desktop.localPort)) { keyAsks.incrementAndGet() }
        val hello = client.hello()
        val key = java.util.Base64.getDecoder().decode(Regex("\"key\":\"([^\"]+)\"").find(hello)!!.groupValues[1])
        val phonePort = Regex("\"port\":(\\d+)").find(hello)!!.groupValues[1].toInt()
        val runner = Thread { client.run { byteArrayOf(9, 9) } }.apply { start() }
        val inbound = UdpSeal(key, UdpWire.TO_DESKTOP)
        val outbound = UdpSeal(key, UdpWire.TO_PHONE)
        fun receive(): ByteBuffer {
            val buf = ByteArray(2048)
            val p = java.net.DatagramPacket(buf, buf.size)
            desktop.receive(p)
            return ByteBuffer.wrap(inbound.open(buf, p.length)!!)
        }
        fun tell(plain: ByteArray) {
            val sealed = outbound.seal(plain)
            desktop.send(java.net.DatagramPacket(sealed, sealed.size, java.net.InetAddress.getLoopbackAddress(), phonePort))
        }

        val packet = ByteArray(3000) { 7 } + H264Stream.AUD
        val data = byteArrayOf(9, 9) + packet
        client.offer(ByteArray(10) + H264Stream.AUD, key = false)  // nothing goes before a keyframe
        client.offer(packet, key = true)
        val first = receive()
        assertArrayEquals(oldFragment(0, data, true, 0), first.array())
        assertEquals(0, first.int)  // frame 0
        val count = run { first.short; first.short.toInt() }
        assertEquals(3, count)
        repeat(count - 1) { assertArrayEquals(oldFragment(0, data, true, it + 1), receive().array()) }

        tell(ByteBuffer.allocate(7).put(UdpWire.NACK).putInt(0).putShort(1).array())
        val again = receive()
        assertArrayEquals(oldFragment(0, data, true, 1), again.array())
        assertEquals(0, again.int); assertEquals(1, again.short.toInt())

        tell(ByteBuffer.allocate(7).put(UdpWire.NACK).putInt(0).putShort(2).array())
        assertArrayEquals(oldFragment(0, data, true, 2), receive().array())
        tell(ByteBuffer.allocate(5).put(UdpWire.NACK).putInt(0).array())
        repeat(count) { assertArrayEquals(oldFragment(0, data, true, it), receive().array()) }

        val next = byteArrayOf(1) + H264Stream.AUD
        client.offer(next, key = false)
        assertArrayEquals(oldFragment(1, next, false, 0), receive().array())

        tell(byteArrayOf(UdpWire.KEYFRAME))
        val deadline = System.currentTimeMillis() + 2000
        while (keyAsks.get() == 0 && System.currentTimeMillis() < deadline) Thread.sleep(10)
        assertEquals(1, keyAsks.get())

        session.close()  // the desktop went away
        runner.join(5000)
        assertEquals(false, runner.isAlive)
        desktop.close(); server.close()
    }

    @Test
    fun `the frame before a capture stall is still there to repair when its successor goes out`() {
        val sent = LinkedHashMap<Int, UdpFrame>()
        fun add(seq: Int, at: Long) { sent[seq] = UdpFrame(seq, ByteArray(1), false, at); UdpVideoClient.dropOldFrames(sent, at) }
        add(0, 0); add(1, 33); add(2, 66)
        add(3, 66 + 1200)  // the capture stalled for 1.2 s, and frame 2 was lost before it
        assertTrue(sent.containsKey(2))
        assertTrue(sent.containsKey(3))
        assertFalse(sent.containsKey(1))
        add(4, 66 + 1233)  // frame 2 gets a second from when frame 3 was made
        assertTrue(sent.containsKey(2))
        add(5, 66 + 1200 + 1100)
        assertFalse(sent.containsKey(2))
        assertTrue(sent.containsKey(5))
    }
}
