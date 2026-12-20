package com.telescope

import java.io.InputStream
import java.io.OutputStream
import java.net.InetAddress
import java.net.InetSocketAddress
import java.net.Socket
import java.nio.ByteBuffer
import java.nio.ByteOrder
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.CountDownLatch
import java.util.concurrent.LinkedBlockingQueue
import java.util.concurrent.TimeUnit
import kotlin.concurrent.thread

// Which loopback connections are the cable link's own. Any app on the phone can connect to the session server from loopback too, and
// only a computer may ask to pair. Each of the link's sockets is bound first and its port noted before it connects. The system gives
// that port to nobody else until the socket closes, which drops the note first. So a match is this link's connection for certain.
object CableConnections {
    private val ours = ConcurrentHashMap.newKeySet<Pair<Int, Int>>()
    private val LOOPBACK: InetAddress = InetAddress.getByAddress(byteArrayOf(127, 0, 0, 1))

    private class Noted : Socket() {
        @Volatile var key: Pair<Int, Int>? = null

        override fun close() {
            key?.let(ours::remove)
            super.close()
        }
    }

    fun connect(port: Int): Socket {
        val s = Noted()
        try {
            s.reuseAddress = false
            s.bind(InetSocketAddress(LOOPBACK, 0))
            val key = s.localPort to port
            s.key = key
            ours.add(key)
            s.tcpNoDelay = true
            s.connect(InetSocketAddress(LOOPBACK, port), 3000)
        } catch (e: Exception) {
            s.close()
            throw e
        }
        return s
    }

    // Asked by a server about a connection it just accepted. The note is good for one connection
    fun take(accepted: Socket): Boolean = accepted.inetAddress == LOOPBACK && ours.remove(accepted.port to accepted.localPort)
}

// The phone's end of the USB cable link (the computer's end is link/src/aoa in the desktop app). The computer opens connections to
// this phone's own loopback ports and the bytes go back and forth in frames: 0xA5, kind, stream (u16), length (u32, little endian),
// payload, at most 16384 bytes a frame. Nothing here knows about USB: the streams are the accessory's file descriptor, or pipes in tests.
class AccessorySession(
    private val input: InputStream,
    private val output: OutputStream,
    private val allowedPorts: Set<Int>,
    private val connect: (Int) -> Socket = ::connectToLoopback,
    private val drainMs: Long = DRAIN_MS,
    private val silenceMs: Long = SILENCE_MS,
    private val onSilent: () -> Unit = {},
    // The person already moved this phone to another USB mode: the first answer to the computer is a release
    private val releaseAtStart: Boolean = false,
    private val onBye: () -> Unit = {},
) {
    companion object {
        const val BATCH = 16384
        const val HEADER = 8
        const val MAX_PAYLOAD = BATCH - HEADER
        const val MAGIC = 0xA5
        const val PING = 1
        const val PONG = 2
        const val OPEN = 9
        const val DATA = 10
        const val CLOSE = 11
        const val RESET = 14
        const val RELEASE = 15
        const val BYE = 16

        // How many frames one connection may have waiting for its server before it is cut, so a server that stopped reading doesn't hold up the others
        const val BACKLOG = 128
        // How long a connection the computer closed has to hand its server what was still queued
        const val DRAIN_MS = 10_000L
        // The computer pings every second: this long without a byte and it is gone, though the cable may not be
        const val SILENCE_MS = 10_000L

        // What the computer may reach: the session server, the stream server and the old session ports
        fun ports(): Set<Int> = setOf(SessionServer.DEFAULT_PORT, CameraStreamService.DEFAULT_PORT) + SessionServer.OLD_PORTS

        private val END = ByteArray(0)

        fun connectToLoopback(port: Int): Socket = CableConnections.connect(port)
    }

    private class Conn(val socket: Socket) {
        val queue = LinkedBlockingQueue<ByteArray>(BACKLOG)
        @Volatile var closing = false
        // Counted down once the socket is closed
        val finished = CountDownLatch(1)

        // The one way a connection ends, whoever ends it, and it wakes the writer however full the queue is. drain: the computer
        // ended it, so what's queued still goes to the server first.
        fun close(drain: Boolean = false) {
            closing = true
            if (!drain) {
                runCatching { socket.close() }
                queue.clear()
            }
            // Refused only while the queue is full, and then the writer sees closing before it would wait again
            queue.offer(END)
        }

        // The next thing to write, or null when the connection is over
        fun next(): ByteArray? = (if (closing) queue.poll() else queue.take())?.takeIf { it !== END }
    }

    private val conns = ConcurrentHashMap<Int, Conn>()
    // Closed by the computer and still being written to their server: a reset or the cable going ends these too
    private val draining = ConcurrentHashMap.newKeySet<Conn>()
    private val writeLock = Any()
    private val ended = CountDownLatch(1)
    @Volatile private var heard = System.nanoTime()
    @Volatile private var silent = false
    private var releasedAtStart = false
    private val out = ByteArray(BATCH)

    private fun send(kind: Int, stream: Int, p: ByteArray, off: Int, len: Int) {
        synchronized(writeLock) {
            val b = ByteBuffer.wrap(out).order(ByteOrder.LITTLE_ENDIAN)
            b.put(MAGIC.toByte()).put(kind.toByte()).putShort(stream.toShort()).putInt(len)
            b.put(p, off, len)
            // One write is one bulk transfer
            output.write(out, 0, HEADER + len)
        }
    }

    // Tells the computer the person wants the cable for files: it ends the link, sends this phone back to its usual USB mode and
    // leaves it alone until it's unplugged
    fun release() {
        runCatching { send(RELEASE, 0, END, 0, 0) }
    }

    // A read of the accessory can't be interrupted, so a thread beside it notices the silence
    private fun watch() {
        thread(name = "accessory-watch", isDaemon = true) {
            while (!ended.await(silenceMs / 4, TimeUnit.MILLISECONDS)) {
                if (System.nanoTime() - heard < TimeUnit.MILLISECONDS.toNanos(silenceMs)) continue
                silent = true
                closeAll()
                onSilent()
                return@thread
            }
        }
    }

    // Runs until the cable is pulled or the computer sends something that isn't a frame. After silenceMs without a byte the session is
    // over and onSilent has run, though this returns only once the read does. Accessory reads must always ask for 16 KB, so what
    // arrives is collected here and cut into frames.
    fun run() {
        heard = System.nanoTime()
        watch()
        val tmp = ByteArray(BATCH)
        var acc = ByteArray(BATCH * 2)
        var have = 0
        try {
            while (true) {
                val n = input.read(tmp)
                if (n < 0 || silent) return
                heard = System.nanoTime()
                if (have + n > acc.size) acc = acc.copyOf(maxOf(acc.size * 2, have + n))
                System.arraycopy(tmp, 0, acc, have, n)
                have += n
                var pos = 0
                while (have - pos >= HEADER) {
                    val h = ByteBuffer.wrap(acc, pos, HEADER).order(ByteOrder.LITTLE_ENDIAN)
                    val magic = h.get().toInt() and 0xFF
                    val kind = h.get().toInt() and 0xFF
                    val stream = h.getShort().toInt() and 0xFFFF
                    val len = h.getInt()
                    if (magic != MAGIC || len < 0 || len > MAX_PAYLOAD) throw IllegalStateException("not a frame")
                    if (have - pos - HEADER < len) break
                    frame(kind, stream, acc, pos + HEADER, len)
                    pos += HEADER + len
                }
                System.arraycopy(acc, pos, acc, 0, have - pos)
                have -= pos
            }
        } finally {
            ended.countDown()
            closeAll()
        }
    }

    private fun frame(kind: Int, stream: Int, b: ByteArray, off: Int, len: Int) {
        when (kind) {
            PING -> {
                send(PONG, stream, b, off, len)
                if (releaseAtStart && !releasedAtStart) {
                    releasedAtStart = true
                    release()
                }
            }
            BYE -> onBye()
            OPEN -> if (len >= 2) open(stream, ByteBuffer.wrap(b, off, 2).order(ByteOrder.LITTLE_ENDIAN).getShort().toInt() and 0xFFFF)
            DATA -> conns[stream]?.let { if (!it.queue.offer(b.copyOfRange(off, off + len))) end(stream, it, tellComputer = true) }
            CLOSE -> conns.remove(stream)?.let(::drain)
            RESET -> closeAll()
        }
    }

    private fun open(stream: Int, port: Int) {
        val socket = try {
            if (port !in allowedPorts) throw IllegalArgumentException("port $port isn't one of ours")
            connect(port)
        } catch (e: Exception) {
            send(CLOSE, stream, END, 0, 0)
            return
        }
        val conn = Conn(socket)
        conns.put(stream, conn)?.close()
        // Data from the computer is written by a thread of its own, so a slow server can't hold up the pings
        thread(name = "accessory-in-$stream", isDaemon = true) {
            try {
                val o = socket.getOutputStream()
                while (true) o.write(conn.next() ?: break)
                socket.shutdownOutput()
            } catch (_: Exception) {
                end(stream, conn, tellComputer = true)
            }
        }
        thread(name = "accessory-out-$stream", isDaemon = true) {
            try {
                val buf = ByteArray(MAX_PAYLOAD)
                val i = socket.getInputStream()
                while (true) {
                    val n = i.read(buf)
                    if (n < 0) break
                    send(DATA, stream, buf, 0, n)
                }
            } catch (_: Exception) {
            }
            end(stream, conn, tellComputer = true)
            runCatching { socket.close() }
            conn.finished.countDown()
        }
    }

    private fun drain(conn: Conn) {
        draining.add(conn)
        conn.close(drain = true)
        // A server that stopped reading would hold the writer in its write for good
        thread(name = "accessory-drain", isDaemon = true) {
            conn.finished.await(drainMs, TimeUnit.MILLISECONDS)
            conn.close()
            draining.remove(conn)
        }
    }

    // The connection is over: the computer hears of it unless it ended it
    private fun end(stream: Int, conn: Conn, tellComputer: Boolean) {
        // Not one that has since taken the same number
        if (!conns.remove(stream, conn)) return
        conn.close()
        if (tellComputer) runCatching { send(CLOSE, stream, END, 0, 0) }
    }

    private fun closeAll() {
        for (stream in conns.keys.toList()) {
            conns.remove(stream)?.close()
        }
        for (conn in draining) conn.close()
    }
}
