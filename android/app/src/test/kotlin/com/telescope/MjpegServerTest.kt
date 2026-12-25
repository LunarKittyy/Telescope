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

    // Its sockets end the way Android ends them, on the first connection after [kill]: accept fails while Java still calls them open
    private class Ending : javax.net.ServerSocketFactory() {
        val kill = java.util.concurrent.atomic.AtomicBoolean()
        val busy = java.util.concurrent.atomic.AtomicInteger()  // how many of the next sockets find the port taken
        override fun createServerSocket() = object : ServerSocket() {
            override fun bind(at: java.net.SocketAddress?, backlog: Int) {
                if (busy.getAndUpdate { maxOf(0, it - 1) } > 0) throw java.net.BindException("in use")
                super.bind(at, backlog)
            }
            override fun accept(): Socket = super.accept().also {
                if (kill.getAndSet(false)) { it.close(); throw java.net.SocketException("Socket closed") }
            }
        }
        override fun createServerSocket(port: Int) = error("unused")
        override fun createServerSocket(port: Int, backlog: Int) = error("unused")
        override fun createServerSocket(port: Int, backlog: Int, address: java.net.InetAddress?) = error("unused")

        fun end(port: Int) {
            kill.set(true)
            Socket("127.0.0.1", port).use { it.soTimeout = 2_000; runCatching { it.getInputStream().read() } }
        }
    }

    @Test
    fun `a video port that Android ended answers again and the open streams carry on`() {
        val sockets = Ending()
        val server = MjpegServer(0, { "{}" }, { "{}" }, "127.0.0.1", tokens = { listOf("t") }, socketFactory = sockets)
        server.start()
        try {
            val port = actualPort(server)
            Socket("127.0.0.1", port).use { viewer ->
                viewer.soTimeout = 5_000
                viewer.getOutputStream().write("GET /v1/video HTTP/1.1\r\nAuthorization: Bearer t\r\n\r\n".toByteArray())
                val stream = viewer.getInputStream().buffered()
                while (!server.wantsJpeg()) Thread.sleep(5)
                sockets.busy.set(1)
                sockets.end(port)
                val by = System.nanoTime() + 5_000_000_000
                var answer: Int? = null
                while (answer == null && System.nanoTime() < by) answer = runCatching { authGet(port, "/v1/state", "t").status }.getOrNull() ?: run { Thread.sleep(50); null }
                assertEquals(200, answer, "on the same port, taken at first")
                server.sendFrame("still here".toByteArray())
                val seen = StringBuilder()
                while (!seen.endsWith("still here")) seen.append(stream.read().also { assertTrue(it >= 0, "the stream ended") }.toChar())
            }
        } finally {
            server.stop()
        }
    }

    @Test
    fun `a stopped server doesn't take a port that Android ended again`() {
        val sockets = Ending()
        val server = MjpegServer(0, { "{}" }, { "{}" }, "127.0.0.1", tokens = { listOf("t") }, socketFactory = sockets)
        server.start()
        val port = actualPort(server)
        sockets.busy.set(1)
        sockets.end(port)
        server.stop()
        Thread.sleep(1_300)  // past the next try
        ServerSocket(port, 1, java.net.InetAddress.getByName("127.0.0.1")).close()
    }

    @Test
    fun `local only drops a peer that is not on USB even when bound to every address`() {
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
            assertTrue(closed)
            local = false
            assertEquals(200, authGet(port, "/v1/state", "t").status)
        } finally {
            server.stop()
        }
    }

    @Test
    fun `turning local only on closes a Wi-Fi viewer that is already streaming`() {
        var local = false
        val server = MjpegServer(0, { "{}" }, { "{}" }, "127.0.0.1", tokens = { listOf("t") },
            localOnly = { local }, isUsbPeer = { false })
        server.start()
        try {
            val port = actualPort(server)
            Socket("127.0.0.1", port).use { socket ->
                socket.soTimeout = 3_000
                socket.getOutputStream().write("GET /v1/video HTTP/1.1\r\nAuthorization: Bearer t\r\n\r\n".toByteArray())
                val input = socket.getInputStream()
                assertTrue(input.read() >= 0)
                local = true
                server.closeNonUsbViewers()
                val end = System.currentTimeMillis() + 3_000
                var closed = false
                while (!closed && System.currentTimeMillis() < end) {
                    closed = try { input.read() < 0 } catch (_: java.net.SocketTimeoutException) { false } catch (_: java.io.IOException) { true }
                }
                assertTrue(closed)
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
    fun `v1 state endpoint rejects missing authorization header`() {
        val server = MjpegServer(0, { "{}" }, { "{}" }, "127.0.0.1", tokens = { listOf("secret-token") })
        server.start()
        try {
            assertEquals(401, authGet(actualPort(server), "/v1/state", null).status)
        } finally {
            server.stop()
        }
    }

    @Test
    fun `v1 state endpoint rejects wrong token`() {
        val server = MjpegServer(0, { "{}" }, { "{}" }, "127.0.0.1", tokens = { listOf("secret-token") })
        server.start()
        try {
            assertEquals(401, authGet(actualPort(server), "/v1/state", "wrong-token").status)
        } finally {
            server.stop()
        }
    }

    @Test
    fun `v1 state endpoint rejects everything when no token is paired yet`() {
        val server = MjpegServer(0, { "{}" }, { "{}" }, "127.0.0.1", tokens = { emptyList() })
        server.start()
        try {
            assertEquals(401, authGet(actualPort(server), "/v1/state", "anything").status)
        } finally {
            server.stop()
        }
    }

    @Test
    fun `v1 control endpoint decodes JSON body and invokes handler`() {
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
            val response = authPost(
                actualPort(server), "/v1/control", "secret-token",
                "{\"action\":\"camera\",\"id\":\"wide angle\"}",
            )
            assertEquals(200, response.status)
            assertEquals(mapOf("action" to "camera", "id" to "wide angle"), received.get())
        } finally {
            server.stop()
        }
    }

    @Test
    fun `v1 control endpoint rejects malformed JSON body`() {
        var called = false
        val server = MjpegServer(0, { "{}" }, { called = true; "{}" }, "127.0.0.1", tokens = { listOf("secret-token") })
        server.start()
        try {
            val response = authPost(actualPort(server), "/v1/control", "secret-token", "not json")
            assertEquals(400, response.status)
            assertTrue(!called)
        } finally {
            server.stop()
        }
    }

    @Test
    fun `v1 control endpoint requires POST method`() {
        val server = MjpegServer(0, { "{}" }, { "{}" }, "127.0.0.1", tokens = { listOf("secret-token") })
        server.start()
        try {
            assertEquals(405, authGet(actualPort(server), "/v1/control", "secret-token").status)
        } finally {
            server.stop()
        }
    }

    @Test
    fun `v1 control endpoint rejects non-JSON content type`() {
        var called = false
        val server = MjpegServer(0, { "{}" }, { called = true; "{}" }, "127.0.0.1", tokens = { listOf("secret-token") })
        server.start()
        try {
            val raw = "POST /v1/control HTTP/1.1\r\nAuthorization: Bearer secret-token\r\n" +
                "Content-Type: text/plain\r\nContent-Length: 2\r\n\r\n{}"
            assertEquals(400, request(actualPort(server), raw).status)
            assertTrue(!called)
        } finally {
            server.stop()
        }
    }

    @Test
    fun `v1 state and v1 video endpoints return 405 for the wrong method`() {
        val server = MjpegServer(0, { "{}" }, { "{}" }, "127.0.0.1", tokens = { listOf("secret-token") })
        server.start()
        try {
            val postState = "POST /v1/state HTTP/1.1\r\nAuthorization: Bearer secret-token\r\n" +
                "Content-Type: application/json\r\nContent-Length: 0\r\n\r\n"
            assertEquals(405, request(actualPort(server), postState).status)

            val postVideo = "POST /v1/video HTTP/1.1\r\nAuthorization: Bearer secret-token\r\n\r\n"
            assertEquals(405, request(actualPort(server), postVideo).status)
        } finally {
            server.stop()
        }
    }

    @Test
    fun `v1 control endpoint rejects missing content-length`() {
        val server = MjpegServer(0, { "{}" }, { "{}" }, "127.0.0.1", tokens = { listOf("secret-token") })
        server.start()
        try {
            val raw = "POST /v1/control HTTP/1.1\r\nAuthorization: Bearer secret-token\r\n\r\n{}"
            assertEquals(400, request(actualPort(server), raw).status)
        } finally {
            server.stop()
        }
    }

    @Test
    fun `v1 control endpoint rejects oversized body`() {
        val server = MjpegServer(0, { "{}" }, { "{}" }, "127.0.0.1", tokens = { listOf("secret-token") })
        server.start()
        try {
            val raw = "POST /v1/control HTTP/1.1\r\nAuthorization: Bearer secret-token\r\n" +
                "Content-Type: application/json\r\nContent-Length: ${HttpWire.MAX_CONTROL_BODY_BYTES + 1}\r\n\r\n"
            assertEquals(413, request(actualPort(server), raw).status)
        } finally {
            server.stop()
        }
    }

    @Test
    fun `v1 control takes notes longer than other requests may be`() {
        val got = AtomicReference<Map<String, String>>()
        val server = MjpegServer(0, { "{}" }, { got.set(it); "{\"ok\":true}" }, "127.0.0.1", tokens = { listOf("secret-token") })
        server.start()
        try {
            val text = "Say hello to everyone. ".repeat(1_000)  // about 23 KB, past the 4 KB other bodies get
            val body = "{\"action\":\"notes\",\"text\":\"$text\"}"
            assertEquals(200, authPost(actualPort(server), "/v1/control", "secret-token", body).status)
            assertEquals(text, got.get()["text"])
        } finally {
            server.stop()
        }
    }

    @Test
    fun `legacy unversioned routes are gone`() {
        val server = MjpegServer(0, { "{}" }, { "{}" }, "127.0.0.1", tokens = { listOf("secret-token") })
        server.start()
        try {
            assertEquals(404, authGet(actualPort(server), "/cameras", "secret-token").status)
            assertEquals(404, authGet(actualPort(server), "/video", "secret-token").status)
            assertEquals(404, authGet(actualPort(server), "/control", "secret-token").status)
        } finally {
            server.stop()
        }
    }

    @Test
    fun `unknown paths and unsupported methods return errors`() {
        val server = MjpegServer(0, { "{}" }, { "{}" }, "127.0.0.1", tokens = { listOf("secret-token") })
        server.start()
        try {
            assertEquals(404, authGet(actualPort(server), "/missing", "secret-token").status)
            assertEquals(
                400,
                request(actualPort(server), "PUT /v1/state HTTP/1.1\r\n\r\n").status,
            )
        } finally {
            server.stop()
        }
    }

    @Test
    fun `oversized request headers return 431`() {
        val server = MjpegServer(0, { "{}" }, { "{}" }, "127.0.0.1", tokens = { listOf("secret-token") })
        server.start()
        try {
            val raw = "GET /v1/state HTTP/1.1\r\nX-Fill: ${"x".repeat(17 * 1024)}\r\n\r\n"
            assertEquals(431, request(actualPort(server), raw).status)
        } finally {
            server.stop()
        }
    }

    @Test
    fun `video endpoint requires authorization`() {
        val server = MjpegServer(0, { "{}" }, { "{}" }, "127.0.0.1", tokens = { listOf("secret-token") })
        server.start()
        try {
            assertEquals(401, authGet(actualPort(server), "/v1/video", null).status)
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
    fun `closing the MJPEG viewers ends their stream and frees their slot`() {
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
                readUntil(input, "\r\n\r\n".toByteArray())
                assertTrue(server.hasActiveViewer())
                server.closeMjpegClients()
                // The viewer sees the end of the stream instead of waiting on frames that never come.
                assertEquals(-1, input.read())
                assertFalse(server.hasActiveViewer())
            }
        } finally {
            server.stop()
        }
    }

    @Test
    fun `a viewer with nothing to watch is dropped and frees its slot`() {
        val server = MjpegServer(0, { "{}" }, { "{}" }, "127.0.0.1", tokens = { listOf("secret-token") },
            viewerGiveUpMs = 200)
        server.start()
        try {
            Socket("127.0.0.1", actualPort(server)).use { socket ->
                socket.soTimeout = 3_000
                socket.getOutputStream().write("GET /v1/video.h264 HTTP/1.1\r\nAuthorization: Bearer secret-token\r\n\r\n"
                    .toByteArray(StandardCharsets.ISO_8859_1))
                val input = socket.getInputStream()
                readUntil(input, "\r\n\r\n".toByteArray())
                // No frames flow (the camera stalled, or the computer left): the phone ends it instead of holding the slot.
                assertEquals(-1, input.read())
            }
        } finally {
            server.stop()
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
    fun `a request that finishes after stop does not start the mic`() {
        val started = java.util.concurrent.atomic.AtomicInteger()
        val server = MjpegServer(0, { "{}" }, { "{}" }, "127.0.0.1", tokens = { listOf("t") },
            startAudio = { started.incrementAndGet(); null })
        server.start()
        Socket("127.0.0.1", actualPort(server)).use { socket ->
            socket.soTimeout = 2_000
            val out = socket.getOutputStream()
            out.write("GET /v1/audio HTTP/1.1\r\n".toByteArray(StandardCharsets.ISO_8859_1))
            out.flush()
            Thread.sleep(100)
            server.stop()
            out.write("Authorization: Bearer t\r\n\r\n".toByteArray(StandardCharsets.ISO_8859_1))
            out.flush()
            try { socket.getInputStream().readBytes() } catch (_: Exception) {}
        }
        assertEquals(0, started.get())
    }

    @Test
    fun `a TLS handshake trickled a byte at a time is cut off at the request deadline`() {
        val identity = TlsIdentity.generate()
        val server = MjpegServer(0, { "{}" }, { "{}" }, "127.0.0.1", tokens = { listOf("t") },
            requestDeadlineMs = 300, socketFactory = identity.serverSocketFactory())
        server.start()
        try {
            Socket("127.0.0.1", actualPort(server)).use { socket ->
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
                assertTrue(closed)
            }
        } finally {
            server.stop()
        }
    }

    @Test
    fun `a video viewer counts as active only while it takes frames`() {
        val server = MjpegServer(0, { "{}" }, { "{}" }, "127.0.0.1", tokens = { listOf("secret-token") })
        server.start()
        try {
            assertFalse(server.hasActiveViewer())
            Socket("127.0.0.1", actualPort(server)).use { socket ->
                socket.soTimeout = 2_000
                socket.getOutputStream().apply {
                    write("GET /v1/video HTTP/1.1\r\nAuthorization: Bearer secret-token\r\n\r\n".toByteArray())
                    flush()
                }
                readUntil(socket.getInputStream(), "\r\n\r\n".toByteArray())
                assertTrue(server.hasActiveViewer())
                // Nothing written for longer than the stale window: a link that went quiet.
                val later = PhoneStats.monotonicMs() + MjpegServer.VIEWER_STALE_MS + 1_000
                assertFalse(server.hasActiveViewer(later))
            }
        } finally {
            server.stop()
        }
    }

    @Test
    fun `idleForMs grows while nothing authorized arrives and resets on the next authorized request`() {
        val server = MjpegServer(0, { "{}" }, { "{}" }, "127.0.0.1", tokens = { listOf("secret-token") })
        server.start()
        try {
            Thread.sleep(60)
            assertTrue(server.idleForMs() >= 60)

            authGet(actualPort(server), "/v1/state", "secret-token")
            assertTrue(server.idleForMs() < 60)
        } finally {
            server.stop()
        }
    }

    @Test
    fun `a wall-clock step does not change the idle time`() {
        // The server never reads the wall clock, so stepping it can't matter; the injected clock is the only time it knows
        var now = 1_000L
        val server = MjpegServer(0, { "{}" }, { "{}" }, "127.0.0.1", tokens = { listOf("secret-token") }, clock = { now })
        server.start()
        try {
            now += 30_000
            assertEquals(30_000L, server.idleForMs())
            authGet(actualPort(server), "/v1/state", "secret-token")
            assertEquals(0L, server.idleForMs())
        } finally {
            server.stop()
        }
    }

    @Test
    fun `idleForMs does not reset on an unauthorized request`() {
        val server = MjpegServer(0, { "{}" }, { "{}" }, "127.0.0.1", tokens = { listOf("secret-token") })
        server.start()
        try {
            Thread.sleep(60)
            authGet(actualPort(server), "/v1/state", "wrong-token")
            assertTrue(server.idleForMs() >= 60)
        } finally {
            server.stop()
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

    /** A server that two computers have paired with. */
    private fun twoComputers(test: H265Watch.() -> Unit) {
        val server = MjpegServer(0, { "{}" }, { "{}" }, "127.0.0.1", tokens = { listOf("new", "old") })
        server.start()
        try { H265Watch(server).test() } finally { server.stop() }
    }

    private inner class H265Watch(private val server: MjpegServer) {
        fun becomes(taken: Boolean, why: String) {
            val deadline = System.currentTimeMillis() + 3_000
            while (server.h265Taken() != taken && System.currentTimeMillis() < deadline) Thread.sleep(5)
            assertEquals(taken, server.h265Taken(), why)
        }

        fun watch(token: String) = Socket("127.0.0.1", actualPort(server)).apply {
            soTimeout = 3_000
            getOutputStream().write("GET /v1/video.h264 HTTP/1.1\r\nAuthorization: Bearer $token\r\n\r\n".toByteArray())
            assertTrue(getInputStream().read() >= 0)  // answered, so it counts as a viewer
        }

        fun leave(socket: Socket) {
            socket.close()
            // A viewer that left shows when the next pictures don't reach it
            repeat(3) { server.sendH264(byteArrayOf(0, 0, 0, 1, 0x65) + H264Stream.AUD, key = true, config = false); Thread.sleep(20) }
            Thread.sleep(150)
        }

        fun says(token: String, value: Int) =
            assertEquals(200, authPost(actualPort(server), "/v1/control", token, """{"action":"h265","value":$value}""").status)
    }

    @Test
    fun `H265 goes to one computer that said it takes it, and never to two`() = twoComputers {
        val first = watch("new")
        becomes(false, "it hasn't said a thing")
        says("new", 1)
        becomes(true, "it takes it")
        val second = watch("old")
        becomes(false, "a computer without H.265 watches too")
        leave(first)
        becomes(false, "the yes was the other one's")
        leave(second)
        val again = watch("new")
        becomes(false, "a new stream needs a yes of its own")
        says("new", 1)
        becomes(true, "it takes it again")
        says("new", 0)
        becomes(false, "and then no longer")
        again.close()
    }

    @Test
    fun `a yes to H265 counts only for the computer that said it`() = twoComputers {
        val old = watch("old")
        says("new", 1)
        becomes(false, "the one that watches never said it")
        old.close()
    }

    @Test
    fun `an error while measuring the link never reaches the encoder and the stream goes on`() {
        val now = java.util.concurrent.atomic.AtomicLong(1_000)
        val failed = java.util.concurrent.atomic.AtomicInteger()
        val server = MjpegServer(0, { "{}" }, { "{}" }, "127.0.0.1", tokens = { listOf("t") }, clock = now::get,
            onH264Link = { failed.incrementAndGet(); throw IndexOutOfBoundsException("a slip in the maths") })
        server.start()
        try {
            Socket("127.0.0.1", actualPort(server)).use { socket ->
                socket.soTimeout = 2_000
                socket.getOutputStream().write("GET /v1/video.h264 HTTP/1.1\r\nAuthorization: Bearer t\r\n\r\n"
                    .toByteArray(StandardCharsets.ISO_8859_1))
                val input = socket.getInputStream()
                val head = StringBuilder()
                while (!head.endsWith("\r\n\r\n")) head.append(input.read().toChar())
                val packet = byteArrayOf(0, 0, 0, 1, 0x65) + H264Stream.AUD
                val deadline = System.currentTimeMillis() + 2_000
                while (failed.get() < 3 && System.currentTimeMillis() < deadline) {
                    now.addAndGet(300)
                    server.sendH264(packet, key = true, config = false)
                    Thread.sleep(5)
                }
                assertTrue(failed.get() >= 3, "it was never measured")
                repeat(3) { for (byte in packet) assertEquals(byte, input.read().toByte()) }
            }
        } finally {
            server.stop()
        }
    }

    @Test
    fun `h264 route requires the token`() {
        val server = MjpegServer(0, { "{}" }, { "{}" }, "127.0.0.1", tokens = { listOf("t") })
        server.start()
        try {
            assertEquals(401, authGet(actualPort(server), "/v1/video.h264", null).status)
        } finally {
            server.stop()
        }
    }

    @Test
    fun `audio route refuses with the reason when the mic can't start`() {
        val server = MjpegServer(0, { "{}" }, { "{}" }, "127.0.0.1", tokens = { listOf("t") },
            startAudio = { MicProblem.PERMISSION })
        server.start()
        try {
            val response = authGet(actualPort(server), "/v1/audio", "t")
            assertEquals(403, response.status)
            val body = response.body.toString(StandardCharsets.UTF_8)
            assertTrue(body.contains("Allow the microphone"))
            assertTrue(body.contains("\"code\":\"mic_permission\""))
        } finally {
            server.stop()
        }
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
                val got = ByteArray(8)  // its number, then the sound
                var n = 0
                while (n < 8) n += input.read(got, n, 8 - n)
                assertArrayEquals(byteArrayOf(1, 2, 3, 4), got.copyOfRange(4, 8))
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
    fun `sensors route needs the token and is missing on a phone without a feed`() {
        val server = MjpegServer(0, { "{}" }, { "{}" }, "127.0.0.1", tokens = { listOf("t") }, sensors = FakeFeed(SensorKinds.ALL))
        val old = MjpegServer(0, { "{}" }, { "{}" }, "127.0.0.1", tokens = { listOf("t") })
        server.start()
        old.start()
        try {
            assertEquals(401, authGet(actualPort(server), "/v1/sensors", "wrong").status)
            assertEquals(404, authGet(actualPort(old), "/v1/sensors", "t").status)
        } finally {
            server.stop()
            old.stop()
        }
    }

    @Test
    fun `sensors route refuses when the phone has none of the kinds asked for`() {
        val feed = FakeFeed(listOf(SensorKinds.LIGHT))
        val server = MjpegServer(0, { "{}" }, { "{}" }, "127.0.0.1", tokens = { listOf("t") }, sensors = feed)
        server.start()
        try {
            val response = authGet(actualPort(server), "/v1/sensors?kinds=gyroscope", "t")
            assertEquals(409, response.status)
            assertTrue(response.body.toString(StandardCharsets.UTF_8).contains("\"code\":\"sensors_none\""))
            assertTrue(feed.running.isEmpty())
        } finally {
            server.stop()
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
    fun `the keepalive needs the token and a phone with sensors`() {
        val server = MjpegServer(0, { "{}" }, { "{}" }, "127.0.0.1", tokens = { listOf("t") }, sensors = FakeFeed(SensorKinds.ALL))
        val old = MjpegServer(0, { "{}" }, { "{}" }, "127.0.0.1", tokens = { listOf("t") })
        server.start()
        old.start()
        try {
            assertEquals(200, authGet(actualPort(server), "/v1/sensors/alive", "t").status)
            assertEquals(401, authGet(actualPort(server), "/v1/sensors/alive", "x").status)
            assertEquals(404, authGet(actualPort(old), "/v1/sensors/alive", "t").status)
        } finally {
            server.stop()
            old.stop()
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
    fun `a request still arriving after the deadline is dropped`() {
        val server = MjpegServer(0, { "{}" }, { "{}" }, "127.0.0.1", tokens = { listOf("t") }, requestDeadlineMs = 300)
        server.start()
        try {
            Socket("127.0.0.1", actualPort(server)).use { socket ->
                socket.soTimeout = 3_000
                val out = socket.getOutputStream()
                val started = System.currentTimeMillis()
                val closed = runCatching {
                    repeat(60) { out.write('a'.code); out.flush(); Thread.sleep(50) }
                }.isFailure || socket.getInputStream().read() == -1
                assertTrue(closed)
                assertTrue(System.currentTimeMillis() - started < 3_500)
            }
        } finally {
            server.stop()
        }
    }

    @Test
    fun `photo routes need the token, answer status and stream a file with its length`() {
        val file = java.io.File.createTempFile("still", ".dng").apply { writeBytes(ByteArray(100_000) { (it % 251).toByte() }) }
        val posted = AtomicReference<Map<String, String>>()
        val server = MjpegServer(0, { "{}" }, { "{}" }, "127.0.0.1", tokens = { listOf("secret-token") },
            handleStill = { params, _ -> posted.set(params); """{"ok":true,"id":"abc"}""" },
            stillStatus = { id, _, rev, _ -> if (id == "abc" && rev == null) """{"id":"abc","state":"done"}""" else null },
            stillsWaiting = { token -> """{"photos":["$token"]}""" },
            stillFile = { id, _, n, wait, _ -> if (id == "abc" && n == 0 && !wait) file to "IMG_1.dng" else null })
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
            assertEquals("""{"photos":["secret-token"]}""", authGet(port, "/v1/still", "secret-token").body.toString(StandardCharsets.UTF_8))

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
    fun `query params are read by name`() {
        assertEquals("abc", MjpegServer.queryParam("n=2&id=abc", "id"))
        assertEquals("2", MjpegServer.queryParam("n=2&id=abc", "n"))
        assertEquals(null, MjpegServer.queryParam("idx=1", "id"))
    }

    @Test
    fun `a download nobody reads any more is cut off and frees its slot`() {
        val file = java.io.File.createTempFile("still", ".dng").apply { java.io.RandomAccessFile(this, "rw").use { it.setLength(64L shl 20) } }
        val server = MjpegServer(0, { "{}" }, { "{}" }, "127.0.0.1", tokens = { listOf("t") },
            stillFile = { _, _, _, _, _ -> file to "IMG_1.dng" }, fileTimeoutMs = 400)
        server.start()
        try {
            Socket("127.0.0.1", actualPort(server)).use { socket ->
                startDownload(socket, "t")
                Thread.sleep(2_000)  // reading nothing while the phone's writes fill up
                val read = drained(socket)
                assertTrue(read < file.length(), "read $read of ${file.length()}")
            }
        } finally {
            server.stop()
            file.delete()
        }
    }

    @Test
    fun `however many photos come over, another computer still gets the video`() {
        val done = java.util.concurrent.CountDownLatch(1)
        val waiting = java.util.concurrent.atomic.AtomicInteger()
        val server = MjpegServer(0, { "{}" }, { "{}" }, "127.0.0.1", tokens = { listOf("secret-token") },
            // All at once from one address, which the limit on unread requests would drop some of
            pending = PendingLimiter(maxPerAddress = 32),
            stillFile = { _, _, _, _, _ -> waiting.incrementAndGet(); done.await(); null })
        server.start()
        val port = actualPort(server)
        val open = mutableListOf<Socket>()
        fun ask(path: String) = Socket("127.0.0.1", port).also {
            open += it
            it.soTimeout = 5_000
            it.getOutputStream().write("GET $path HTTP/1.1\r\nAuthorization: Bearer secret-token\r\n\r\n".toByteArray())
        }
        try {
            // More than every stream slot there is, all waiting for a picture that isn't taken yet
            repeat(20) { ask("/v1/still/file?id=a&n=$it&wait=1") }
            val until = System.nanoTime() + 5_000_000_000L
            while (waiting.get() < 8 && System.nanoTime() < until) Thread.sleep(5)
            for (path in listOf("/v1/video", "/v1/video.h264")) {
                val first = ask(path).getInputStream().bufferedReader().readLine()
                assertTrue(first.contains(" 200 "), "$path: $first")
            }
        } finally {
            done.countDown()
            open.forEach { it.close() }
            server.stop()
        }
    }

    // The files are far bigger than this, so the phone still gets stuck. Through a 4 KB one the rest trickled for a minute
    private fun startDownload(socket: Socket, token: String) {
        socket.receiveBufferSize = 256 * 1024
        socket.getOutputStream().write("GET /v1/still/file?id=a&n=0 HTTP/1.1\r\nAuthorization: Bearer $token\r\n\r\n".toByteArray())
    }

    private fun drained(socket: Socket): Long {
        socket.soTimeout = 10_000
        return try { socket.getInputStream().readBytes().size.toLong() } catch (_: java.io.IOException) { 0L }
    }

    @Test
    fun `a download stops when its computer is removed part way`() {
        val file = java.io.File.createTempFile("still", ".dng").apply { java.io.RandomAccessFile(this, "rw").use { it.setLength(64L shl 20) } }
        val tokens = java.util.concurrent.atomic.AtomicReference(listOf("t"))
        val server = MjpegServer(0, { "{}" }, { "{}" }, "127.0.0.1", tokens = { tokens.get() },
            stillFile = { _, _, _, _, _ -> file to "IMG_1.dng" })
        server.start()
        try {
            Socket("127.0.0.1", actualPort(server)).use { socket ->
                startDownload(socket, "t")
                Thread.sleep(500)  // the phone is mid-copy, its writes waiting on this side
                tokens.set(emptyList())
                val read = drained(socket)
                assertTrue(read < file.length(), "read $read of ${file.length()}")
            }
        } finally {
            server.stop()
            file.delete()
        }
    }

    @Test
    fun `stopping the server cuts off a download in flight`() {
        val file = java.io.File.createTempFile("still", ".dng").apply { java.io.RandomAccessFile(this, "rw").use { it.setLength(64L shl 20) } }
        val server = MjpegServer(0, { "{}" }, { "{}" }, "127.0.0.1", tokens = { listOf("t") },
            stillFile = { _, _, _, _, _ -> file to "IMG_1.dng" })
        server.start()
        try {
            Socket("127.0.0.1", actualPort(server)).use { socket ->
                startDownload(socket, "t")
                Thread.sleep(500)
                server.stop()
                val read = drained(socket)
                assertTrue(read < file.length(), "read $read of ${file.length()}")
            }
        } finally {
            server.stop()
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
            handleChanges = { query, stillAllowed ->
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
            handleChanges = { query, stillAllowed ->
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
                "X-Telescope-Version: 5.2.0\r\n\r\n"
            assertEquals(200, request(actualPort(server), raw).status)
            assertEquals(1, seen.size)
            assertEquals("t", seen.single().first)
            assertEquals("5.2.0", seen.single().second["x-telescope-version"])
        } finally {
            server.stop()
        }
    }

    private fun stoppedAsAViewerJoins(path: String) {
        lateinit var server: MjpegServer
        val stopped = java.util.concurrent.atomic.AtomicBoolean()
        // The token check comes right after the request's own check that the server runs, so the stop lands between it and the viewer's place in the list
        server = MjpegServer(0, { "{}" }, { "{}" }, "127.0.0.1", tokens = {
            if (stopped.compareAndSet(false, true)) server.stop()
            listOf("t")
        })
        server.start()
        Socket("127.0.0.1", actualPort(server)).use { socket ->
            socket.soTimeout = 3_000
            socket.getOutputStream().write("GET $path HTTP/1.1\r\nAuthorization: Bearer t\r\n\r\n".toByteArray())
            val ended = try { socket.getInputStream().readBytes(); true } catch (_: java.net.SocketTimeoutException) { false } catch (_: java.net.SocketException) { true }
            assertTrue(ended, "a stopped stream still holds the viewer of $path")
        }
    }

    @Test
    fun `a video viewer joining as the stream stops is let go`() = stoppedAsAViewerJoins("/v1/video")

    @Test
    fun `an H264 viewer joining as the stream stops is let go`() = stoppedAsAViewerJoins("/v1/video.h264")

    @Test
    fun `a viewer that comes before the camera is there waits and is answered once it is`() {
        val asked = java.util.concurrent.CountDownLatch(1)
        val server = MjpegServer(0, { asked.countDown(); "{}" }, { "{}" }, "127.0.0.1", tokens = { listOf("t") })
        server.open()
        try {
            Socket("127.0.0.1", actualPort(server)).use { socket ->
                socket.soTimeout = 3_000
                socket.getOutputStream().write("GET /v1/state HTTP/1.1\r\nAuthorization: Bearer t\r\n\r\n".toByteArray())
                assertFalse(asked.await(200, java.util.concurrent.TimeUnit.MILLISECONDS), "answered before there was a camera")
                server.start()
                assertTrue(asked.await(3, java.util.concurrent.TimeUnit.SECONDS), "never answered")
            }
        } finally { server.stop() }
    }
}
