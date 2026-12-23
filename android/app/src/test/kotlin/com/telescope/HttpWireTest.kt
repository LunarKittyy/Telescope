package com.telescope

import java.io.ByteArrayOutputStream
import java.io.InputStream
import java.io.OutputStream
import java.net.Socket
import java.net.SocketException
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import org.junit.jupiter.api.Assertions.assertArrayEquals
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertFalse
import org.junit.jupiter.api.Assertions.assertNull
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test

class HttpWireTest {

    private fun parse(body: String) = HttpWire.parseJsonParams(body.toByteArray(Charsets.UTF_8))

    @Test
    fun `a flat object comes back as strings`() {
        assertEquals(mapOf("action" to "iso", "value" to "100"), parse(" \n{\"action\":\"iso\",\"value\":100}"))
    }

    @Test
    fun `a body that isn't an object is refused before parsing`() {
        assertNull(parse("[".repeat(4000)))
        assertNull(parse("\"start\""))
        assertNull(parse(""))
    }

    @Test
    fun `nesting deep enough to overflow the stack is refused, not thrown`() {
        // Run on a small stack so the overflow happens at a depth the body cap allows
        var result: Map<String, String>? = mapOf()
        var thrown: Throwable? = null
        val t = Thread(null, {
            try { result = parse("{\"a\":" + "[".repeat(100_000)) } catch (e: Throwable) { thrown = e }
        }, "deep-json", 64 * 1024).apply { isDaemon = true }
        t.start()
        t.join(2_000)
        assertFalse(t.isAlive, "JSON parser did not return")
        assertNull(thrown)
        assertNull(result)
    }

    // A socket whose reads wait until it's closed, whatever read timeout it was given, as one does while a TLS record comes in slowly
    private class QuietSocket : Socket() {
        val sent = ByteArrayOutputStream()
        private val closed = CountDownLatch(1)
        override fun setSoTimeout(timeout: Int) {}
        override fun getOutputStream(): OutputStream = sent
        override fun getInputStream() = object : InputStream() {
            override fun read(): Int {
                closed.await(20, TimeUnit.SECONDS)
                throw SocketException("closed")
            }
            override fun read(b: ByteArray, off: Int, len: Int): Int = read()
        }
        override fun close() = closed.countDown()
        override fun isClosed() = closed.count == 0L
    }

    private fun post(length: Int, already: String, deadlineMs: Long) =
        HttpWire.Request("POST", "/x", "", mapOf("content-length" to "$length"), already.toByteArray(), IntervalClock.nowMs() + deadlineMs)

    @Test
    fun `a body that comes in too slowly ends at the request's deadline`() {
        val socket = QuietSocket()
        val started = System.nanoTime()
        assertTrue(runCatching { HttpWire.readBody(socket, post(10, "abc", 200)) }.isFailure)
        assertTrue(socket.isClosed)
        assertTrue(System.nanoTime() - started < 10_000_000_000)
    }

    @Test
    fun `a body that is all there needs no more reading`() {
        val socket = QuietSocket()
        assertArrayEquals("abc".toByteArray(), HttpWire.readBody(socket, post(3, "abc", -1)))
        assertNull(HttpWire.readBody(socket, post(4, "abc", -1)))
        assertTrue(socket.sent.toString().startsWith("HTTP/1.1 408"))
        assertFalse(socket.isClosed)
    }
}
