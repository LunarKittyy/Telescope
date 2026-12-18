package com.telescope

import org.junit.jupiter.api.Assertions.assertArrayEquals
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test
import java.io.PipedInputStream
import java.io.PipedOutputStream
import java.net.ServerSocket
import java.nio.ByteBuffer
import java.nio.ByteOrder
import kotlin.concurrent.thread

class AccessorySessionTest {
    // The computer's side of a link: writes frames into the session and reads what comes back
    private class Computer(ports: Set<Int>) {
        private val toPhone = PipedOutputStream()
        private val fromPhone = PipedOutputStream()
        private val phoneIn = PipedInputStream(toPhone, 1 shl 16)
        private val computerIn = PipedInputStream(fromPhone, 1 shl 16)
        val session = AccessorySession(phoneIn, fromPhone, ports)
        val ended = thread(isDaemon = true) { session.run() }

        fun send(kind: Int, stream: Int, payload: ByteArray) {
            val b = ByteBuffer.allocate(AccessorySession.HEADER + payload.size).order(ByteOrder.LITTLE_ENDIAN)
            b.put(AccessorySession.MAGIC.toByte()).put(kind.toByte()).putShort(stream.toShort()).putInt(payload.size).put(payload)
            toPhone.write(b.array())
            toPhone.flush()
        }

        fun frame(): Triple<Int, Int, ByteArray> {
            val h = ByteArray(AccessorySession.HEADER)
            readFully(h)
            val b = ByteBuffer.wrap(h).order(ByteOrder.LITTLE_ENDIAN)
            b.get()
            val kind = b.get().toInt() and 0xFF
            val stream = b.getShort().toInt() and 0xFFFF
            val payload = ByteArray(b.getInt())
            readFully(payload)
            return Triple(kind, stream, payload)
        }

        private fun readFully(buf: ByteArray) {
            var got = 0
            while (got < buf.size) {
                val n = computerIn.read(buf, got, buf.size - got)
                check(n >= 0) { "the phone closed the link" }
                got += n
            }
        }

        fun port(p: Int) = ByteBuffer.allocate(2).order(ByteOrder.LITTLE_ENDIAN).putShort(p.toShort()).array()
        fun raw(bytes: ByteArray) {
            toPhone.write(bytes)
            toPhone.flush()
        }

        fun close() = toPhone.close()
    }

    @Test
    fun `a ping comes back as a pong with the same payload`() {
        val c = Computer(emptySet())
        c.send(AccessorySession.PING, 0, byteArrayOf(1, 2, 3, 4, 5, 6, 7, 8))
        val (kind, _, payload) = c.frame()
        assertEquals(AccessorySession.PONG, kind)
        assertArrayEquals(byteArrayOf(1, 2, 3, 4, 5, 6, 7, 8), payload)
        c.close()
    }

    @Test
    fun `an opened stream reaches the port and the answer comes back`() {
        val server = ServerSocket(0, 1, java.net.InetAddress.getByName("127.0.0.1"))
        thread(isDaemon = true) {
            server.accept().use { s ->
                val buf = ByteArray(5)
                var got = 0
                while (got < 5) got += s.getInputStream().read(buf, got, 5 - got)
                s.getOutputStream().write(buf.reversedArray())
                s.getOutputStream().flush()
                s.getInputStream().read()
            }
        }
        val c = Computer(setOf(server.localPort))
        c.send(AccessorySession.OPEN, 3, c.port(server.localPort))
        c.send(AccessorySession.DATA, 3, "hello".toByteArray())
        val (kind, stream, payload) = c.frame()
        assertEquals(AccessorySession.DATA, kind)
        assertEquals(3, stream)
        assertEquals("olleh", String(payload))
        c.send(AccessorySession.CLOSE, 3, ByteArray(0))
        c.close()
        server.close()
    }

    @Test
    fun `a port that isnt ours is refused and never connected to`() {
        val server = ServerSocket(0, 1, java.net.InetAddress.getByName("127.0.0.1"))
        var connected = false
        thread(isDaemon = true) { runCatching { server.accept(); connected = true } }
        val c = Computer(setOf(1))
        c.send(AccessorySession.OPEN, 9, c.port(server.localPort))
        val (kind, stream, _) = c.frame()
        assertEquals(AccessorySession.CLOSE, kind)
        assertEquals(9, stream)
        Thread.sleep(100)
        assertTrue(!connected)
        c.close()
        server.close()
    }

    @Test
    fun `a port nobody listens on is closed for the computer`() {
        val free = ServerSocket(0).use { it.localPort }
        val c = Computer(setOf(free))
        c.send(AccessorySession.OPEN, 4, c.port(free))
        assertEquals(AccessorySession.CLOSE, c.frame().first)
        c.close()
    }

    @Test
    fun `the server closing tells the computer`() {
        val server = ServerSocket(0, 1, java.net.InetAddress.getByName("127.0.0.1"))
        thread(isDaemon = true) { server.accept().close() }
        val c = Computer(setOf(server.localPort))
        c.send(AccessorySession.OPEN, 5, c.port(server.localPort))
        val (kind, stream, _) = c.frame()
        assertEquals(AccessorySession.CLOSE, kind)
        assertEquals(5, stream)
        c.close()
        server.close()
    }

    @Test
    fun `something that isnt a frame ends the session`() {
        val c = Computer(emptySet())
        c.send(AccessorySession.PING, 0, ByteArray(0))
        c.frame()
        // Eight bytes with the wrong first byte
        c.raw(ByteArray(8))
        c.ended.join(2000)
        assertTrue(!c.ended.isAlive)
    }
}
