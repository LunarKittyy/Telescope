package com.telescope

import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertFalse
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test
import java.net.ServerSocket
import java.net.Socket
import java.nio.charset.StandardCharsets

class SessionServerTest {

    private data class Response(val status: Int, val body: String)

    // Test double: records invocations, returns injected state; exercises routes without Service/Context/camera.
    private class FakeCommands(
        var snapshot: SessionSnapshot = SessionSnapshot(
            protocol = SessionServer.PROTOCOL_VERSION,
            streaming = false,
            busy = false,
            localOnly = false,
            phoneId = "phone-1",
            phoneName = "Test phone",
        ),
        var startResult: ControlResult = ControlResult(ok = true),
        var stopResult: ControlResult = ControlResult(ok = true),
    ) : SessionCommands {
        val calls = mutableListOf<String>()
        val openings = mutableListOf<StreamOpening?>()
        val callers = mutableListOf<String?>()
        override fun start(opening: StreamOpening?, computer: PairedComputer?): ControlResult {
            calls += "start"; openings += opening; callers += computer?.id; return startResult
        }
        override fun stop(computer: PairedComputer?): ControlResult { calls += "stop"; callers += computer?.id; return stopResult }
        override fun snapshot(computer: PairedComputer?): SessionSnapshot { calls += "snapshot"; callers += computer?.id; return snapshot }
        val unpaired = mutableListOf<String>()
        override fun unpair(computer: PairedComputer) { unpaired += computer.id }
    }

    private fun computersOf(vararg tokens: String?) = PairedComputerList(
        tokens.filterNotNull().mapIndexed { i, t -> PairedComputer("pc-$i", "PC $i", t, 0L) }
    )

    private fun actualPort(server: SessionServer): Int {
        val field = SessionServer::class.java.getDeclaredField("serverSocket")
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
            val text = socket.getInputStream().readBytes().toString(StandardCharsets.UTF_8)
            val split = text.indexOf("\r\n\r\n")
            val headers = text.substring(0, split)
            val status = headers.lineSequence().first().split(" ")[1].toInt()
            return Response(status, text.substring(split + 4))
        }
    }

    private fun head(token: String?, protocol: Int?): String =
        (if (token != null) "Authorization: Bearer $token\r\n" else "") + (if (protocol != null) "X-Telescope-Protocol: $protocol\r\n" else "")

    private fun get(port: Int, path: String, token: String?, protocol: Int? = SessionServer.PROTOCOL_VERSION): Response {
        return request(port, "GET $path HTTP/1.1\r\n${head(token, protocol)}\r\n")
    }

    private fun post(port: Int, path: String, token: String?, body: String, contentType: String = "application/json",
                     protocol: Int? = SessionServer.PROTOCOL_VERSION): Response {
        val bytes = body.toByteArray(StandardCharsets.UTF_8)
        return request(
            port,
            "POST $path HTTP/1.1\r\n${head(token, protocol)}" +
                "Content-Type: $contentType\r\n" +
                "Content-Length: ${bytes.size}\r\n\r\n$body",
        )
    }

    private fun withServer(
        token: String? = "secret-token",
        commands: FakeCommands = FakeCommands(),
        requestDeadlineMs: Int = HttpWire.REQUEST_DEADLINE_MS,
        localOnly: Boolean = false,
        overUsb: Boolean = true,
        block: (port: Int, commands: FakeCommands) -> Unit,
    ) {
        val server = SessionServer(0, { computersOf(token) }, commands, appVersion = "1.2.3", appBuild = 42,
            requestDeadlineMs = requestDeadlineMs, localOnly = { localOnly }, isUsbPeer = { overUsb })
        server.start()
        try {
            block(actualPort(server), commands)
        } finally {
            server.stop()
        }
    }

    @Test
    fun `a computer's version and addresses are only observed on authenticated requests including USB`() {
        val contacts = mutableListOf<Pair<String, Map<String, String>>>()
        val server = SessionServer(0, { computersOf("secret-token") }, FakeCommands(),
            authenticatedContact = { computer, headers, _ -> contacts += computer.id to headers })
        server.start()
        try {
            val port = actualPort(server)
            val metadata = "X-Telescope-Version: 5.1.4\r\nX-Telescope-Addresses: 192.168.1.20\r\n"
            assertEquals(200, request(port, "GET /v1/hello HTTP/1.1\r\n$metadata\r\n").status)
            assertTrue(contacts.isEmpty())
            assertEquals(401, request(port, "GET /v1/ping HTTP/1.1\r\nAuthorization: Bearer wrong\r\n$metadata\r\n").status)
            assertTrue(contacts.isEmpty())
            val response = request(port, "GET /v1/ping HTTP/1.1\r\nAuthorization: Bearer secret-token\r\n$metadata\r\n")
            assertEquals(200, response.status)
            assertEquals("5.1.4", contacts.single().second["x-telescope-version"])
            assertEquals(200, get(port, "/v1/ping", "secret-token").status)
            assertFalse(contacts.last().second.containsKey("x-telescope-version"))
        } finally {
            server.stop()
        }
    }

    @Test
    fun `a computer with an older app is told the protocol, shown on the phone and never starts a stream`() {
        val asked = mutableListOf<String?>()
        var usb = true
        var address = "192.168.1.20"
        val commands = FakeCommands()
        val paired = { PairedComputerList(computersOf("secret-token").computers.map {
            it.copy(addresses = listOf(PairingCandidate(address, "", PairingKind.LAN)))
        }) }
        val server = SessionServer(0, paired, commands, isUsbPeer = { usb }, onOldComputer = { asked += it })
        server.start()
        try {
            val port = actualPort(server)
            for (protocol in listOf(null, SessionServer.PROTOCOL_VERSION - 1)) {
                val hello = get(port, "/v1/hello", null, protocol)
                assertEquals(200, hello.status)
                assertTrue(hello.body.contains("\"protocol\":${SessionServer.PROTOCOL_VERSION}"), hello.body)
                assertEquals(426, post(port, "/v1/session", "secret-token", """{"action":"start"}""", protocol = protocol).status)
            }
            assertEquals(listOf<String?>(null, null), asked)  // over USB nothing says which computer it is
            usb = false
            get(port, "/v1/hello", null, null)
            assertEquals(2, asked.size)  // an address no paired computer has
            address = "127.0.0.1"
            get(port, "/v1/hello", null, null)
            assertEquals("PC 0", asked.last())
            get(port, "/v1/hello", null)
            get(port, "/v1/hello", null, SessionServer.PROTOCOL_VERSION + 1)
            assertEquals(3, asked.size)
            assertFalse(commands.calls.contains("start"))
        } finally {
            server.stop()
        }
    }

    @Test
    fun `the old port only says who the phone is and follows Local only like the real port`() {
        val asked = mutableListOf<String?>()
        var localOnly = false
        var usb = true
        val commands = FakeCommands()
        val server = SessionServer.forOldPort(0, { computersOf("secret-token") }, commands, javax.net.ServerSocketFactory.getDefault(),
            localOnly = { localOnly }, onOldComputer = { asked += it }, isUsbPeer = { usb })
        server.start()
        try {
            val port = actualPort(server)
            assertEquals(200, get(port, "/v1/hello", null, null).status)
            assertEquals(listOf<String?>(null), asked)
            assertEquals(426, get(port, "/v1/ping", "secret-token").status)
            assertEquals(426, post(port, "/v1/session", "secret-token", """{"action":"start"}""").status)
            assertFalse(commands.calls.contains("start"))
            localOnly = true
            usb = false
            assertEquals(403, get(port, "/v1/hello", null, null).status)
        } finally {
            server.stop()
        }
    }

    @Test
    fun `a dev build leaves the old port to the real app`() {
        assertTrue(SessionServer.opensOldPort("release"))
        assertFalse(SessionServer.opensOldPort("dev"))
    }

    @Test
    fun `a port another app holds is reported as busy`() {
        ServerSocket(0).use { holder ->
            val server = SessionServer(holder.localPort, { computersOf("t") }, FakeCommands())
            server.start()
            assertFalse(server.listening)
            assertTrue(server.portBusy)
        }
        val free = SessionServer(0, { computersOf("t") }, FakeCommands())
        free.start()
        try {
            assertTrue(free.listening)
            assertFalse(free.portBusy)
        } finally {
            free.stop()
        }
    }

    // Sockets whose accept fails the way Android's do while Java still calls them open
    private fun failing(vararg messages: String) = object : javax.net.ServerSocketFactory() {
        val left = java.util.concurrent.ConcurrentLinkedQueue(messages.toList())
        override fun createServerSocket() = object : ServerSocket() {
            override fun accept(): Socket = left.poll()?.let { throw java.net.SocketException(it) } ?: super.accept()
        }
        override fun createServerSocket(port: Int) = error("unused")
        override fun createServerSocket(port: Int, backlog: Int) = error("unused")
        override fun createServerSocket(port: Int, backlog: Int, address: java.net.InetAddress?) = error("unused")
    }

    @Test
    fun `a server whose socket Android ended reports it once and counts as not listening`() {
        val dead = java.util.concurrent.LinkedBlockingQueue<Boolean>()
        lateinit var server: SessionServer
        server = SessionServer(0, { computersOf("t") }, FakeCommands(), socketFactory = failing("Socket closed"), onDead = { dead += server.listening })
        server.start()
        try {
            assertEquals(false, dead.poll(5, java.util.concurrent.TimeUnit.SECONDS), "told, and not listening by then")
            assertEquals(null, dead.poll(300, java.util.concurrent.TimeUnit.MILLISECONDS))
        } finally {
            server.stop()
        }
    }

    @Test
    fun `either session port that Android ended answers again once it is started anew`() {
        val makes = listOf<(Int, javax.net.ServerSocketFactory, () -> Unit) -> SessionServer>(
            { port, sockets, dead -> SessionServer(port, { computersOf("t") }, FakeCommands(), socketFactory = sockets, onDead = dead) },
            { port, sockets, dead -> SessionServer.forOldPort(port, { computersOf("t") }, FakeCommands(), sockets, { false }, {}, dead) },
        )
        for (make in makes) {
            val dead = java.util.concurrent.LinkedBlockingQueue<Unit>()
            val first = make(0, failing("Socket closed")) { dead += Unit }
            first.start()
            val port = actualPort(first)
            assertEquals(Unit, dead.poll(5, java.util.concurrent.TimeUnit.SECONDS))
            first.stop()
            val second = make(port, failing()) {}
            second.start()
            try {
                assertTrue(second.listening)
                assertTrue(get(port, "/v1/ping", "t").status >= 200)
            } finally {
                second.stop()
            }
        }
    }

    @Test
    fun `a server that was stopped does not report itself dead`() {
        val dead = java.util.concurrent.LinkedBlockingQueue<Unit>()
        val server = SessionServer(0, { computersOf("t") }, FakeCommands(), onDead = { dead += Unit })
        server.start()
        server.stop()
        assertEquals(null, dead.poll(400, java.util.concurrent.TimeUnit.MILLISECONDS))
    }

    @Test
    fun `a server out of files keeps its port and answers once there are some again`() {
        val dead = java.util.concurrent.LinkedBlockingQueue<Unit>()
        val full = "accept failed: EMFILE (Too many open files)"
        val server = SessionServer(0, { computersOf("t") }, FakeCommands(), socketFactory = failing(full, full), onDead = { dead += Unit })
        server.start()
        try {
            assertEquals(200, get(actualPort(server), "/v1/ping", "t").status)
            assertTrue(server.listening)
            assertTrue(dead.isEmpty())
        } finally {
            server.stop()
        }
    }

    @Test
    fun `route maps the two known paths and rejects everything else`() {
        assertEquals(SessionServer.Route.Ping, SessionServer.route("GET", "/v1/ping"))
        assertEquals(SessionServer.Route.Session, SessionServer.route("POST", "/v1/session"))
        assertEquals(SessionServer.Route.MethodNotAllowed, SessionServer.route("POST", "/v1/ping"))
        assertEquals(SessionServer.Route.MethodNotAllowed, SessionServer.route("GET", "/v1/session"))
        assertEquals(SessionServer.Route.NotFound, SessionServer.route("GET", "/v1/video"))
        assertEquals(SessionServer.Route.NotFound, SessionServer.route("GET", "/"))
    }

    @Test
    fun `ping reports the phone's state to a holder of the current token`() {
        val commands = FakeCommands(
            snapshot = SessionSnapshot(
                protocol = SessionServer.PROTOCOL_VERSION,
                streaming = true,
                busy = false,
                localOnly = true,
                phoneId = "phone-1",
                phoneName = "Test phone",
                clockBootNs = 123L,
                clockMonoNs = 456L,
            ),
        )
        withServer(commands = commands) { port, _ ->
            val response = get(port, "/v1/ping", "secret-token")
            assertEquals(200, response.status)
            assertTrue(response.body.contains("\"clock_boot_ns\":123"), response.body)
            assertTrue(response.body.contains("\"clock_mono_ns\":456"), response.body)
            assertTrue(response.body.contains("\"streaming\":true"), response.body)
            assertTrue(response.body.contains("\"localOnly\":true"), response.body)
            assertTrue(
                response.body.contains("\"protocol\":${SessionServer.PROTOCOL_VERSION}"),
                response.body,
            )
        }
    }

    @Test
    fun `a mismatched or absent token gets 401 on both routes`() {
        withServer { port, commands ->
            assertEquals(401, get(port, "/v1/ping", "wrong-token").status)
            assertEquals(401, get(port, "/v1/ping", null).status)
            assertEquals(401, post(port, "/v1/session", "wrong-token", "{\"action\":\"start\"}").status)
            assertEquals(401, post(port, "/v1/session", null, "{\"action\":\"start\"}").status)
            assertFalse(commands.calls.contains("start"))
        }
    }

    @Test
    fun `an unpaired phone rejects every request rather than defaulting open`() {
        withServer(token = null) { port, _ ->
            assertEquals(401, get(port, "/v1/ping", "any-token").status)
            assertEquals(401, post(port, "/v1/session", "any-token", "{\"action\":\"stop\"}").status)
        }
    }

    @Test
    fun `a computer unpaired while its start body arrives does not start a stream`() {
        var token: String? = "secret-token"
        val commands = FakeCommands()
        val server = SessionServer(0, { computersOf(token) }, commands)
        server.start()
        try {
            val port = actualPort(server)
            Socket("127.0.0.1", port).use { socket ->
                socket.soTimeout = 2_000
                val body = "{\"action\":\"start\"}"
                val out = socket.getOutputStream()
                out.write(("POST /v1/session HTTP/1.1\r\n${head("secret-token", SessionServer.PROTOCOL_VERSION)}" +
                    "Content-Type: application/json\r\nContent-Length: ${body.length}\r\n\r\n").toByteArray())
                out.flush()
                Thread.sleep(300)
                token = null
                out.write(body.toByteArray())
                out.flush()
                val text = socket.getInputStream().readBytes().toString(StandardCharsets.UTF_8)
                assertTrue(text.startsWith("HTTP/1.1 401"), text)
            }
            assertFalse(commands.calls.contains("start"))
        } finally {
            server.stop()
        }
    }

    @Test
    fun `the token is re-read per request so a re-pair takes effect immediately`() {
        var token: String? = "first-token"
        val server = SessionServer(0, { computersOf(token) }, FakeCommands())
        server.start()
        try {
            val port = actualPort(server)
            assertEquals(200, get(port, "/v1/ping", "first-token").status)
            token = "second-token"
            assertEquals(401, get(port, "/v1/ping", "first-token").status)
            assertEquals(200, get(port, "/v1/ping", "second-token").status)
        } finally {
            server.stop()
        }
    }

    @Test
    fun `start and stop reach the camera lifecycle and report its verdict`() {
        withServer { port, commands ->
            assertEquals(200, post(port, "/v1/session", "secret-token", "{\"action\":\"start\"}").status)
            assertEquals(200, post(port, "/v1/session", "secret-token", "{\"action\":\"stop\"}").status)
            assertEquals(listOf("start", "stop"), commands.calls)
        }
    }

    @Test
    fun `a start can say what size and rate to open at`() {
        withServer { port, commands ->
            val body = "{\"action\":\"start\",\"width\":1920,\"height\":1080,\"fps\":60}"
            assertEquals(200, post(port, "/v1/session", "secret-token", body).status)
            assertEquals(listOf(StreamOpening(1920, 1080, 60)), commands.openings)
        }
    }

    @Test
    fun `a start can say which codec the computer will read`() {
        withServer { port, commands ->
            val body = "{\"action\":\"start\",\"width\":1920,\"height\":1080,\"fps\":30,\"codec\":\"h264\"}"
            assertEquals(200, post(port, "/v1/session", "secret-token", body).status)
            assertEquals(listOf(StreamOpening(1920, 1080, 30, codec = "h264")), commands.openings)
        }
    }

    @Test
    fun `a refusal comes back as ok false with the reason intact`() {
        val commands = FakeCommands(
            startResult = ControlResult(ok = false, error = "no_camera_permission"),
        )
        withServer(commands = commands) { port, _ ->
            val response = post(port, "/v1/session", "secret-token", "{\"action\":\"start\"}")
            // HTTP 200: request well-formed; camera startup failed (desktop reads body).
            assertEquals(200, response.status)
            assertTrue(response.body.contains("\"ok\":false"), response.body)
            assertTrue(response.body.contains("no_camera_permission"), response.body)
        }
    }

    @Test
    fun `an unknown action is refused without touching the camera`() {
        withServer { port, commands ->
            val response = post(port, "/v1/session", "secret-token", "{\"action\":\"selfdestruct\"}")
            assertEquals(200, response.status)
            assertTrue(response.body.contains("unknown action"), response.body)
            assertEquals(emptyList<String>(), commands.calls)
        }
    }

    @Test
    fun `a malformed or non-JSON body is a 400`() {
        withServer { port, commands ->
            assertEquals(400, post(port, "/v1/session", "secret-token", "not json at all").status)
            assertEquals(
                400,
                post(port, "/v1/session", "secret-token", "{\"action\":\"start\"}", contentType = "text/plain").status,
            )
            assertEquals(emptyList<String>(), commands.calls)
        }
    }

    @Test
    fun `a deeply nested body is a 400 and the server keeps answering`() {
        withServer { port, commands ->
            assertEquals(400, post(port, "/v1/session", "secret-token", "[".repeat(4000)).status)
            assertEquals(400, post(port, "/v1/session", "secret-token", "{\"action\":" + "[".repeat(4000)).status)
            assertEquals(200, get(port, "/v1/ping", "secret-token").status)
            assertEquals(emptyList<String>(), commands.calls.filter { it != "snapshot" })
        }
    }

    @Test
    fun `unknown paths 404 and known paths reject the wrong method`() {
        withServer { port, _ ->
            assertEquals(404, get(port, "/v1/video", "secret-token").status)
            assertEquals(405, get(port, "/v1/session", "secret-token").status)
            assertEquals(405, post(port, "/v1/ping", "secret-token", "{}").status)
        }
    }

    @Test
    fun `the wrong method is rejected before the token is even consulted`() {
        // Check method before token; keeps concerns independent.
        withServer { port, _ ->
            assertEquals(405, get(port, "/v1/session", "wrong-token").status)
        }
    }

    @Test
    fun `every paired computer's token is accepted`() {
        val server = SessionServer(0, { computersOf("desk-token", "laptop-token") }, FakeCommands())
        server.start()
        try {
            val port = actualPort(server)
            assertEquals(200, get(port, "/v1/ping", "desk-token").status)
            assertEquals(200, get(port, "/v1/ping", "laptop-token").status)
            assertEquals(401, get(port, "/v1/ping", "someone-else").status)
        } finally {
            server.stop()
        }
    }

    @Test
    fun `unpair revokes only the computer that asks`() {
        val commands = FakeCommands()
        val server = SessionServer(0, { computersOf("desk-token", "laptop-token") }, commands)
        server.start()
        try {
            val port = actualPort(server)
            assertEquals(200, post(port, "/v1/unpair", "laptop-token", "{}").status)
            assertEquals(listOf("pc-1"), commands.unpaired)
            assertEquals(401, post(port, "/v1/unpair", "unknown", "{}").status)
            assertEquals(listOf("pc-1"), commands.unpaired)
        } finally {
            server.stop()
        }
    }

    @Test
    fun `start, stop and ping say which computer is asking`() {
        val commands = FakeCommands()
        val server = SessionServer(0, { computersOf("desk-token", "laptop-token") }, commands)
        server.start()
        try {
            val port = actualPort(server)
            post(port, "/v1/session", "laptop-token", "{\"action\":\"start\"}")
            post(port, "/v1/session", "desk-token", "{\"action\":\"stop\"}")
            get(port, "/v1/ping", "laptop-token")
            get(port, "/v1/hello", null)
            assertEquals(listOf("pc-1", "pc-0", "pc-1", null), commands.callers)
        } finally {
            server.stop()
        }
    }

    @Test
    fun `a stream another computer has is refused with its name`() {
        val commands = FakeCommands(startResult = StreamOwner.busyOther(PairedComputer("pc-9", "Office PC", "t", 0L)))
        withServer(commands = commands) { port, _ ->
            val body = post(port, "/v1/session", "secret-token", "{\"action\":\"start\"}").body
            assertTrue(body.contains("\"error\":\"busy_other\""), body)
            assertTrue(body.contains("\"computer\":\"Office PC\""), body)
        }
    }

    @Test
    fun `ping names the computer a stream belongs to only when it's another one`() {
        val commands = FakeCommands(snapshot = FakeCommands().snapshot.copy(streaming = true, streamingFor = "Office PC"))
        withServer(commands = commands) { port, _ ->
            assertTrue(get(port, "/v1/ping", "secret-token").body.contains("\"streamingFor\":\"Office PC\""))
        }
        withServer { port, _ ->
            assertFalse(get(port, "/v1/ping", "secret-token").body.contains("streamingFor"))
        }
    }

    @Test
    fun `a stream belongs to its owner while the owner stays paired`() {
        val desk = PairedComputer("desk", "Desk", "a", 0L)
        val laptop = PairedComputer("laptop", "Laptop", "b", 0L)
        val both = PairedComputerList(listOf(desk, laptop))
        assertEquals(desk, StreamOwner.other("desk", laptop, both))
        assertEquals(null, StreamOwner.other("desk", desk, both))
        assertEquals(null, StreamOwner.other(null, laptop, both))  // started on the phone: anyone may have it
        assertEquals(null, StreamOwner.other("desk", null, both))  // the phone itself
        assertEquals(null, StreamOwner.other("desk", laptop, PairedComputerList(listOf(laptop))))  // owner unpaired
    }

    @Test
    fun `ping tells the desktop which phone answered`() {
        withServer { port, _ ->
            val body = get(port, "/v1/ping", "secret-token").body
            assertTrue(body.contains("\"phoneId\":\"phone-1\""), body)
            assertTrue(body.contains("\"phoneName\":\"Test phone\""), body)
        }
    }

    @Test
    fun `hello names the phone without a token and reveals nothing else`() {
        withServer { port, commands ->
            val response = get(port, "/v1/hello", null)
            assertEquals(200, response.status)
            assertTrue(response.body.contains("\"phoneId\":\"phone-1\""), response.body)
            assertTrue(response.body.contains("\"appVersion\":\"1.2.3\""), response.body)
            assertTrue(response.body.contains("\"build\":42"), response.body)
            assertFalse(response.body.contains("streaming"), response.body)
            assertFalse(commands.calls.contains("start"))
        }
    }

    @Test
    fun `in Local only a computer off USB can only ping and unpair`() = withServer(localOnly = true, overUsb = false) { port, commands ->
        assertEquals(403, post(port, "/v1/session", "secret-token", "{\"action\":\"start\"}").status)
        assertEquals(403, get(port, "/v1/hello", null).status)
        assertEquals(200, get(port, "/v1/ping", "secret-token").status)
        assertEquals(401, get(port, "/v1/ping", "wrong").status)
        assertEquals(200, post(port, "/v1/unpair", "secret-token", "{}").status)
        assertFalse(commands.calls.contains("start"))
    }

    @Test
    fun `in Local only USB still gets everything`() = withServer(localOnly = true, overUsb = true) { port, commands ->
        assertEquals(200, get(port, "/v1/hello", null).status)
        assertEquals(200, post(port, "/v1/session", "secret-token", "{\"action\":\"start\"}").status)
        assertTrue(commands.calls.contains("start"))
    }

    @Test
    fun `with Local only off Wi-Fi gets everything`() = withServer(localOnly = false, overUsb = false) { port, commands ->
        assertEquals(200, post(port, "/v1/session", "secret-token", "{\"action\":\"start\"}").status)
        assertEquals(listOf("start"), commands.calls)
    }

    @Test
    fun `a peer trickling its request a byte at a time is cut off at the deadline`() = withServer(requestDeadlineMs = 300) { port, commands ->
        Socket("127.0.0.1", port).use { socket ->
            socket.soTimeout = 3_000
            val out = socket.getOutputStream()
            val started = System.currentTimeMillis()
            val closed = runCatching {
                for (b in "GET /v1/hello HTTP/1.1\r\nX-Slow: ".toByteArray()) {
                    out.write(b.toInt()); out.flush()
                    Thread.sleep(50)
                }
                repeat(40) { out.write('a'.code); out.flush(); Thread.sleep(50) }
            }.isFailure || socket.getInputStream().read() == -1
            assertTrue(closed)
            assertTrue(System.currentTimeMillis() - started < 2_500)
        }
        assertTrue(commands.calls.isEmpty())
    }

    @Test
    fun `idle connections from one address don't lock out another`() = withServer(requestDeadlineMs = 5_000) { port, _ ->
        val idle = (1..PendingLimiter.MAX_PER_ADDRESS + 2).map {
            Socket().apply { bind(java.net.InetSocketAddress("127.0.0.2", 0)); connect(java.net.InetSocketAddress("127.0.0.1", port)) }
        }
        try {
            assertEquals(200, get(port, "/v1/hello", null).status)
        } finally {
            idle.forEach { it.close() }
        }
    }
}
