package com.telescope

import kotlinx.serialization.json.Json
import org.junit.jupiter.api.Assertions.assertArrayEquals
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertFalse
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test
import java.io.ByteArrayOutputStream
import java.net.ServerSocket
import java.net.Socket
import java.nio.charset.StandardCharsets
import java.util.concurrent.atomic.AtomicReference

class MjpegServerTest {

    private data class Response(val status: Int, val headers: String, val body: ByteArray)

    private fun actualPort(server: MjpegServer): Int {
        val field = MjpegServer::class.java.getDeclaredField("serverSocket")
        field.isAccessible = true
        return (field.get(server) as ServerSocket).localPort
    }

    private fun request(port: Int, raw: String): Response {
        Socket("127.0.0.1", port).use { socket ->
            socket.soTimeout = 2_000
            socket.getOutputStream().apply {
                write(raw.toByteArray(StandardCharsets.ISO_8859_1))
                flush()
            }
            val bytes = socket.getInputStream().readBytes()
            val marker = "\r\n\r\n".toByteArray(StandardCharsets.ISO_8859_1)
            val split = bytes.indexOfSubArray(marker)
            val headers = bytes.copyOfRange(0, split).toString(StandardCharsets.ISO_8859_1)
            val body = bytes.copyOfRange(split + marker.size, bytes.size)
            val status = headers.lineSequence().first().split(" ")[1].toInt()
            return Response(status, headers, body)
        }
    }

    private fun ByteArray.indexOfSubArray(needle: ByteArray): Int {
        for (i in 0..size - needle.size) {
            if (needle.indices.all { j -> this[i + j] == needle[j] }) return i
        }
        error("HTTP header terminator not found")
    }

    private fun authGet(port: Int, path: String, token: String?): Response {
        val authLine = if (token != null) "Authorization: Bearer $token\r\n" else ""
        return request(port, "GET $path HTTP/1.1\r\n$authLine\r\n")
    }

    private fun authPost(port: Int, path: String, token: String?, jsonBody: String): Response {
        val bodyBytes = jsonBody.toByteArray(StandardCharsets.UTF_8)
        val authLine = if (token != null) "Authorization: Bearer $token\r\n" else ""
        val raw = "POST $path HTTP/1.1\r\n" +
            authLine +
            "Content-Type: application/json\r\n" +
            "Content-Length: ${bodyBytes.size}\r\n\r\n" +
            jsonBody
        return request(port, raw)
    }

    @Test
    fun `local only blocks non-USB peers and closes active Wi-Fi viewers`() {
        var local = true
        val server = MjpegServer(0, { "{}" }, { "{}" }, "127.0.0.1", tokens = { listOf("t") },
            localOnly = { local }, isUsbPeer = { false })
        server.start()
        try {
            val port = actualPort(server)
            val closed = Socket("127.0.0.1", port).use { socket ->
                socket.soTimeout = 2_000
                socket.getOutputStream().write("GET /v1/state HTTP/1.1\r\nAuthorization: Bearer t\r\n\r\n".toByteArray())
                socket.getInputStream().readBytes().isEmpty()
            }
            assertTrue(closed, "non-USB dropped when localOnly is on")
            local = false
            assertEquals(200, authGet(port, "/v1/state", "t").status, "non-USB allowed when localOnly is off")

            Socket("127.0.0.1", port).use { socket ->
                socket.soTimeout = 3_000
                socket.getOutputStream().write("GET /v1/video HTTP/1.1\r\nAuthorization: Bearer t\r\n\r\n".toByteArray())
                val input = socket.getInputStream()
                assertTrue(input.read() >= 0, "viewer starts receiving")
                local = true
                server.closeNonUsbViewers()
                val end = System.currentTimeMillis() + 3_000
                var viewerClosed = false
                while (!viewerClosed && System.currentTimeMillis() < end) {
                    viewerClosed = try { input.read() < 0 } catch (_: java.net.SocketTimeoutException) { false } catch (_: java.io.IOException) { true }
                }
                assertTrue(viewerClosed, "existing Wi-Fi viewer closed when localOnly turns on")
            }
        } finally {
            server.stop()
        }
    }

    @Test
    fun `v1 state endpoint returns UTF-8 JSON with length and no CORS header when authorized`() {
        val body = "{\"camera\":\"télé\"}"
        val server = MjpegServer(0, { body }, { "{}" }, "127.0.0.1", tokens = { listOf("secret-token") })
        server.start()
        try {
            val response = authGet(actualPort(server), "/v1/state", "secret-token")
            assertEquals(200, response.status)
            assertEquals(body, response.body.toString(StandardCharsets.UTF_8))
            assertTrue(response.headers.contains("Content-Type: application/json"))
            assertTrue(response.headers.contains("Content-Length: ${body.toByteArray().size}"))
            assertTrue(!response.headers.contains("Access-Control-Allow-Origin"))
        } finally {
            server.stop()
        }
    }

    @Test
    fun `protected endpoints reject missing, wrong, and unpaired tokens with 401`() {
        val paired = MjpegServer(0, { "{}" }, { "{}" }, "127.0.0.1", tokens = { listOf("secret-token") })
        val unpaired = MjpegServer(0, { "{}" }, { "{}" }, "127.0.0.1", tokens = { emptyList() })
        paired.start()
        unpaired.start()
        try {
            val pPort = actualPort(paired)
            val uPort = actualPort(unpaired)
            val cases = listOf(
                Triple("missing auth on /v1/state", pPort, "/v1/state" to null),
                Triple("wrong token on /v1/state", pPort, "/v1/state" to "wrong-token"),
                Triple("no token paired on /v1/state", uPort, "/v1/state" to "anything"),
                Triple("missing auth on /v1/video", pPort, "/v1/video" to null),
                Triple("missing auth on /v1/video.h264", pPort, "/v1/video.h264" to null),
            )
            for ((label, port, req) in cases) {
                assertEquals(401, authGet(port, req.first, req.second).status, label)
            }
        } finally {
            paired.stop()
            unpaired.stop()
        }
    }

    @Test
    fun `v1 control endpoint decodes JSON bodies including long notes`() {
        val received = AtomicReference<Map<String, String>>()
        val server = MjpegServer(
            0,
            { "{}" },
            { params -> received.set(params); "{\"ok\":true}" },
            "127.0.0.1",
            tokens = { listOf("secret-token") },
        )
        server.start()
        try {
            val port = actualPort(server)
            val response = authPost(port, "/v1/control", "secret-token", "{\"action\":\"camera\",\"id\":\"wide angle\"}")
            assertEquals(200, response.status, "camera control")
            assertEquals(mapOf("action" to "camera", "id" to "wide angle"), received.get(), "decoded params")

            val text = "Say hello to everyone. ".repeat(1_000)  // about 23 KB, past the 4 KB other bodies get
            val body = "{\"action\":\"notes\",\"text\":\"$text\"}"
            assertEquals(200, authPost(port, "/v1/control", "secret-token", body).status, "long notes control")
            assertEquals(text, received.get()["text"], "long notes text")
        } finally {
            server.stop()
        }
    }

    @Test
    fun `malformed control bodies, wrong methods, unknown or legacy routes, and oversized requests are rejected`() {
        var called = false
        val server = MjpegServer(0, { "{}" }, { called = true; "{}" }, "127.0.0.1", tokens = { listOf("secret-token") })
        server.start()
        try {
            val port = actualPort(server)
            val cases = listOf(
                Triple("malformed JSON body", 400) { authPost(port, "/v1/control", "secret-token", "not json") },
                Triple("GET on /v1/control", 405) { authGet(port, "/v1/control", "secret-token") },
                Triple("non-JSON content type", 400) {
                    request(port, "POST /v1/control HTTP/1.1\r\nAuthorization: Bearer secret-token\r\nContent-Type: text/plain\r\nContent-Length: 2\r\n\r\n{}")
                },
                Triple("POST on /v1/state", 405) {
                    request(port, "POST /v1/state HTTP/1.1\r\nAuthorization: Bearer secret-token\r\nContent-Type: application/json\r\nContent-Length: 0\r\n\r\n")
                },
                Triple("POST on /v1/video", 405) {
                    request(port, "POST /v1/video HTTP/1.1\r\nAuthorization: Bearer secret-token\r\n\r\n")
                },
                Triple("missing content-length", 400) {
                    request(port, "POST /v1/control HTTP/1.1\r\nAuthorization: Bearer secret-token\r\n\r\n{}")
                },
                Triple("oversized control body", 413) {
                    request(port, "POST /v1/control HTTP/1.1\r\nAuthorization: Bearer secret-token\r\nContent-Type: application/json\r\nContent-Length: ${HttpWire.MAX_CONTROL_BODY_BYTES + 1}\r\n\r\n")
                },
                Triple("legacy /cameras", 404) { authGet(port, "/cameras", "secret-token") },
                Triple("legacy /video", 404) { authGet(port, "/video", "secret-token") },
                Triple("legacy /control", 404) { authGet(port, "/control", "secret-token") },
                Triple("unknown /missing", 404) { authGet(port, "/missing", "secret-token") },
                Triple("unsupported PUT method", 400) { request(port, "PUT /v1/state HTTP/1.1\r\n\r\n") },
                Triple("oversized headers", 431) { request(port, "GET /v1/state HTTP/1.1\r\nX-Fill: ${"x".repeat(17 * 1024)}\r\n\r\n") },
            )
            for ((label, expected, run) in cases) {
                assertEquals(expected, run().status, label)
            }
            assertFalse(called, "control handler must not run on rejected requests")
        } finally {
            server.stop()
        }
    }

    @Test
    fun `video endpoint streams a queued JPEG frame when authorized`() {
        val server = MjpegServer(0, { "{}" }, { "{}" }, "127.0.0.1", tokens = { listOf("secret-token") })
        server.start()
        try {
            Socket("127.0.0.1", actualPort(server)).use { socket ->
                socket.soTimeout = 2_000
                socket.getOutputStream().apply {
                    write("GET /v1/video HTTP/1.1\r\nAuthorization: Bearer secret-token\r\n\r\n".toByteArray())
                    flush()
                }
                val input = socket.getInputStream()
                val header = readUntil(input, "\r\n\r\n".toByteArray())
                assertTrue(header.toString(StandardCharsets.ISO_8859_1)
                    .contains("multipart/x-mixed-replace"))

                val jpeg = byteArrayOf(1, 2, 3, 4)
                server.sendFrame(jpeg)
                val partHeader = readUntil(input, "\r\n\r\n".toByteArray())
                assertTrue(partHeader.toString(StandardCharsets.ISO_8859_1)
                    .contains("Content-Length: ${jpeg.size}"))
                val received = input.readNBytes(jpeg.size)
                assertArrayEquals(jpeg, received)
            }
        } finally {
            server.stop()
        }
    }

    @Test
    fun `viewer active tracking, explicit close, and idle timeout free slots`() {
        val server = MjpegServer(0, { "{}" }, { "{}" }, "127.0.0.1", tokens = { listOf("secret-token") })
        server.start()
        try {
            assertFalse(server.hasActiveViewer(), "no viewer initially")
            Socket("127.0.0.1", actualPort(server)).use { socket ->
                socket.soTimeout = 2_000
                socket.getOutputStream().apply {
                    write("GET /v1/video HTTP/1.1\r\nAuthorization: Bearer secret-token\r\n\r\n".toByteArray())
                    flush()
                }
                val input = socket.getInputStream()
                readUntil(input, "\r\n\r\n".toByteArray())
                assertTrue(server.hasActiveViewer(), "viewer active after headers")
                val later = PhoneStats.monotonicMs() + MjpegServer.VIEWER_STALE_MS + 1_000
                assertFalse(server.hasActiveViewer(later), "stale viewer no longer active")
                server.closeMjpegClients()
                assertEquals(-1, input.read(), "explicit close ends stream")
                assertFalse(server.hasActiveViewer(), "slot freed after close")
            }
        } finally {
            server.stop()
        }

        val idleServer = MjpegServer(0, { "{}" }, { "{}" }, "127.0.0.1", tokens = { listOf("secret-token") },
            viewerGiveUpMs = 200)
        idleServer.start()
        try {
            Socket("127.0.0.1", actualPort(idleServer)).use { socket ->
                socket.soTimeout = 3_000
                socket.getOutputStream().write("GET /v1/video.h264 HTTP/1.1\r\nAuthorization: Bearer secret-token\r\n\r\n"
                    .toByteArray(StandardCharsets.ISO_8859_1))
                val input = socket.getInputStream()
                readUntil(input, "\r\n\r\n".toByteArray())
                assertEquals(-1, input.read(), "viewer with no frames dropped")
            }
        } finally {
            idleServer.stop()
        }
    }

    @Test
    fun `a viewer stuck in a blocked write is dropped while frames keep flowing`() {
        val server = MjpegServer(0, { "{}" }, { "{}" }, "127.0.0.1", tokens = { listOf("secret-token") },
            viewerGiveUpMs = 300)
        server.start()
        val sending = java.util.concurrent.atomic.AtomicBoolean(true)
        val frame = ByteArray(256 * 1024)
        val sender = Thread { while (sending.get()) { server.sendFrame(frame); Thread.sleep(20) } }
        try {
            Socket().use { socket ->
                socket.receiveBufferSize = 4096
                socket.connect(java.net.InetSocketAddress("127.0.0.1", actualPort(server)))
                socket.getOutputStream().write("GET /v1/video HTTP/1.1\r\nAuthorization: Bearer secret-token\r\n\r\n"
                    .toByteArray(StandardCharsets.ISO_8859_1))
                sender.start()
                Thread.sleep(1_500)  // not reading: the phone's write blocks, as on a link that died without a FIN
                socket.soTimeout = 3_000
                val input = socket.getInputStream()
                val buf = ByteArray(64 * 1024)
                val deadline = System.currentTimeMillis() + 3_000
                var ended = false
                while (!ended && System.currentTimeMillis() < deadline) {
                    ended = try { input.read(buf) < 0 } catch (_: java.io.IOException) { true }
                }
                assertTrue(ended, "the stalled viewer should have been closed")
            }
        } finally {
            sending.set(false)
            sender.join(2_000)
            server.stop()
        }
    }

    @Test
    fun `trickled plain and TLS requests are cut off at the request deadline`() {
        val plainServer = MjpegServer(0, { "{}" }, { "{}" }, "127.0.0.1", tokens = { listOf("t") }, requestDeadlineMs = 300)
        plainServer.start()
        try {
            Socket("127.0.0.1", actualPort(plainServer)).use { socket ->
                socket.soTimeout = 3_000
                val out = socket.getOutputStream()
                val started = System.currentTimeMillis()
                val closed = runCatching {
                    repeat(60) { out.write('a'.code); out.flush(); Thread.sleep(50) }
                }.isFailure || socket.getInputStream().read() == -1
                assertTrue(closed, "plain trickled request closed")
                assertTrue(System.currentTimeMillis() - started < 3_500, "plain trickle deadline")
            }
        } finally {
            plainServer.stop()
        }

        val identity = TlsIdentity.generate()
        val tlsServer = MjpegServer(0, { "{}" }, { "{}" }, "127.0.0.1", tokens = { listOf("t") },
            requestDeadlineMs = 300, socketFactory = identity.serverSocketFactory())
        tlsServer.start()
        try {
            Socket("127.0.0.1", actualPort(tlsServer)).use { socket ->
                socket.soTimeout = 3_000
                val out = socket.getOutputStream()
                // A TLS record header promising 16 KB, then the rest far too slowly.
                out.write(byteArrayOf(0x16, 0x03, 0x01, 0x40, 0x00))
                out.flush()
                val started = System.currentTimeMillis()
                var closed = false
                while (System.currentTimeMillis() - started < 3_000) {
                    try {
                        out.write(0)
                        out.flush()
                    } catch (_: Exception) { closed = true; break }
                    Thread.sleep(100)
                }
                assertTrue(closed, "TLS trickled handshake closed")
            }
        } finally {
            tlsServer.stop()
        }
    }

    @Test
    fun `idleForMs tracks authorized traffic on its injected clock and ignores unauthorized requests`() {
        val realClock = MjpegServer(0, { "{}" }, { "{}" }, "127.0.0.1", tokens = { listOf("secret-token") })
        realClock.start()
        try {
            Thread.sleep(60)
            assertTrue(realClock.idleForMs() >= 60, "grows while idle")
            authGet(actualPort(realClock), "/v1/state", "wrong-token")
            assertTrue(realClock.idleForMs() >= 60, "unauthorized request does not reset idleForMs")
            authGet(actualPort(realClock), "/v1/state", "secret-token")
            assertTrue(realClock.idleForMs() < 60, "authorized request resets idleForMs")
        } finally {
            realClock.stop()
        }

        var now = 1_000L
        val injected = MjpegServer(0, { "{}" }, { "{}" }, "127.0.0.1", tokens = { listOf("secret-token") }, clock = { now })
        injected.start()
        try {
            now += 30_000
            assertEquals(30_000L, injected.idleForMs(), "uses injected clock")
            authGet(actualPort(injected), "/v1/state", "secret-token")
            assertEquals(0L, injected.idleForMs(), "resets on injected clock")
        } finally {
            injected.stop()
        }
    }

    private fun readUntil(input: java.io.InputStream, marker: ByteArray): ByteArray {
        val out = ByteArrayOutputStream()
        while (true) {
            val next = input.read()
            if (next < 0) error("stream ended before marker")
            out.write(next)
            val bytes = out.toByteArray()
            if (bytes.size >= marker.size &&
                bytes.copyOfRange(bytes.size - marker.size, bytes.size).contentEquals(marker)) {
                return bytes
            }
        }
    }

    @Test
    fun `h264 route picks the codec, asks for a keyframe and streams config then packets`() {
        val codecs = java.util.concurrent.CopyOnWriteArrayList<String>()
        val keyRequests = java.util.concurrent.atomic.AtomicInteger()
        val server = MjpegServer(0, { "{}" }, { "{}" }, "127.0.0.1", tokens = { listOf("t") },
            onVideoClient = { codec, _, _ -> codecs.add(codec) }, requestKeyFrame = { keyRequests.incrementAndGet() })
        server.start()
        try {
            server.sendH264(byteArrayOf(0, 0, 0, 1, 0x67), key = false, config = true)
            Socket("127.0.0.1", actualPort(server)).use { socket ->
                socket.soTimeout = 2_000
                socket.getOutputStream().write("GET /v1/video.h264 HTTP/1.1\r\nAuthorization: Bearer t\r\n\r\n"
                    .toByteArray(StandardCharsets.ISO_8859_1))
                val input = socket.getInputStream()
                val head = StringBuilder()
                while (!head.endsWith("\r\n\r\n")) head.append(input.read().toChar())
                assertTrue(head.startsWith("HTTP/1.1 200"))
                assertTrue(head.contains("Content-Type: video/h264"))
                val deadline = System.currentTimeMillis() + 2_000
                while (codecs.isEmpty() && System.currentTimeMillis() < deadline) Thread.sleep(10)
                assertEquals(listOf(H264Stream.CODEC_H264), codecs.toList())
                assertTrue(keyRequests.get() >= 1)
                server.sendH264(byteArrayOf(9) + H264Stream.AUD, key = false, config = false)  // dropped: not a keyframe
                server.sendH264(byteArrayOf(0, 0, 0, 1, 0x65) + H264Stream.AUD, key = true, config = false)
                val want = byteArrayOf(0, 0, 0, 1, 0x67, 0, 0, 0, 1, 0x65) + H264Stream.AUD
                val got = ByteArray(want.size)
                var n = 0
                while (n < got.size) n += input.read(got, n, got.size - n)
                assertArrayEquals(want, got)
            }
        } finally {
            server.stop()
        }
    }

    @Test
    fun `audio route refuses with the reason when the mic can't start and ignores requests finishing after stop`() {
        val refusing = MjpegServer(0, { "{}" }, { "{}" }, "127.0.0.1", tokens = { listOf("t") },
            startAudio = { MicProblem.PERMISSION })
        refusing.start()
        try {
            val response = authGet(actualPort(refusing), "/v1/audio", "t")
            assertEquals(403, response.status, "mic permission refusal status")
            val body = response.body.toString(StandardCharsets.UTF_8)
            assertTrue(body.contains("Allow the microphone"), "mic refusal message")
            assertTrue(body.contains("\"code\":\"mic_permission\""), "mic refusal code")
        } finally {
            refusing.stop()
        }

        val started = java.util.concurrent.atomic.AtomicInteger()
        val stopping = MjpegServer(0, { "{}" }, { "{}" }, "127.0.0.1", tokens = { listOf("t") },
            startAudio = { started.incrementAndGet(); null })
        stopping.start()
        Socket("127.0.0.1", actualPort(stopping)).use { socket ->
            socket.soTimeout = 2_000
            val out = socket.getOutputStream()
            out.write("GET /v1/audio HTTP/1.1\r\n".toByteArray(StandardCharsets.ISO_8859_1))
            out.flush()
            Thread.sleep(100)
            stopping.stop()
            out.write("Authorization: Bearer t\r\n\r\n".toByteArray(StandardCharsets.ISO_8859_1))
            out.flush()
            try { socket.getInputStream().readBytes() } catch (_: Exception) {}
        }
        assertEquals(0, started.get(), "mic must not start after stop")
    }

    @Test
    fun `audio route streams pcm while listened to and stops the mic after`() {
        val starts = java.util.concurrent.atomic.AtomicInteger()
        val stops = java.util.concurrent.atomic.AtomicInteger()
        val server = MjpegServer(0, { "{}" }, { "{}" }, "127.0.0.1", tokens = { listOf("t") },
            startAudio = { starts.incrementAndGet(); null }, stopAudio = { stops.incrementAndGet() })
        server.start()
        try {
            Socket("127.0.0.1", actualPort(server)).use { socket ->
                socket.soTimeout = 2_000
                socket.getOutputStream().write("GET /v1/audio HTTP/1.1\r\nAuthorization: Bearer t\r\n\r\n"
                    .toByteArray(StandardCharsets.ISO_8859_1))
                val input = socket.getInputStream()
                val head = StringBuilder()
                while (!head.endsWith("\r\n\r\n")) head.append(input.read().toChar())
                assertTrue(head.contains("Content-Type: ${AudioStream.CONTENT_TYPE}"))
                assertEquals(1, starts.get())
                server.sendAudio(byteArrayOf(1, 2, 3, 4))
                val got = ByteArray(4)
                var n = 0
                while (n < 4) n += input.read(got, n, 4 - n)
                assertArrayEquals(byteArrayOf(1, 2, 3, 4), got)
                // With the camera off the mic is the whole stream: a listener keeps the idle watchdog away.
                assertTrue(server.hasActiveViewer())
                assertFalse(server.hasActiveViewer(PhoneStats.monotonicMs() + MjpegServer.VIEWER_STALE_MS + 1_000))
            }
            val deadline = System.currentTimeMillis() + 5_000
            while (stops.get() == 0 && System.currentTimeMillis() < deadline) {
                server.sendAudio(byteArrayOf(0))  // the write to the closed socket ends the listener
                Thread.sleep(20)
            }
            assertEquals(1, stops.get())
        } finally {
            server.stop()
        }
    }

    @Test
    fun `a stopped server's audio listener ending doesn't stop the mic`() {
        val stops = java.util.concurrent.atomic.AtomicInteger()
        val server = MjpegServer(0, { "{}" }, { "{}" }, "127.0.0.1", tokens = { listOf("t") },
            startAudio = { null }, stopAudio = { stops.incrementAndGet() }, viewerGiveUpMs = 200)
        server.start()
        val socket = Socket("127.0.0.1", actualPort(server))
        try {
            socket.soTimeout = 2_000
            socket.getOutputStream().write("GET /v1/audio HTTP/1.1\r\nAuthorization: Bearer t\r\n\r\n"
                .toByteArray(StandardCharsets.ISO_8859_1))
            val input = socket.getInputStream()
            val head = StringBuilder()
            while (!head.endsWith("\r\n\r\n")) head.append(input.read().toChar())
            server.stop()
            // The listener's worker ends once the stop closes it; the mic by then belongs to the next stream
            assertTrue(try { input.read() < 0 } catch (_: java.io.IOException) { true })
            Thread.sleep(800)
            assertEquals(0, stops.get())
        } finally {
            socket.close()
            server.stop()
        }
    }

    // A feed that counts what's started and hands out a new reading of each kind on every latest()
    private class FakeFeed(private val has: List<String>, private val width: Int = 1) : SensorFeed {
        val running = java.util.concurrent.ConcurrentHashMap<String, Int>()
        private var seq = 0L
        override fun available() = has
        override fun start(kinds: Set<String>): SensorHandle {
            val started = kinds.intersect(has.toSet())
            started.forEach { running.merge(it, 1, Int::plus) }
            return SensorHandle(started, 0)
        }
        override fun stop(handle: SensorHandle) {
            handle.kinds.forEach { k -> running.computeIfPresent(k) { _, n -> if (n > 1) n - 1 else null } }
        }
        @Synchronized override fun latest(): Map<String, SensorValue> {
            seq++
            return running.keys.associateWith { if (it == SensorKinds.ORIENTATION) SensorValue(seq, floatArrayOf(1.5f, -2f), "0")
                                                 else SensorValue(seq, FloatArray(width) { seq.toFloat() }) }
        }
    }

    private fun openSensors(port: Int, query: String, token: String = "t"): Socket = Socket("127.0.0.1", port).apply {
        soTimeout = 3_000
        getOutputStream().write("GET /v1/sensors$query HTTP/1.1\r\nAuthorization: Bearer $token\r\n\r\n"
            .toByteArray(StandardCharsets.ISO_8859_1))
    }

    @Test
    fun `sensors and keepalive routes enforce auth, availability, and supported kinds`() {
        val feed = FakeFeed(listOf(SensorKinds.LIGHT))
        val server = MjpegServer(0, { "{}" }, { "{}" }, "127.0.0.1", tokens = { listOf("t") }, sensors = feed)
        val old = MjpegServer(0, { "{}" }, { "{}" }, "127.0.0.1", tokens = { listOf("t") })
        server.start()
        old.start()
        try {
            val port = actualPort(server)
            val oldPort = actualPort(old)
            assertEquals(401, authGet(port, "/v1/sensors", "wrong").status, "sensors wrong token")
            assertEquals(404, authGet(oldPort, "/v1/sensors", "t").status, "sensors missing feed")
            val none = authGet(port, "/v1/sensors?kinds=gyroscope", "t")
            assertEquals(409, none.status, "sensors unsupported kind")
            assertTrue(none.body.toString(StandardCharsets.UTF_8).contains("\"code\":\"sensors_none\""), "sensors_none code")
            assertTrue(feed.running.isEmpty(), "no sensor started on 409")
            assertEquals(200, authGet(port, "/v1/sensors/alive", "t").status, "keepalive ok")
            assertEquals(401, authGet(port, "/v1/sensors/alive", "x").status, "keepalive wrong token")
            assertEquals(404, authGet(oldPort, "/v1/sensors/alive", "t").status, "keepalive missing feed")
        } finally {
            server.stop()
            old.stop()
        }
    }

    @Test
    fun `sensors route streams the kinds it has while the computer reads, then lets them go`() {
        val feed = FakeFeed(listOf(SensorKinds.ORIENTATION, SensorKinds.LIGHT, SensorKinds.GRAVITY))
        val server = MjpegServer(0, { "{}" }, { "{}" }, "127.0.0.1", tokens = { listOf("t") }, sensors = feed)
        server.start()
        try {
            val socket = openSensors(actualPort(server), "?kinds=orientation,light,magnetometer")
            val reader = socket.getInputStream().bufferedReader()
            val head = generateSequence { reader.readLine() }.takeWhile { it.isNotEmpty() }.toList()
            assertTrue(head.any { it == "Content-Type: ${SensorWire.CONTENT_TYPE}" })
            val hello = kotlinx.serialization.json.Json.parseToJsonElement(reader.readLine()).toString()
            assertTrue(hello.contains("\"orientation\"") && hello.contains("\"light\"") && !hello.contains("magnetometer"))
            assertEquals(mapOf(SensorKinds.ORIENTATION to 1, SensorKinds.LIGHT to 1), feed.running.toMap())
            val lines = (1..20).map { reader.readLine() }
            assertTrue(lines.all { it.startsWith("{\"t\":") && !it.contains("gravity") })
            assertTrue(lines.all { it.contains("\"orientation\":{\"roll\":1.5,\"pitch\":-2.0,\"camera\":\"0\"}") })
            // Light at most twice a second, against orientation's 30
            assertTrue(lines.count { it.contains("\"light\"") } <= 2)
            socket.close()
            val deadline = System.currentTimeMillis() + 5_000
            while (feed.running.isNotEmpty() && System.currentTimeMillis() < deadline) Thread.sleep(20)
            assertTrue(feed.running.isEmpty(), "the sensors should stop once the computer is gone")
        } finally {
            server.stop()
        }
    }

    @Test
    fun `stopping the server ends a sensor stream and unpairing cuts it off`() {
        val feed = FakeFeed(listOf(SensorKinds.ORIENTATION))
        val paired = AtomicReference(listOf("t", "gone"))
        val server = MjpegServer(0, { "{}" }, { "{}" }, "127.0.0.1", tokens = { paired.get() }, sensors = feed)
        server.start()
        try {
            val kept = openSensors(actualPort(server), "", "t")
            val removed = openSensors(actualPort(server), "", "gone")
            val keptReader = kept.getInputStream().bufferedReader()
            val removedReader = removed.getInputStream().bufferedReader()
            repeat(6) { keptReader.readLine(); removedReader.readLine() }
            assertEquals(2, feed.running[SensorKinds.ORIENTATION])
            paired.set(listOf("t"))
            assertTrue(generateSequence { removedReader.readLine() }.count() < 100)  // ends
            server.stop()
            assertTrue(generateSequence { try { keptReader.readLine() } catch (_: java.io.IOException) { null } }.count() < 100)
            val deadline = System.currentTimeMillis() + 5_000
            while (feed.running.isNotEmpty() && System.currentTimeMillis() < deadline) Thread.sleep(20)
            assertTrue(feed.running.isEmpty())
        } finally {
            server.stop()
        }
    }

    @Test
    fun `a computer that sends no keepalive loses its sensors even while every line still fits`() {
        val quiet = FakeFeed(listOf(SensorKinds.LIGHT))
        val server = MjpegServer(0, { "{}" }, { "{}" }, "127.0.0.1", tokens = { listOf("t", "u") }, sensors = quiet,
            sensorAliveMs = 700L)
        server.start()
        try {
            val gone = openSensors(actualPort(server), "", "t")  // never asks anything again, never closes
            val kept = openSensors(actualPort(server), "", "u")
            val pinging = java.util.concurrent.atomic.AtomicBoolean(true)
            val pinger = Thread {
                while (pinging.get()) {
                    runCatching { assertEquals(200, authGet(actualPort(server), "/v1/sensors/alive", "u").status) }
                    Thread.sleep(150)
                }
            }.apply { start() }
            val deadline = System.currentTimeMillis() + 5_000
            while (quiet.running[SensorKinds.LIGHT] != 1 && System.currentTimeMillis() < deadline) Thread.sleep(20)
            Thread.sleep(1_200)  // past the keepalive time
            assertEquals(1, quiet.running[SensorKinds.LIGHT], "only the computer that keeps asking keeps the sensor")
            pinging.set(false)
            pinger.join(2_000)
            val end = System.currentTimeMillis() + 5_000
            while (quiet.running.isNotEmpty() && System.currentTimeMillis() < end) Thread.sleep(20)
            assertTrue(quiet.running.isEmpty())
            gone.close()
            kept.close()
        } finally {
            server.stop()
        }
    }

    @Test
    fun `a computer that stops reading without closing loses its sensors`() {
        // Wide readings fill the socket buffers in moments, like seconds of normal ones would
        val feed = FakeFeed(listOf(SensorKinds.GRAVITY), width = 2_000)
        val server = MjpegServer(0, { "{}" }, { "{}" }, "127.0.0.1", tokens = { listOf("t") }, sensors = feed,
            sensorStallMs = 800L)
        server.start()
        try {
            val socket = Socket()
            socket.receiveBufferSize = 4 * 1024
            socket.connect(java.net.InetSocketAddress("127.0.0.1", actualPort(server)))
            socket.getOutputStream().write("GET /v1/sensors HTTP/1.1\r\nAuthorization: Bearer t\r\n\r\n"
                .toByteArray(StandardCharsets.ISO_8859_1))
            val deadline = System.currentTimeMillis() + 2_000
            while (feed.running.isEmpty() && System.currentTimeMillis() < deadline) Thread.sleep(10)
            assertEquals(1, feed.running[SensorKinds.GRAVITY])
            // Never reads again and never closes, like a laptop that went to sleep
            val gone = System.currentTimeMillis() + 15_000
            while (feed.running.isNotEmpty() && System.currentTimeMillis() < gone) Thread.sleep(50)
            assertTrue(feed.running.isEmpty(), "the sensors should stop once the writes are stuck")
            socket.close()
        } finally {
            server.stop()
        }
    }

    @Test
    fun `removing a computer cuts off the video and mic it was already taking, not another computer's`() {
        val paired = AtomicReference(listOf("removed", "kept"))
        val stops = java.util.concurrent.atomic.AtomicInteger()
        val server = MjpegServer(0, { "{}" }, { "{}" }, "127.0.0.1", tokens = { paired.get() },
            startAudio = { null }, stopAudio = { stops.incrementAndGet() })
        server.start()
        val sending = java.util.concurrent.atomic.AtomicBoolean(true)
        val sender = Thread {
            while (sending.get()) { server.sendFrame(byteArrayOf(1, 2, 3)); server.sendAudio(byteArrayOf(0, 0)); Thread.sleep(20) }
        }
        fun open(path: String, token: String): Socket = Socket("127.0.0.1", actualPort(server)).apply {
            soTimeout = 5_000
            getOutputStream().write("GET $path HTTP/1.1\r\nAuthorization: Bearer $token\r\n\r\n"
                .toByteArray(StandardCharsets.ISO_8859_1))
            readUntil(getInputStream(), "\r\n\r\n".toByteArray())
        }
        fun ends(socket: Socket): Boolean {
            val buf = ByteArray(4096)
            val deadline = System.currentTimeMillis() + 5_000
            while (System.currentTimeMillis() < deadline) {
                if (try { socket.getInputStream().read(buf) < 0 } catch (_: java.io.IOException) { true }) return true
            }
            return false
        }
        try {
            val video = open("/v1/video", "removed")
            val mic = open("/v1/audio", "removed")
            val other = open("/v1/video", "kept")
            sender.start()
            paired.set(listOf("kept"))
            assertTrue(ends(video), "the removed computer's video should end")
            assertTrue(ends(mic), "the removed computer's mic should end")
            val deadline = System.currentTimeMillis() + 2_000
            while (stops.get() == 0 && System.currentTimeMillis() < deadline) Thread.sleep(20)
            assertEquals(1, stops.get())
            other.soTimeout = 1_000
            assertTrue(other.getInputStream().read(ByteArray(64)) > 0)
            listOf(video, mic, other).forEach { it.close() }
        } finally {
            sending.set(false)
            sender.join(2_000)
            server.stop()
        }
    }

    @Test
    fun `strangers holding connections open don't use up the stream slots`() {
        val server = MjpegServer(0, { "{}" }, { "{}" }, "127.0.0.1", tokens = { listOf("t") })
        server.start()
        val port = actualPort(server)
        val idle = (1..PendingLimiter.MAX_PER_ADDRESS + 20).map {
            runCatching {
                Socket().apply { bind(java.net.InetSocketAddress("127.0.0.2", 0)); connect(java.net.InetSocketAddress("127.0.0.1", port)) }
            }.getOrNull()
        }
        try {
            assertEquals(200, authGet(port, "/v1/state", "t").status)
            Socket("127.0.0.1", port).use { socket ->
                socket.soTimeout = 2_000
                socket.getOutputStream().write("GET /v1/video HTTP/1.1\r\nAuthorization: Bearer t\r\n\r\n"
                    .toByteArray(StandardCharsets.ISO_8859_1))
                val head = StringBuilder()
                val input = socket.getInputStream()
                while (!head.endsWith("\r\n\r\n")) head.append(input.read().toChar())
                assertTrue(head.startsWith("HTTP/1.1 200"))
            }
        } finally {
            idle.forEach { it?.close() }
            server.stop()
        }
    }

    @Test
    fun `photo routes parse query params, enforce auth, answer status, and stream a file with its length`() {
        assertEquals("abc", MjpegServer.queryParam("n=2&id=abc", "id"), "query param id")
        assertEquals("2", MjpegServer.queryParam("n=2&id=abc", "n"), "query param n")
        assertEquals(null, MjpegServer.queryParam("idx=1", "id"), "query param missing")

        val file = java.io.File.createTempFile("still", ".dng").apply { writeBytes(ByteArray(100_000) { (it % 251).toByte() }) }
        val posted = AtomicReference<Map<String, String>>()
        val server = MjpegServer(0, { "{}" }, { "{}" }, "127.0.0.1", tokens = { listOf("secret-token") },
            handleStill = { params -> posted.set(params); """{"ok":true,"id":"abc"}""" },
            stillStatus = { id -> if (id == "abc") """{"id":"abc","state":"done"}""" else null },
            stillFile = { id, n -> if (id == "abc" && n == 0) file to "IMG_1.dng" else null })
        server.start()
        try {
            val port = actualPort(server)
            assertEquals(401, authPost(port, "/v1/still", null, "{}").status)
            assertEquals(401, authGet(port, "/v1/still/file?id=abc&n=0", "wrong").status)

            val started = authPost(port, "/v1/still", "secret-token", """{"action":"take","format":"jpeg","count":3}""")
            assertEquals(200, started.status)
            assertEquals(mapOf("action" to "take", "format" to "jpeg", "count" to "3"), posted.get())

            assertEquals("""{"id":"abc","state":"done"}""", authGet(port, "/v1/still?id=abc", "secret-token").body.toString(StandardCharsets.UTF_8))
            assertEquals(404, authGet(port, "/v1/still?id=nope", "secret-token").status)

            val fetched = authGet(port, "/v1/still/file?id=abc&n=0", "secret-token")
            assertEquals(200, fetched.status)
            assertTrue(fetched.headers.contains("Content-Length: 100000"))
            assertTrue(fetched.headers.contains("Content-Type: image/x-adobe-dng"))
            assertTrue(fetched.headers.contains("filename=\"IMG_1.dng\""))
            assertArrayEquals(file.readBytes(), fetched.body)
            assertEquals(404, authGet(port, "/v1/still/file?id=abc&n=1", "secret-token").status)
        } finally {
            server.stop()
            file.delete()
        }
    }

    @Test
    fun `a download nobody reads any more is cut off and frees its slot`() {
        val file = java.io.File.createTempFile("still", ".dng").apply { java.io.RandomAccessFile(this, "rw").use { it.setLength(64L shl 20) } }
        val server = MjpegServer(0, { "{}" }, { "{}" }, "127.0.0.1", tokens = { listOf("t") },
            stillFile = { _, _ -> file to "IMG_1.dng" }, fileTimeoutMs = 400)
        server.start()
        try {
            Socket("127.0.0.1", actualPort(server)).use { socket ->
                socket.receiveBufferSize = 4096
                socket.getOutputStream().write("GET /v1/still/file?id=a&n=0 HTTP/1.1\r\nAuthorization: Bearer t\r\n\r\n".toByteArray())
                Thread.sleep(2_000)  // reading nothing while the phone's writes fill up
                socket.soTimeout = 5_000
                val read = try { socket.getInputStream().readBytes().size.toLong() } catch (_: java.io.IOException) { 0L }
                assertTrue(read < file.length(), "read $read of ${file.length()}")
            }
        } finally {
            server.stop()
            file.delete()
        }
    }

    private fun startDownload(socket: Socket, token: String) {
        socket.receiveBufferSize = 4096
        socket.getOutputStream().write("GET /v1/still/file?id=a&n=0 HTTP/1.1\r\nAuthorization: Bearer $token\r\n\r\n".toByteArray())
    }

    private fun drained(socket: Socket): Long {
        socket.soTimeout = 10_000
        return try { socket.getInputStream().readBytes().size.toLong() } catch (_: java.io.IOException) { 0L }
    }

    @Test
    fun `a download in flight is cut off when its computer is removed or the server stops`() {
        val file = java.io.File.createTempFile("still", ".dng").apply { java.io.RandomAccessFile(this, "rw").use { it.setLength(64L shl 20) } }
        try {
            val tokens = java.util.concurrent.atomic.AtomicReference(listOf("t"))
            val unpairServer = MjpegServer(0, { "{}" }, { "{}" }, "127.0.0.1", tokens = { tokens.get() },
                stillFile = { _, _ -> file to "IMG_1.dng" })
            unpairServer.start()
            try {
                Socket("127.0.0.1", actualPort(unpairServer)).use { socket ->
                    startDownload(socket, "t")
                    Thread.sleep(500)
                    tokens.set(emptyList())
                    val read = drained(socket)
                    assertTrue(read < file.length(), "unpair cut-off: read $read of ${file.length()}")
                }
            } finally {
                unpairServer.stop()
            }

            val stopServer = MjpegServer(0, { "{}" }, { "{}" }, "127.0.0.1", tokens = { listOf("t") },
                stillFile = { _, _ -> file to "IMG_1.dng" })
            stopServer.start()
            try {
                Socket("127.0.0.1", actualPort(stopServer)).use { socket ->
                    startDownload(socket, "t")
                    Thread.sleep(500)
                    stopServer.stop()
                    val read = drained(socket)
                    assertTrue(read < file.length(), "server stop cut-off: read $read of ${file.length()}")
                }
            } finally {
                stopServer.stop()
            }
        } finally {
            file.delete()
        }
    }

    @Test
    fun `v1 changes requires auth and GET, answers on rev or orientation change, and answers at timeout`() {
        // Every read of the clock is a step of a poll inside waitForChanges: two means it holds the control lock until it waits
        val clockReads = java.util.concurrent.atomic.AtomicInteger()
        val controls = PhoneControls(FakeTarget(listOf(TestCameras.backFull), TestCameras.backFull),
            clock = { clockReads.incrementAndGet(); System.nanoTime() / 1_000_000L })
        val server = MjpegServer(
            0, { "{}" }, { "{}" }, "127.0.0.1", tokens = { listOf("t") },
            handleChanges = { query, _, stillAllowed ->
                controls.waitForChanges(query, timeoutMs = 200L, stillAllowed = stillAllowed)
                    ?.let { Json.encodeToString(ChangesResult.serializer(), it) }
            },
        )
        val noChanges = MjpegServer(0, { "{}" }, { "{}" }, "127.0.0.1", tokens = { listOf("t") })
        server.start()
        noChanges.start()
        try {
            val port = actualPort(server)
            assertEquals(401, authGet(port, "/v1/changes?revs=0,0,0,0,0", null).status)
            assertEquals(405, authPost(port, "/v1/changes", "t", "{}").status)
            assertEquals(404, authGet(actualPort(noChanges), "/v1/changes", "t").status)

            // Nothing changes: the answer comes at the timeout with the same values
            controls.setOrientation(0)
            val startTimeout = System.nanoTime()
            val timedOut = authGet(port, "/v1/changes?revs=0,0,0,0,0&orientation=0", "t")
            assertEquals(200, timedOut.status)
            assertTrue((System.nanoTime() - startTimeout) / 1_000_000L >= 150L)
            val same = timedOut.body.toString(StandardCharsets.UTF_8)
            assertTrue(same.contains("\"exposure\":0") && same.contains("\"orientation\":0"), same)

            // A change mid-hold wakes the poll well before its timeout; a rev, then the orientation
            val changes = listOf<Triple<String, String, (PhoneControls) -> Unit>>(
                Triple("revs=0,0,0,0,0&orientation=0", "\"exposure\":1") { it.apply("ae_comp", mapOf("value" to "1")) },
                Triple("revs=1,0,0,0,0&orientation=0", "\"orientation\":180") { it.setOrientation(180) },
            )
            for ((query, expected, change) in changes) {
                val before = clockReads.get()
                val reply = java.util.concurrent.CompletableFuture.supplyAsync { authGet(port, "/v1/changes?$query", "t") }
                waitUntil { clockReads.get() >= before + 2 }
                change(controls)
                val got = reply.get(2, java.util.concurrent.TimeUnit.SECONDS)
                assertEquals(200, got.status)
                assertTrue(got.body.toString(StandardCharsets.UTF_8).contains(expected), got.body.toString(StandardCharsets.UTF_8))
            }
        } finally {
            server.stop()
            noChanges.stop()
        }
    }

    @Test
    fun `a change poll ends when its client hangs up or the same computer polls again`() {
        val endedAt = java.util.concurrent.ConcurrentHashMap<String, Long>()
        val server = MjpegServer(
            0, { "{}" }, { "{}" }, "127.0.0.1", tokens = { listOf("t") },
            handleChanges = { query, _, stillAllowed ->
                val deadline = System.nanoTime() + 8_000_000_000L
                while (stillAllowed() && System.nanoTime() < deadline) Thread.sleep(10)
                endedAt[MjpegServer.queryParam(query, "n").orEmpty()] = System.nanoTime()
                "{}"
            },
        )
        server.start()
        try {
            val port = actualPort(server)
            val begin = System.nanoTime()
            fun ms(name: String) = (endedAt[name]!! - begin) / 1_000_000L

            // A client that closes its end frees the poll and its slot
            Socket("127.0.0.1", port).use { socket ->
                socket.getOutputStream().apply { write("GET /v1/changes?n=gone HTTP/1.1\r\nAuthorization: Bearer t\r\n\r\n".toByteArray()); flush() }
                Thread.sleep(150)
            }
            waitUntil { endedAt.containsKey("gone") }
            assertTrue(ms("gone") < 3_000L, "took ${ms("gone")} ms")

            // A newer poll from the same computer ends the older one, which still has its client
            Socket("127.0.0.1", port).use { older ->
                older.getOutputStream().apply { write("GET /v1/changes?n=older HTTP/1.1\r\nAuthorization: Bearer t\r\n\r\n".toByteArray()); flush() }
                Thread.sleep(150)
                Thread { try { authGet(port, "/v1/changes?n=newer", "t") } catch (_: Exception) {} }.also { it.isDaemon = true; it.start() }
                waitUntil { endedAt.containsKey("older") }
                assertFalse(endedAt.containsKey("newer"))
            }
        } finally {
            server.stop()
        }
    }

    private fun waitUntil(timeoutMs: Long = 4_000L, condition: () -> Boolean) {
        val end = System.nanoTime() + timeoutMs * 1_000_000L
        while (!condition() && System.nanoTime() < end) Thread.sleep(10)
        assertTrue(condition(), "timed out")
    }

    @Test
    fun `authorized requests on port 8080 report X-Telescope-Version via onAuthenticated`() {
        val seen = java.util.concurrent.CopyOnWriteArrayList<Pair<String, Map<String, String>>>()
        val server = MjpegServer(
            0, { "{}" }, { """{"ok":true}""" }, "127.0.0.1", tokens = { listOf("t") },
            onAuthenticated = { token, headers, _ -> seen += token to headers },
        )
        server.start()
        try {
            val raw = "GET /v1/state HTTP/1.1\r\nAuthorization: Bearer t\r\n" +
                "X-Telescope-Version: 5.2.0\r\nX-Telescope-Presence: 1\r\n\r\n"
            assertEquals(200, request(actualPort(server), raw).status)
            assertEquals(1, seen.size)
            assertEquals("t", seen.single().first)
            assertEquals("5.2.0", seen.single().second["x-telescope-version"])
        } finally {
            server.stop()
        }
    }
}
