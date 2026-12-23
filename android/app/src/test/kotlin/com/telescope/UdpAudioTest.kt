package com.telescope

import org.junit.jupiter.api.Assertions.assertArrayEquals
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertFalse
import org.junit.jupiter.api.Assertions.assertNull
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test
import java.net.DatagramPacket
import java.net.DatagramSocket
import java.net.InetAddress
import java.net.InetSocketAddress
import java.net.ServerSocket
import java.net.Socket
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicLong

class UdpAudioTest {
    // A computer listening to a UdpAudioClient over this machine's loopback
    private class Computer(paired: AtomicBoolean = AtomicBoolean(true), feedbackTimeoutMs: Long = 5_000) : AutoCloseable {
        private val lo = InetAddress.getLoopbackAddress()
        private val listener = ServerSocket(0, 1, lo)
        private val https = Socket(lo, listener.localPort)
        private val udp = DatagramSocket(0, lo).apply { soTimeout = 3_000 }
        val phone = UdpAudioClient(listener.accept(), InetSocketAddress(lo, udp.localPort), { paired.get() }, feedbackTimeoutMs)
        val stream = Thread { phone.stream() }.apply { start() }
        private val open: UdpSeal
        private val seal: UdpSeal
        private val phonePort: Int

        init {
            https.soTimeout = 3_000
            val lines = https.getInputStream().bufferedReader()
            while (lines.readLine().isNotEmpty()) Unit
            val hello = lines.readLine()
            val key = java.util.Base64.getDecoder().decode(Regex("\"key\":\"([^\"]+)\"").find(hello)!!.groupValues[1])
            phonePort = Regex("\"port\":(\\d+)").find(hello)!!.groupValues[1].toInt()
            open = UdpSeal(key, UdpWire.TO_DESKTOP)
            seal = UdpSeal(key, UdpWire.TO_PHONE)
        }

        fun say(vararg plain: Byte) {
            val d = seal.seal(plain)
            udp.send(DatagramPacket(d, d.size, lo, phonePort))
        }

        /** The next chunk's number and sound. */
        fun hear(): Pair<Int, ByteArray>? {
            val p = DatagramPacket(ByteArray(2048), 2048)
            try { udp.receive(p) } catch (_: java.net.SocketTimeoutException) { return null }
            val plain = open.open(p.data, p.length)!!
            return AudioStream.numberOf(plain) to plain.copyOfRange(AudioStream.NUMBER_BYTES, plain.size)
        }

        fun quietAfter(ms: Int) { udp.soTimeout = ms }

        override fun close() { phone.close(); https.close(); udp.close(); listener.close(); stream.join(3_000) }
    }

    private fun chunk(n: Int) = AudioStream.numbered(n, byteArrayOf(n.toByte(), 7))

    @Test
    fun `each chunk goes out once with its number, and a missing one again when asked for`(): Unit = Computer().use { pc ->
        for (n in 5..7) pc.phone.offer(chunk(n))
        val got = List(3) { pc.hear()!! }
        assertEquals(listOf(5, 6, 7), got.map { it.first })
        assertArrayEquals(byteArrayOf(6, 7), got[1].second)
        pc.say(UdpWire.NACK, 0, 0, 0, 6, 0, 0, 0, 99)  // one it has, one it never had
        assertEquals(6, pc.hear()!!.first)
        pc.quietAfter(200)
        assertNull(pc.hear())
    }

    @Test
    fun `everything goes out twice while the computer asks for it, the second time later`(): Unit = Computer().use { pc ->
        pc.phone.offer(chunk(1))
        pc.hear()
        pc.say(UdpWire.HELLO, 1)
        Thread.sleep(200)
        for (n in 2..4) pc.phone.offer(chunk(n))
        assertEquals(listOf(2, 3, 1, 4, 2), List(5) { pc.hear()!!.first })
    }

    @Test
    fun `the phone says it's there while the microphone gives nothing`(): Unit = Computer().use { pc ->
        assertEquals(0, pc.hear()!!.second.size)
    }

    @Test
    fun `it ends when the computer is unpaired or goes silent`() {
        val paired = AtomicBoolean(true)
        Computer(paired).use { pc ->
            paired.set(false)
            pc.stream.join(3_000)
            assertFalse(pc.stream.isAlive)
        }
        Computer(feedbackTimeoutMs = 300).use { pc ->
            pc.stream.join(3_000)
            assertFalse(pc.stream.isAlive)
        }
    }

    @Test
    fun `numbers go up by one, and by the time that passed when the microphone was away`() {
        val now = AtomicLong(60_000)
        val counter = ChunkCounter { now.get() }
        val first = counter.next()
        now.addAndGet(10)
        assertEquals(first + 1, counter.next())
        now.addAndGet(90)  // the recording thread was held up: nothing is missing
        assertEquals(first + 2, counter.next())
        now.addAndGet(2_000)
        assertEquals(first + 202, counter.next())
        assertTrue(first >= 6_000)
    }
}
