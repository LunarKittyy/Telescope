package com.telescope

import java.net.DatagramPacket
import java.net.DatagramSocket
import java.net.InetSocketAddress
import java.net.Socket
import java.nio.ByteBuffer

// Someone taking the microphone: MjpegServer starts it with the first one and stops it with the last.
interface AudioListener {
    val socket: Socket
    /** When it last showed it's still there. */
    val lastWriteAtMs: Long
    /** From the recording thread: a numbered chunk, never blocking it. */
    fun offer(chunk: ByteArray)
    /** Blocks until the computer goes. */
    fun stream()
    fun close()
}

/**
 * One computer taking the microphone over UDP (/v1/audio.udp), sealed like the video's datagrams. Each datagram is one numbered chunk.
 * The computer asks again for what it missed, and has everything sent twice while the link loses a lot. Its HTTPS request stays open as the session.
 */
class UdpAudioClient(
    override val socket: Socket,
    @Volatile private var peer: InetSocketAddress,
    private val stillAuthorized: () -> Boolean = { true },
    private val feedbackTimeoutMs: Long = UdpVideoClient.FEEDBACK_TIMEOUT_MS,
    network: UdpNetwork = UdpNetwork { emptyList() },
) : AudioListener {
    private val key = UdpSeal.newKey()
    private val out = UdpSeal(key, UdpWire.TO_DESKTOP)
    private val back = UdpSeal(key, UdpWire.TO_PHONE)
    private val udp = DatagramSocket().apply { runCatching { trafficClass = AudioStream.VOICE }; network.bind(this, peer.address, socket.localAddress) }
    private val queue = PcmClientQueue()
    @Volatile private var closed = false
    @Volatile private var twice = false
    private val sent = object : LinkedHashMap<Int, ByteArray>() {
        override fun removeEldestEntry(eldest: MutableMap.MutableEntry<Int, ByteArray>) = size > KEEP
    }
    @Volatile override var lastWriteAtMs = nowMs()
        private set

    private fun nowMs(): Long = IntervalClock.nowMs()

    override fun offer(chunk: ByteArray) = queue.offer(chunk)

    override fun stream() {
        val threads = listOf(Thread({ sendLoop() }, "udp-audio-send"), Thread({ feedbackLoop() }, "udp-audio-feedback"))
        try {
            val stream = socket.getOutputStream()
            val hello = """{"key":"${java.util.Base64.getEncoder().encodeToString(key)}","port":${udp.localPort}}"""
            stream.write(("HTTP/1.1 200 OK\r\nContent-Type: application/x-telescope-udp\r\nCache-Control: no-store\r\n\r\n$hello\n").toByteArray())
            stream.flush()
            threads.forEach { it.start() }
            while (!closed && stillAuthorized() && nowMs() - lastWriteAtMs < feedbackTimeoutMs) {
                Thread.sleep(minOf(UdpVideoClient.KEEPALIVE_MS, feedbackTimeoutMs))
                stream.write('\n'.code)  // a computer that went away shows up as a failed write
                stream.flush()
            }
        } catch (_: Exception) {
        } finally {
            close()
            threads.forEach { it.interrupt() }
        }
    }

    private fun sendLoop() {
        var number = 0
        try {
            while (!closed) {
                val chunk = queue.poll(QUIET_MS)
                if (chunk == null) {
                    send(AudioStream.numbered(number, ByteArray(0)))  // no sound right now, but the phone is there
                    continue
                }
                number = AudioStream.numberOf(chunk)
                val earlier = synchronized(sent) { sent[number] = chunk; sent[number - COPY_AFTER] }
                send(chunk)
                if (twice && earlier != null) send(earlier)  // later than the first time, so one bad moment doesn't lose both
            }
        } catch (_: InterruptedException) {}
    }

    private fun feedbackLoop() {
        val buf = ByteArray(2048)
        val packet = DatagramPacket(buf, buf.size)
        try {
            while (!closed) {
                packet.length = buf.size
                udp.receive(packet)
                val from = packet.socketAddress as? InetSocketAddress ?: continue
                if (from.address != peer.address) continue
                val plain = back.open(buf, packet.length) ?: continue
                lastWriteAtMs = nowMs()
                peer = from  // the computer's port as its router sees it
                handle(plain)
            }
        } catch (_: Exception) {}
    }

    private fun handle(plain: ByteArray) {
        when (plain.firstOrNull()) {
            UdpWire.HELLO -> twice = plain.size > 1 && plain[1] == 1.toByte()
            UdpWire.NACK -> {
                val asked = ByteBuffer.wrap(plain, 1, plain.size - 1)
                repeat(minOf(asked.remaining() / AudioStream.NUMBER_BYTES, KEEP)) { synchronized(sent) { sent[asked.int] }?.let { send(it) } }
            }
        }
    }

    private fun send(plain: ByteArray) {
        val datagram = out.seal(plain)
        try { udp.send(DatagramPacket(datagram, datagram.size, peer)) } catch (_: Exception) {}
    }

    override fun close() {
        closed = true
        try { udp.close() } catch (_: Exception) {}
        try { socket.close() } catch (_: Exception) {}
    }

    companion object {
        const val KEEP = 50        // chunks (half a second) kept to be sent again: the computer asks for 250 ms at most
        const val COPY_AFTER = 2   // chunks between the two times one is sent
        const val QUIET_MS = 500L
    }
}
