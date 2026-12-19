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

    private fun get(port: Int, path: String, token: String?): Response {
        val auth = if (token != null) "Authorization: Bearer $token\r\n" else ""
        return request(port, "GET $path HTTP/1.1\r\n$auth\r\n")
    }

    private fun post(port: Int, path: String, token: String?, body: String, contentType: String = "application/json"): Response {
        val bytes = body.toByteArray(StandardCharsets.UTF_8)
        val auth = if (token != null) "Authorization: Bearer $token\r\n" else ""
        return request(
            port,
            "POST $path HTTP/1.1\r\n$auth" +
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
    fun `presence metadata is only observed on authenticated requests including USB`() {
        val contacts = mutableListOf<Pair<String, Map<String, String>>>()
        val server = SessionServer(0, { computersOf("secret-token") }, FakeCommands(),
            authenticatedContact = { computer, headers, _ -> contacts += computer.id to headers })
        server.start()
        try {
            val port = actualPort(server)
            val metadata = "X-Telescope-Version: 5.1.4\r\nX-Telescope-Addresses: 192.168.1.20\r\nX-Telescope-Presence: 1\r\n"
            assertEquals(200, request(port, "GET /v1/hello HTTP/1.1\r\n$metadata\r\n").status)
            assertTrue(contacts.isEmpty())
            assertEquals(401, request(port, "GET /v1/ping HTTP/1.1\r\nAuthorization: Bearer wrong\r\n$metadata\r\n").status)
            assertTrue(contacts.isEmpty())
            val response = request(port, "GET /v1/ping HTTP/1.1\r\nAuthorization: Bearer secret-token\r\n$metadata\r\n")
            assertEquals(200, response.status)
            assertTrue(response.body.contains("\"presence\":1"))
            assertEquals("5.1.4", contacts.single().second["x-telescope-version"])
            assertEquals(200, get(port, "/v1/ping", "secret-token").status)
            assertFalse(contacts.last().second.containsKey("x-telescope-version"))
        } finally {
            server.stop()
        }
    }

    @Test
    fun `port constants, dev-build old-port policy, and busy-port reporting work as expected`() {
        assertEquals(7480, SessionServer.DEFAULT_PORT, "default port")
        assertEquals(listOf(8765, 8766), SessionServer.OLD_PORTS, "old ports")
        assertEquals(SessionServer.OLD_PORTS, SessionServer.oldPortsFor("release"), "release old ports")
        assertEquals(SessionServer.OLD_PORTS, SessionServer.oldPortsFor("debug"), "debug old ports")
        assertEquals(emptyList<Int>(), SessionServer.oldPortsFor("dev"), "dev build skips old ports")

        ServerSocket(0).use { holder ->
            val busy = SessionServer(holder.localPort, { computersOf("t") }, FakeCommands())
            busy.start()
            assertFalse(busy.listening, "busy port not listening")
            assertTrue(busy.portBusy, "busy port reported")
        }
        val free = SessionServer(0, { computersOf("t") }, FakeCommands())
        free.start()
        try {
            assertTrue(free.listening, "free port listening")
            assertFalse(free.portBusy, "free port not busy")
        } finally {
            free.stop()
        }
    }

    @Test
    fun `old port answers hello and replies 426 on ping and session, naming only authenticated pings`() {
        val knocks = mutableListOf<String?>()
        val commands = FakeCommands()
        val server = SessionServer(0, { computersOf("secret-token") }, commands, oldPort = true, onOldPortContact = { knocks += it })
        server.start()
        try {
            val port = actualPort(server)
            val hello = get(port, "/v1/hello", null)
            assertEquals(200, hello.status, "old port hello")
            assertTrue(hello.body.contains("phone-1"), hello.body)
            assertEquals(426, get(port, "/v1/ping", "wrong-token").status, "wrong token ping")
            assertEquals(426, get(port, "/v1/ping", null).status, "unauth ping")
            assertEquals(426, post(port, "/v1/session", "secret-token", """{"action":"start"}""").status, "session start")
            assertEquals(listOf<String?>(), knocks, "no knock recorded before authenticated ping")
            assertEquals(426, get(port, "/v1/ping", "secret-token").status, "auth ping")
            assertEquals(listOf<String?>("PC 0"), knocks, "authenticated ping names computer")
            assertTrue(commands.calls.none { it == "start" || it == "stop" }, "an old port never starts anything")
        } finally {
            server.stop()
        }
    }

    @Test
    fun `old ports enforce Local only on hello like the main port`() {
        val direct = SessionServer(0, { computersOf("t") }, FakeCommands(), localOnly = { true }, isUsbPeer = { false }, oldPort = true)
        direct.start()
        try {
            assertEquals(403, get(actualPort(direct), "/v1/hello", null).status, "oldPort=true localOnly")
        } finally {
            direct.stop()
        }

        var localOnly = true
        val viaFactory = SessionServer.forOldPort(0, { computersOf("t") }, FakeCommands(), javax.net.ServerSocketFactory.getDefault(),
            localOnly = { localOnly }, onOldPortContact = {}, isUsbPeer = { false })
        viaFactory.start()
        try {
            val port = actualPort(viaFactory)
            assertEquals(403, get(port, "/v1/hello", null).status, "forOldPort localOnly on")
            localOnly = false
            assertEquals(200, get(port, "/v1/hello", null).status, "forOldPort localOnly off")
        } finally {
            viaFactory.stop()
        }
    }

    @Test
    fun `routing rejects unknown paths and wrong methods before checking auth`() {
        val table = listOf(
            Triple("GET", "/v1/ping", SessionServer.Route.Ping),
            Triple("POST", "/v1/session", SessionServer.Route.Session),
            Triple("POST", "/v1/ping", SessionServer.Route.MethodNotAllowed),
            Triple("GET", "/v1/session", SessionServer.Route.MethodNotAllowed),
            Triple("GET", "/v1/video", SessionServer.Route.NotFound),
            Triple("GET", "/", SessionServer.Route.NotFound),
        )
        for ((method, path, expected) in table) {
            assertEquals(expected, SessionServer.route(method, path), "$method $path")
        }
        withServer { port, _ ->
            assertEquals(404, get(port, "/v1/video", "secret-token").status, "unknown path 404")
            assertEquals(405, get(port, "/v1/session", "secret-token").status, "GET /v1/session 405")
            assertEquals(405, post(port, "/v1/ping", "secret-token", "{}").status, "POST /v1/ping 405")
            assertEquals(405, get(port, "/v1/session", "wrong-token").status, "wrong method checked before token")
        }
    }

    @Test
    fun `ping reports the phone's identity and state to an authorized caller`() {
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
            assertTrue(response.body.contains("\"phoneId\":\"phone-1\""), response.body)
            assertTrue(response.body.contains("\"phoneName\":\"Test phone\""), response.body)
            assertTrue(response.body.contains("\"clock_boot_ns\":123"), response.body)
            assertTrue(response.body.contains("\"clock_mono_ns\":456"), response.body)
            assertTrue(response.body.contains("\"streaming\":true"), response.body)
            assertTrue(response.body.contains("\"localOnly\":true"), response.body)
            assertTrue(response.body.contains("\"protocol\":${SessionServer.PROTOCOL_VERSION}"), response.body)
        }
    }

    @Test
    fun `auth rejects missing, wrong, unpaired, and rotated tokens`() {
        withServer { port, commands ->
            val cases = listOf(
                "wrong token ping" to get(port, "/v1/ping", "wrong-token").status,
                "absent token ping" to get(port, "/v1/ping", null).status,
                "wrong token session" to post(port, "/v1/session", "wrong-token", "{\"action\":\"start\"}").status,
                "absent token session" to post(port, "/v1/session", null, "{\"action\":\"start\"}").status,
            )
            for ((label, status) in cases) assertEquals(401, status, label)
            assertFalse(commands.calls.contains("start"), "unauthorized start ignored")
        }
        withServer(token = null) { port, _ ->
            assertEquals(401, get(port, "/v1/ping", "any-token").status, "unpaired ping")
            assertEquals(401, post(port, "/v1/session", "any-token", "{\"action\":\"stop\"}").status, "unpaired session")
        }
        var token: String? = "first-token"
        val rotating = SessionServer(0, { computersOf(token) }, FakeCommands())
        rotating.start()
        try {
            val port = actualPort(rotating)
            assertEquals(200, get(port, "/v1/ping", "first-token").status, "initial token")
            token = "second-token"
            assertEquals(401, get(port, "/v1/ping", "first-token").status, "old token rejected immediately")
            assertEquals(200, get(port, "/v1/ping", "second-token").status, "new token accepted immediately")
        } finally {
            rotating.stop()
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
                out.write(("POST /v1/session HTTP/1.1\r\nAuthorization: Bearer secret-token\r\n" +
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
    fun `session start and stop pass size, rate, and codec to camera commands`() {
        withServer { port, commands ->
            assertEquals(200, post(port, "/v1/session", "secret-token", "{\"action\":\"start\"}").status, "plain start")
            assertEquals(200, post(port, "/v1/session", "secret-token", "{\"action\":\"stop\"}").status, "stop")
            assertEquals(200, post(port, "/v1/session", "secret-token", "{\"action\":\"start\",\"width\":1920,\"height\":1080,\"fps\":60}").status, "sized start")
            assertEquals(200, post(port, "/v1/session", "secret-token", "{\"action\":\"start\",\"width\":1920,\"height\":1080,\"fps\":30,\"codec\":\"h264\"}").status, "codec start")
            assertEquals(listOf("start", "stop", "start", "start"), commands.calls)
            assertEquals(
                listOf(null, StreamOpening(1920, 1080, 60), StreamOpening(1920, 1080, 30, codec = "h264")),
                commands.openings,
            )
        }
    }

    @Test
    fun `command refusals and unknown actions report ok false without unintended camera calls`() {
        val commands = FakeCommands(startResult = ControlResult(ok = false, error = "no_camera_permission"))
        withServer(commands = commands) { port, _ ->
            val refusal = post(port, "/v1/session", "secret-token", "{\"action\":\"start\"}")
            assertEquals(200, refusal.status, "refusal HTTP 200")
            assertTrue(refusal.body.contains("\"ok\":false"), refusal.body)
            assertTrue(refusal.body.contains("no_camera_permission"), refusal.body)
        }
        withServer { port, fresh ->
            val unknown = post(port, "/v1/session", "secret-token", "{\"action\":\"selfdestruct\"}")
            assertEquals(200, unknown.status, "unknown action HTTP 200")
            assertTrue(unknown.body.contains("unknown action"), unknown.body)
            assertEquals(emptyList<String>(), fresh.calls)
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
    fun `multi-computer auth identifies callers and unpair revokes only the requester`() {
        val commands = FakeCommands()
        val server = SessionServer(0, { computersOf("desk-token", "laptop-token") }, commands)
        server.start()
        try {
            val port = actualPort(server)
            assertEquals(200, get(port, "/v1/ping", "desk-token").status, "desk ping")
            assertEquals(200, get(port, "/v1/ping", "laptop-token").status, "laptop ping")
            assertEquals(401, get(port, "/v1/ping", "someone-else").status, "unknown ping")

            commands.callers.clear()
            post(port, "/v1/session", "laptop-token", "{\"action\":\"start\"}")
            post(port, "/v1/session", "desk-token", "{\"action\":\"stop\"}")
            get(port, "/v1/ping", "laptop-token")
            get(port, "/v1/hello", null)
            assertEquals(listOf("pc-1", "pc-0", "pc-1", null), commands.callers, "callers tracked per route")

            assertEquals(200, post(port, "/v1/unpair", "laptop-token", "{}").status, "laptop unpair")
            assertEquals(listOf("pc-1"), commands.unpaired, "only requester unpaired")
            assertEquals(401, post(port, "/v1/unpair", "unknown", "{}").status, "unknown unpair rejected")
            assertEquals(listOf("pc-1"), commands.unpaired, "rejected unpair does not add entry")
        } finally {
            server.stop()
        }
    }

    @Test
    fun `stream ownership enforces exclusivity, reports owner name, and clears on unpair`() {
        val busyCommands = FakeCommands(startResult = StreamOwner.busyOther(PairedComputer("pc-9", "Office PC", "t", 0L)))
        withServer(commands = busyCommands) { port, _ ->
            val body = post(port, "/v1/session", "secret-token", "{\"action\":\"start\"}").body
            assertTrue(body.contains("\"error\":\"busy_other\""), body)
            assertTrue(body.contains("\"computer\":\"Office PC\""), body)
        }

        val ownedCommands = FakeCommands(snapshot = FakeCommands().snapshot.copy(streaming = true, streamingFor = "Office PC"))
        withServer(commands = ownedCommands) { port, _ ->
            assertTrue(get(port, "/v1/ping", "secret-token").body.contains("\"streamingFor\":\"Office PC\""), "other owner named")
        }
        withServer { port, _ ->
            assertFalse(get(port, "/v1/ping", "secret-token").body.contains("streamingFor"), "no streamingFor when unowned")
        }

        val desk = PairedComputer("desk", "Desk", "a", 0L)
        val laptop = PairedComputer("laptop", "Laptop", "b", 0L)
        val both = PairedComputerList(listOf(desk, laptop))
        assertEquals(desk, StreamOwner.other("desk", laptop, both), "other paired computer")
        assertEquals(null, StreamOwner.other("desk", desk, both), "same computer")
        assertEquals(null, StreamOwner.other(null, laptop, both), "phone-started stream")
        assertEquals(null, StreamOwner.other("desk", null, both), "phone itself")
        assertEquals(null, StreamOwner.other("desk", laptop, PairedComputerList(listOf(laptop))), "owner unpaired")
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
    fun `Local only restricts non-USB peers to ping and unpair while USB and non-local allow all`() {
        withServer(localOnly = true, overUsb = false) { port, commands ->
            assertEquals(403, post(port, "/v1/session", "secret-token", "{\"action\":\"start\"}").status, "localOnly Wi-Fi session")
            assertEquals(403, get(port, "/v1/hello", null).status, "localOnly Wi-Fi hello")
            assertEquals(200, get(port, "/v1/ping", "secret-token").status, "localOnly Wi-Fi ping")
            assertEquals(401, get(port, "/v1/ping", "wrong").status, "localOnly Wi-Fi bad ping")
            assertEquals(200, post(port, "/v1/unpair", "secret-token", "{}").status, "localOnly Wi-Fi unpair")
            assertFalse(commands.calls.contains("start"), "localOnly Wi-Fi must not start")
        }
        withServer(localOnly = true, overUsb = true) { port, commands ->
            assertEquals(200, get(port, "/v1/hello", null).status, "localOnly USB hello")
            assertEquals(200, post(port, "/v1/session", "secret-token", "{\"action\":\"start\"}").status, "localOnly USB start")
            assertTrue(commands.calls.contains("start"), "localOnly USB starts")
        }
        withServer(localOnly = false, overUsb = false) { port, commands ->
            assertEquals(200, post(port, "/v1/session", "secret-token", "{\"action\":\"start\"}").status, "Wi-Fi allowed when localOnly off")
            assertEquals(listOf("start"), commands.calls)
        }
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
