package com.telescope

import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertFalse
import org.junit.jupiter.api.Assertions.assertNotEquals
import org.junit.jupiter.api.Assertions.assertNull
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test
import java.net.ServerSocket
import java.net.Socket
import java.nio.charset.StandardCharsets

class PairRequestsTest {
    private val cert = "ab".repeat(32)
    private val computerNonce = "0123456789abcdef0123456789abcdef"
    private val computer = PairRequests.NewComputer("computer-1", "Desk", "token-0123456789abcdef", listOf("192.168.1.20"))

    private var now = 1_000_000L
    private var ids = 0
    private val requests = PairRequests({ now }, { "%032x".format(++ids) }).apply { setInFront(true) }

    private fun open(): PairRequests.Opened.Ok = requests.open(computer, PairCode.commit(computerNonce)) as PairRequests.Opened.Ok

    // A request with its code showing
    private fun shown(): String = open().session.also { assertTrue(requests.reveal(it, computerNonce, cert, "phone-1")) }

    @Test
    fun `the code is the same digits the desktop works out`() {
        // The vector net_pair.rs checks too
        assertEquals("435970", PairCode.code(cert, "phone-1", "computer-1", "token-0123456789abcdef", computerNonce, "fedcba9876543210fedcba9876543210"))
        assertEquals("ca8e35833321dd36b2bbb6637d2d379ae0048cf930983d87c4e8d5fe5813ad0a", PairCode.commit(computerNonce))
        assertEquals("435 970", PairCode.shown("435970"))
    }

    @Test
    fun `another certificate, token or nonce gives another code`() {
        val code = PairCode.code(cert, "phone-1", "computer-1", "t".repeat(16), computerNonce, computerNonce)
        assertNotEquals(code, PairCode.code("cd".repeat(32), "phone-1", "computer-1", "t".repeat(16), computerNonce, computerNonce))
        assertNotEquals(code, PairCode.code(cert, "phone-1", "computer-1", "u".repeat(16), computerNonce, computerNonce))
        assertNotEquals(code, PairCode.code(cert, "phone-1", "computer-1", "t".repeat(16), computerNonce, "f".repeat(32)))
    }

    @Test
    fun `nothing is taken while the app isn't in front`() {
        requests.setInFront(false)
        assertEquals(PairRequests.Opened.Refused("closed"), requests.open(computer, PairCode.commit(computerNonce)))
    }

    @Test
    fun `one request at a time`() {
        open()
        assertEquals(PairRequests.Opened.Refused("busy"), requests.open(computer, PairCode.commit(computerNonce)))
    }

    @Test
    fun `the prompt shows only once the computer's nonce matches its commitment`() {
        val session = open().session
        assertNull(requests.prompt())
        assertTrue(requests.reveal(session, computerNonce, cert, "phone-1"))
        val prompt = requests.prompt()!!
        assertEquals("Desk", prompt.computerName)
        assertEquals(PairCode.code(cert, "phone-1", "computer-1", computer.token, computerNonce, "%032x".format(2)), prompt.code)
        assertFalse(requests.reveal(session, computerNonce, cert, "phone-1"), "a second reveal can't change the code")
    }

    @Test
    fun `a nonce that doesn't match the commitment ends the request`() {
        val session = open().session
        assertFalse(requests.reveal(session, "f".repeat(32), cert, "phone-1"))
        assertNull(requests.prompt())
        assertEquals(PairRequests.Outcome.Failed, requests.await(session, 0))
    }

    @Test
    fun `accept stores the computer before the desktop hears it`() {
        val session = shown()
        var stored: PairRequests.NewComputer? = null
        assertTrue(requests.accept(session) {
            assertEquals(PairRequests.Outcome.Pending, requests.await(session, 0))
            stored = it
        })
        assertEquals(computer, stored)
        assertEquals(PairRequests.Outcome.Accepted, requests.await(session, 0))
        assertTrue(requests.open(computer, PairCode.commit(computerNonce)) is PairRequests.Opened.Ok, "no wait after an accept")
    }

    @Test
    fun `accept needs the code to have been shown`() {
        val session = open().session
        assertFalse(requests.accept(session) { error("stored without a code") })
    }

    @Test
    fun `a decline makes the next request wait`() {
        val session = shown()
        requests.decline(session)
        assertEquals(PairRequests.Outcome.Declined, requests.await(session, 0))
        assertEquals(PairRequests.Opened.Refused("wait", 10), requests.open(computer, PairCode.commit(computerNonce)))
        now += PairRequests.SHORT_WAIT_MS
        assertTrue(requests.open(computer, PairCode.commit(computerNonce)) is PairRequests.Opened.Ok)
    }

    @Test
    fun `three in a row without an accept wait two minutes`() {
        repeat(3) {
            requests.decline(shown())
            now += PairRequests.SHORT_WAIT_MS
        }
        val refused = requests.open(computer, PairCode.commit(computerNonce)) as PairRequests.Opened.Refused
        assertEquals("wait", refused.error)
        assertEquals(110, refused.seconds)
    }

    @Test
    fun `a quiet while forgets earlier declines`() {
        repeat(2) {
            requests.decline(shown())
            now += PairRequests.SHORT_WAIT_MS
        }
        now += PairRequests.QUIET_RESET_MS
        requests.decline(shown())
        assertEquals(PairRequests.Opened.Refused("wait", 10), requests.open(computer, PairCode.commit(computerNonce)))
    }

    @Test
    fun `a request never revealed or never answered expires and counts as one`() {
        val unrevealed = open().session
        now += PairRequests.REVEAL_MS + 1
        requests.tick()
        assertEquals(PairRequests.Outcome.Expired, requests.await(unrevealed, 0))
        now += PairRequests.SHORT_WAIT_MS
        val unanswered = shown()
        now += PairRequests.ANSWER_MS + 1
        assertEquals(PairRequests.Outcome.Expired, requests.await(unanswered, 0))
        assertNull(requests.prompt())
        assertTrue(requests.open(computer, PairCode.commit(computerNonce)) is PairRequests.Opened.Refused)
    }

    @Test
    fun `leaving the screen or the computer's cancel takes the prompt down`() {
        var changes = 0
        requests.listener = { changes++ }
        val first = shown()
        assertEquals(1, changes)
        requests.leftScreen()
        assertEquals(2, changes)
        assertEquals(PairRequests.Outcome.Cancelled, requests.await(first, 0))
        now += PairRequests.SHORT_WAIT_MS
        val second = shown()
        requests.cancel(second)
        assertEquals(PairRequests.Outcome.Cancelled, requests.await(second, 0))
        assertNull(requests.prompt())
    }

    @Test
    fun `an unknown session is not pending`() {
        assertEquals(PairRequests.Outcome.Unknown, requests.await("nope", 0))
    }

    @Test
    fun `a request's fields are bounded and the address it came from goes first`() {
        val params = mapOf("computer_id" to "c1", "computer_name" to "Desk", "token" to "t".repeat(32), "addresses" to "192.168.1.5, 100.64.0.2")
        assertEquals(listOf("192.168.1.9", "192.168.1.5", "100.64.0.2"), SessionServer.newComputer(params, "192.168.1.9")!!.addresses)
        assertEquals(listOf("192.168.1.5", "100.64.0.2"), SessionServer.newComputer(params, "127.0.0.1")!!.addresses)
        assertNull(SessionServer.newComputer(params + ("token" to "short"), null))
        assertNull(SessionServer.newComputer(params + ("computer_id" to ""), null))
        assertNull(SessionServer.newComputer(params + ("addresses" to "not-an-ip"), null))
        assertNull(SessionServer.newComputer(params + ("computer_name" to "x".repeat(65)), null))
    }

    // ── Over HTTP ────────────────────────────────────────────────────────

    private class Commands : SessionCommands {
        override fun start(opening: StreamOpening?, computer: PairedComputer?) = ControlResult(ok = true)
        override fun stop(computer: PairedComputer?) = ControlResult(ok = true)
        override fun snapshot(computer: PairedComputer?) = SessionSnapshot(SessionServer.PROTOCOL_VERSION, false, false, false, "phone-1", "Test phone")
        override fun unpair(computer: PairedComputer) {}
    }

    private fun withServer(overUsb: Boolean = false, localOnly: Boolean = false, block: (Int) -> Unit) {
        val server = SessionServer(0, { PairedComputerList() }, Commands(), isUsbPeer = { overUsb }, localOnly = { localOnly },
            pairing = requests, certSha256 = { cert }, pairable = { true })
        server.start()
        try {
            val field = SessionServer::class.java.getDeclaredField("serverSocket").apply { isAccessible = true }
            block((field.get(server) as ServerSocket).localPort)
        } finally {
            server.stop()
        }
    }

    private fun send(port: Int, method: String, path: String, body: String = ""): Pair<Int, String> {
        Socket("127.0.0.1", port).use { socket ->
            socket.soTimeout = 3_000
            val bytes = body.toByteArray(StandardCharsets.UTF_8)
            val head = if (method == "POST") "Content-Type: application/json\r\nContent-Length: ${bytes.size}\r\n" else ""
            socket.getOutputStream().apply { write("$method $path HTTP/1.1\r\n$head\r\n$body".toByteArray(StandardCharsets.UTF_8)); flush() }
            val text = socket.getInputStream().readBytes().toString(StandardCharsets.UTF_8)
            val split = text.indexOf("\r\n\r\n")
            return text.substring(0, split).lineSequence().first().split(" ")[1].toInt() to text.substring(split + 4)
        }
    }

    private fun field(json: String, key: String): String? = Regex("\"$key\":\"?([^\",}]*)").find(json)?.groupValues?.get(1)

    @Test
    fun `a computer pairs over HTTP once the person accepts`() = withServer { port ->
        val request = """{"computer_id":"computer-1","computer_name":"Desk","token":"token-0123456789abcdef","addresses":"192.168.1.20","commit":"${PairCode.commit(computerNonce)}"}"""
        val (status, opened) = send(port, "POST", "/v1/pair/request", request)
        assertEquals(200, status)
        val session = field(opened, "session")!!
        assertEquals("%032x".format(2), field(opened, "nonce"))
        assertEquals("true", field(send(port, "POST", "/v1/pair/reveal", """{"session":"$session","nonce":"$computerNonce"}""").second, "ok"))
        assertEquals(PairCode.code(cert, "phone-1", "computer-1", "token-0123456789abcdef", computerNonce, "%032x".format(2)), requests.prompt()!!.code)
        requests.accept(session) {}
        assertEquals("accepted", field(send(port, "POST", "/v1/pair/wait", """{"session":"$session"}""").second, "state"))
    }

    @Test
    fun `a refused request says why`() = withServer { port ->
        requests.setInFront(false)
        val request = """{"computer_id":"c","computer_name":"Desk","token":"token-0123456789abcdef","commit":"${PairCode.commit(computerNonce)}"}"""
        val (status, body) = send(port, "POST", "/v1/pair/request", request)
        assertEquals(200, status)
        assertEquals("false", field(body, "ok"))
        assertEquals("closed", field(body, "error"))
        assertEquals(400, send(port, "POST", "/v1/pair/request", """{"computer_id":"c"}""").first)
    }

    @Test
    fun `Local only keeps pairing off the network`() = withServer(localOnly = true) { port ->
        assertEquals(403, send(port, "POST", "/v1/pair/request", "{}").first)
    }

    @Test
    fun `whether the app is in front is only told over USB`() {
        withServer(overUsb = false) { port -> assertNull(field(send(port, "GET", "/v1/hello").second, "pairable")) }
        withServer(overUsb = true) { port -> assertEquals("true", field(send(port, "GET", "/v1/hello").second, "pairable")) }
    }
}
