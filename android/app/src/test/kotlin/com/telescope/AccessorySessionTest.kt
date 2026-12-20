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
    private class Computer(ports: Set<Int>, drainMs: Long = AccessorySession.DRAIN_MS, smallBuffers: Boolean = false,
                           silenceMs: Long = AccessorySession.SILENCE_MS, onSilent: () -> Unit = {},
                           releaseAtStart: Boolean = false, onBye: () -> Unit = {}) {
        private val toPhone = PipedOutputStream()
        private val fromPhone = PipedOutputStream()
        private val phoneIn = PipedInputStream(toPhone, 1 shl 16)
        private val computerIn = PipedInputStream(fromPhone, 1 shl 16)
        val session = AccessorySession(phoneIn, fromPhone, ports, { port ->
            if (!smallBuffers) AccessorySession.connectToLoopback(port) else java.net.Socket().apply {
                sendBufferSize = 4096
                connect(java.net.InetSocketAddress("127.0.0.1", port))
            }
        }, drainMs, silenceMs, onSilent, releaseAtStart, onBye)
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
    fun `a phone the person moved off accessory mode answers the first ping with a pong and a release`() {
        val c = Computer(emptySet(), releaseAtStart = true)
        c.send(AccessorySession.PING, 0, byteArrayOf(1, 2, 3, 4, 5, 6, 7, 8))
        assertEquals(AccessorySession.PONG, c.frame().first)
        assertEquals(AccessorySession.RELEASE, c.frame().first)
        c.send(AccessorySession.PING, 0, byteArrayOf(1, 2, 3, 4, 5, 6, 7, 8))
        assertEquals(AccessorySession.PONG, c.frame().first, "one release only")
        c.close()
    }

    @Test
    fun `the computer saying bye is passed on`() {
        val bye = java.util.concurrent.CountDownLatch(1)
        val c = Computer(emptySet(), onBye = { bye.countDown() })
        c.send(AccessorySession.BYE, 0, ByteArray(0))
        assertTrue(bye.await(5, java.util.concurrent.TimeUnit.SECONDS))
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

    private fun writer(stream: Int) = Thread.getAllStackTraces().keys.firstOrNull { it.name == "accessory-in-$stream" && it.isAlive }

    private fun assertWriterEnds(stream: Int) {
        val thread = writer(stream) ?: return
        thread.join(2000)
        assertTrue(!thread.isAlive, "the writer of stream $stream is still waiting")
    }

    // A server that takes connections and then does nothing with them
    private fun idleServer(): ServerSocket {
        val server = ServerSocket(0, 4, java.net.InetAddress.getByName("127.0.0.1"))
        val held = mutableListOf<java.net.Socket>()
        thread(isDaemon = true) { runCatching { while (true) held.add(server.accept()) } }
        return server
    }

    // A ping answered after it says the frames before have been dealt with
    private fun Computer.caughtUp() {
        send(AccessorySession.PING, 0, ByteArray(0))
        while (frame().first != AccessorySession.PONG) continue
    }

    @Test
    fun `the server closing a connection ends its writer`() {
        val server = ServerSocket(0, 1, java.net.InetAddress.getByName("127.0.0.1"))
        val accepted = java.util.concurrent.CompletableFuture<java.net.Socket>()
        thread(isDaemon = true) { accepted.complete(server.accept()) }
        val c = Computer(setOf(server.localPort))
        c.send(AccessorySession.OPEN, 41, c.port(server.localPort))
        c.caughtUp()
        assertTrue(writer(41) != null)
        accepted.get().close()
        assertEquals(AccessorySession.CLOSE, c.frame().first)
        assertWriterEnds(41)
        c.close()
        server.close()
    }

    @Test
    fun `a reset, a close and the cable going each end the writers`() {
        val server = idleServer()
        val c = Computer(setOf(server.localPort))
        for (stream in listOf(42, 43, 44)) c.send(AccessorySession.OPEN, stream, c.port(server.localPort))
        c.send(AccessorySession.CLOSE, 42, ByteArray(0))
        c.caughtUp()
        assertWriterEnds(42)
        c.send(AccessorySession.RESET, 0, ByteArray(0))
        c.caughtUp()
        assertWriterEnds(43)
        assertWriterEnds(44)
        c.send(AccessorySession.OPEN, 45, c.port(server.localPort))
        c.caughtUp()
        c.close()
        c.ended.join(2000)
        assertWriterEnds(45)
        server.close()
    }

    @Test
    fun `a server that stops reading is cut and its writer ends`() {
        val server = idleServer()
        val c = Computer(setOf(server.localPort))
        c.send(AccessorySession.OPEN, 46, c.port(server.localPort))
        // Far more than the socket and the queue hold
        val chunk = ByteArray(AccessorySession.MAX_PAYLOAD)
        val sending = thread(isDaemon = true) { runCatching { repeat(2000) { c.send(AccessorySession.DATA, 46, chunk) } } }
        val (kind, stream, _) = c.frame()
        assertEquals(AccessorySession.CLOSE to 46, kind to stream)
        sending.join(5000)
        assertWriterEnds(46)
        c.close()
        server.close()
    }

    // A server with nothing reading and little room, so whoever writes to it is soon stuck in the write
    private fun stuckServer(): ServerSocket {
        val server = ServerSocket()
        server.receiveBufferSize = 4096
        server.bind(java.net.InetSocketAddress("127.0.0.1", 0))
        val held = mutableListOf<java.net.Socket>()
        thread(isDaemon = true) { runCatching { while (true) held.add(server.accept()) } }
        return server
    }

    // Opens a stream, leaves its writer stuck and closes it from the computer's side
    private fun Computer.closeAStuckStream(stream: Int, port: Int) {
        send(AccessorySession.OPEN, stream, port(port))
        repeat(60) { send(AccessorySession.DATA, stream, ByteArray(AccessorySession.MAX_PAYLOAD)) }
        send(AccessorySession.CLOSE, stream, ByteArray(0))
        caughtUp()
        Thread.sleep(100)
    }

    @Test
    fun `a reset ends the writer of a closed stream that is stuck writing`() {
        val server = stuckServer()
        val c = Computer(setOf(server.localPort), smallBuffers = true)
        c.closeAStuckStream(47, server.localPort)
        assertTrue(writer(47) != null, "stuck")
        c.send(AccessorySession.RESET, 0, ByteArray(0))
        c.caughtUp()
        assertWriterEnds(47)
        c.close()
        server.close()
    }

    @Test
    fun `a closed stream that stops draining is cut after a while`() {
        val server = stuckServer()
        val c = Computer(setOf(server.localPort), drainMs = 500, smallBuffers = true)
        c.closeAStuckStream(48, server.localPort)
        assertWriterEnds(48)
        c.close()
        server.close()
    }

    @Test
    fun `a computer that stops pinging ends the session`() {
        val silent = java.util.concurrent.CountDownLatch(1)
        val c = Computer(emptySet(), silenceMs = 1500, onSilent = { silent.countDown() })
        // Longer in all than the deadline. The pongs are left unread: a read through a Java pipe can take a second
        repeat(12) {
            c.send(AccessorySession.PING, 0, byteArrayOf(1))
            Thread.sleep(200)
        }
        assertEquals(1L, silent.count, "pinged all along")
        assertTrue(silent.await(10, java.util.concurrent.TimeUnit.SECONDS), "not noticed")
        c.close()
    }

    @Test
    fun `a no to the permission question lasts until the accessory is unplugged`() {
        val question = AccessoryLink.Question()
        fun next() = AccessoryLink.reopen(inMode = true, linked = false, ours = true, permitted = false, asked = question.asked)
        question.put()
        assertEquals(AccessoryLink.Reopen.NOTHING, next())
        question.answered(granted = false)
        assertEquals(AccessoryLink.Reopen.NOTHING, next())
        question.unplugged()
        assertEquals(AccessoryLink.Reopen.ASK, next())
    }

    @Test
    fun `the link has a foreground service to keep the process from being frozen`() {
        val manifest = java.io.File("src/main/AndroidManifest.xml").readText()
        val service = Regex("""<service[^>]*android:name="\.AccessoryService"[^>]*>""").find(manifest)?.value.orEmpty()
        assertTrue(service.contains("""android:foregroundServiceType="connectedDevice""""), service)
        assertTrue(manifest.contains("android.permission.FOREGROUND_SERVICE_CONNECTED_DEVICE"))
    }

    @Test
    fun `an attached accessory is reopened only when it is ours and nothing has it`() {
        assertEquals(AccessoryLink.Reopen.ATTACH, AccessoryLink.reopen(inMode = true, linked = false, ours = true, permitted = true, asked = false))
        assertEquals(AccessoryLink.Reopen.ASK, AccessoryLink.reopen(inMode = true, linked = false, ours = true, permitted = false, asked = false))
        assertEquals(AccessoryLink.Reopen.NOTHING, AccessoryLink.reopen(inMode = true, linked = false, ours = true, permitted = false, asked = true))
        assertEquals(AccessoryLink.Reopen.NOTHING, AccessoryLink.reopen(inMode = true, linked = true, ours = true, permitted = true, asked = false))
        assertEquals(AccessoryLink.Reopen.NOTHING, AccessoryLink.reopen(inMode = true, linked = false, ours = false, permitted = true, asked = false))
        // Still listed, though the phone has left accessory mode
        assertEquals(AccessoryLink.Reopen.NOTHING, AccessoryLink.reopen(inMode = false, linked = false, ours = true, permitted = true, asked = false))
    }

    @Test
    fun `the app comes up only for a computer that wants to pair`() {
        assertTrue(AccessoryLink.wantsPairing("pairing with a computer"))
        assertTrue(!AccessoryLink.wantsPairing("Telescope USB link"))
        assertTrue(!AccessoryLink.wantsPairing(null))
        val desktop = java.io.File("../../rust/crates/link/src/aoa/mod.rs").readText()
        assertTrue(desktop.contains("\"${AccessoryLink.PAIRING}\""), "the desktop names it the same")
    }

    @Test
    fun `the accessory this build answers to is the one its filter names`() {
        for ((dir, buildType) in listOf("main" to "debug", "main" to "release", "dev" to "dev")) {
            val filter = java.io.File("src/$dir/res/xml/accessory_filter.xml").readText()
            fun value(name: String) = Regex("""$name="([^"]*)"""").findAll(filter).last().groupValues[1]
            assertTrue(AccessoryLink.ours(value("manufacturer"), value("model"), value("version"), buildType), buildType)
        }
        assertTrue(!AccessoryLink.ours("Telescope", "TelescopeDev", "1", "release"))
    }

    @Test
    fun `accessory mode ending with the cable still in is the person's doing, unless the computer said it`() {
        val picked = AccessoryLink.Cable()
        picked.linkStarted()
        picked.accessoryGone()
        assertTrue(picked.byHand, "File transfer picked on the phone")
        picked.unplugged()
        assertTrue(!picked.byHand, "forgotten with the cable")

        val computer = AccessoryLink.Cable()
        computer.linkStarted()
        computer.computerEnded()
        computer.accessoryGone()
        assertTrue(!computer.byHand, "the computer sent it back")

        // The cable pulled and put back: the broadcasts come in either order
        val before = AccessoryLink.Cable()
        before.linkStarted()
        before.unplugged()
        before.accessoryGone()
        assertTrue(!before.byHand)
        val after = AccessoryLink.Cable()
        after.linkStarted()
        after.accessoryGone()
        after.unplugged()
        assertTrue(!after.byHand)

        // Nothing linked, nothing to tell
        val idle = AccessoryLink.Cable()
        idle.accessoryGone()
        assertTrue(!idle.byHand)
    }
}
