package com.telescope

import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertFalse
import org.junit.jupiter.api.Assertions.assertNotEquals
import org.junit.jupiter.api.Assertions.assertNull
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test
import java.net.Inet4Address
import java.net.NetworkInterface
import java.net.ServerSocket
import java.net.Socket
import java.nio.charset.StandardCharsets
import kotlin.concurrent.thread

class PairRequestsTest {
    private val cert = "ab".repeat(32)
    private val computerNonce = "0123456789abcdef0123456789abcdef"
    private val token = "token-0123456789abcdef"
    private val computer = PairRequests.NewComputer("computer-1", "Desk", PairCode.tokenHash(token), listOf("192.168.1.20"))
    private val desk = "192.168.1.20"

    private var now = 1_000_000L
    private var ids = 0
    private val requests = PairRequests({ now }, { "%032x".format(++ids) }).apply { setInFront(true) }

    private fun open(from: String = desk): PairRequests.Opened.Ok =
        requests.open(computer, PairCode.commit(computerNonce), from) as PairRequests.Opened.Ok

    private fun refusal(from: String = desk) = requests.open(computer, PairCode.commit(computerNonce), from) as? PairRequests.Opened.Refused

    // A request with its code revealed but not drawn yet
    private fun revealed(from: String = desk): String = open(from).session.also { assertTrue(requests.reveal(it, computerNonce, cert, "phone-1")) }

    // A request whose prompt has been on screen long enough for Accept to count
    private fun shown(from: String = desk): String = revealed(from).also {
        requests.shown(it)
        now += PairRequests.ACCEPT_DELAY_MS
    }

    // A request that ends without pairing, the computer's cancel, from that address
    private fun cancelled(from: String) = requests.cancel(open(from).session)

    @Test
    fun `the code is the same digits the desktop works out`() {
        // The vector net_pair.rs checks too
        assertEquals("435970", PairCode.code(cert, "phone-1", "computer-1", PairCode.tokenHash(token), computerNonce, "fedcba9876543210fedcba9876543210"))
        assertEquals("ca8e35833321dd36b2bbb6637d2d379ae0048cf930983d87c4e8d5fe5813ad0a", PairCode.commit(computerNonce))
        assertEquals("435 970", PairCode.shown("435970"))
    }

    @Test
    fun `another certificate, token or nonce gives another code`() {
        val t = PairCode.tokenHash("t".repeat(16))
        val code = PairCode.code(cert, "phone-1", "computer-1", t, computerNonce, computerNonce)
        assertNotEquals(code, PairCode.code("cd".repeat(32), "phone-1", "computer-1", t, computerNonce, computerNonce))
        assertNotEquals(code, PairCode.code(cert, "phone-1", "computer-1", PairCode.tokenHash("u".repeat(16)), computerNonce, computerNonce))
        assertNotEquals(code, PairCode.code(cert, "phone-1", "computer-1", t, computerNonce, "f".repeat(32)))
    }

    @Test
    fun `nothing is taken while the app isn't in front, and the refusal says no more`() {
        requests.setInFront(false)
        assertEquals(PairRequests.Opened.Refused("unavailable"), refusal())
    }

    @Test
    fun `one request at a time, and another computer isn't told why`() {
        open()
        assertEquals(PairRequests.Opened.Refused("unavailable"), refusal("192.168.1.30"))
    }

    @Test
    fun `the prompt shows only once the computer's nonce matches its commitment`() {
        val session = open().session
        assertNull(requests.prompt())
        assertTrue(requests.reveal(session, computerNonce, cert, "phone-1"))
        val prompt = requests.prompt()!!
        assertEquals("Desk" to "computer-1", prompt.computerName to prompt.claim.computerId)
        assertEquals(PairCode.code(cert, "phone-1", "computer-1", computer.tokenSha256, computerNonce, "%032x".format(2)), prompt.code)
        assertFalse(requests.reveal(session, computerNonce, cert, "phone-1"), "a second reveal can't change the code")
    }

    @Test
    fun `a nonce that doesn't match the commitment ends the request`() {
        val session = open().session
        assertFalse(requests.reveal(session, "f".repeat(32), cert, "phone-1"))
        assertNull(requests.prompt())
        assertEquals(PairRequests.Outcome.Failed, requests.await(session, 0))
    }

    // ── Both sides confirm ───────────────────────────────────────────────

    @Test
    fun `pairing takes Accept here and Codes match on the computer, in either order`() {
        val first = shown()
        var stored: Pair<PairRequests.NewComputer, String>? = null
        assertEquals(PairRequests.Answer.WaitingForComputer, requests.accept(first) { c, t -> stored = c to t })
        assertNull(stored, "nothing is stored on Accept alone")
        assertNull(requests.prompt(), "the prompt goes once it's accepted")
        assertEquals(PairRequests.Outcome.Pending, requests.await(first, 0))
        assertTrue(requests.confirm(first, token))
        assertEquals(computer to token, stored)
        assertEquals(PairRequests.Outcome.Accepted, requests.await(first, 0))

        val second = shown()
        assertTrue(requests.confirm(second, token))
        assertEquals(PairRequests.Outcome.Pending, requests.await(second, 0), "Codes match alone pairs nothing")
        var storedBeforeHeard = false
        assertEquals(PairRequests.Answer.Paired, requests.accept(second) { _, _ ->
            storedBeforeHeard = requests.await(second, 0) == PairRequests.Outcome.Pending
        })
        assertTrue(storedBeforeHeard, "the computer hears accepted only once the phone holds its token")
        assertEquals(PairRequests.Outcome.Accepted, requests.await(second, 0))
    }

    @Test
    fun `a token other than the one the request committed to ends it`() {
        val session = shown()
        requests.accept(session) { _, _ -> error("stored with the wrong token") }
        assertFalse(requests.confirm(session, "someone-else-0123456789"))
        assertEquals(PairRequests.Outcome.Failed, requests.await(session, 0))
    }

    @Test
    fun `accept and confirm need the code to have been shown`() {
        val session = open().session
        assertEquals(PairRequests.Answer.Gone, requests.accept(session) { _, _ -> error("stored without a code") })
        assertFalse(requests.confirm(session, token))
    }

    @Test
    fun `Accept in the prompt's first moment on screen doesn't count`() {
        val session = revealed()
        assertEquals(PairRequests.Answer.TooSoon, requests.accept(session) { _, _ -> error("accepted before it was drawn") })
        requests.shown(session)
        now += PairRequests.ACCEPT_DELAY_MS - 50
        assertFalse(requests.acceptable(session))
        assertEquals(PairRequests.Answer.TooSoon, requests.accept(session) { _, _ -> error("accepted too soon") })
        assertEquals(session, requests.prompt()?.session, "the prompt is still up")
        now += 50
        assertTrue(requests.acceptable(session))
        assertEquals(PairRequests.Answer.WaitingForComputer, requests.accept(session) { _, _ -> })
    }

    // ── Stale prompts ────────────────────────────────────────────────────

    @Test
    fun `leaving the screen cancels at once and nothing is accepted after`() {
        var changes = 0
        requests.listener = { changes++ }
        val session = shown()
        assertEquals(1, changes)
        requests.leave()
        assertEquals(2, changes)
        assertEquals(PairRequests.Outcome.Cancelled, requests.await(session, 0))
        assertEquals(PairRequests.Answer.Gone, requests.accept(session) { _, _ -> error("accepted after leaving") })
        assertFalse(requests.inFront)
    }

    @Test
    fun `a request opened in front can't be revealed or confirmed once the app left`() {
        val unrevealed = open().session
        requests.leave()
        requests.setInFront(true)
        assertFalse(requests.reveal(unrevealed, computerNonce, cert, "phone-1"), "it was cancelled with the app")
        now += PairRequests.SHORT_WAIT_MS

        val accepted = shown()
        requests.accept(accepted) { _, _ -> error("stored after leaving") }
        requests.leave()
        assertFalse(requests.confirm(accepted, token))
    }

    @Test
    fun `a tap after the deadline is too late even before the timer has run`() {
        val session = shown()
        now += PairRequests.ANSWER_MS + 1
        assertEquals(PairRequests.Answer.Gone, requests.accept(session) { _, _ -> error("stored after the deadline") })
        assertEquals(PairRequests.Outcome.Expired, requests.await(session, 0))
    }

    @Test
    fun `the computer's cancel takes the prompt down`() {
        val session = shown()
        requests.cancel(session)
        assertEquals(PairRequests.Outcome.Cancelled, requests.await(session, 0))
        assertNull(requests.prompt())
    }

    // ── Who waits ────────────────────────────────────────────────────────

    @Test
    fun `a decline makes that computer wait, not the others`() {
        requests.decline(shown())
        assertEquals(PairRequests.Opened.Refused("wait", 10), refusal())
        assertTrue(requests.open(computer, PairCode.commit(computerNonce), "192.168.1.30") is PairRequests.Opened.Ok)
    }

    @Test
    fun `a request never revealed only holds up the one who sent it`() {
        repeat(5) {
            now += PairRequests.LONG_WAIT_MS
            open("192.168.1.66")
            now += PairRequests.REVEAL_MS + 1
            requests.tick()
        }
        assertEquals("wait", refusal("192.168.1.66")?.error)
        assertTrue(requests.open(computer, PairCode.commit(computerNonce), desk) is PairRequests.Opened.Ok)
    }

    @Test
    fun `a request ended before its prompt was drawn never pauses anyone else`() {
        // Request, reveal, then cancel or a wrong token, before the phone draws the prompt: over and over, from one address
        repeat(6) {
            now += PairRequests.LONG_WAIT_MS
            val session = revealed("192.168.1.66")
            if (it % 2 == 0) requests.cancel(session) else requests.confirm(session, "wrong-token-0123456789")
        }
        assertEquals("wait", refusal("192.168.1.66")?.error)
        assertTrue(requests.open(computer, PairCode.commit(computerNonce), desk) is PairRequests.Opened.Ok)
    }

    @Test
    fun `prompts that ran out on screen count for everyone, ones never drawn don't`() {
        for (from in listOf("192.168.1.31", "192.168.1.32", "192.168.1.33")) {
            revealed(from)
            now += PairRequests.ANSWER_MS + 1
            requests.tick()
        }
        requests.cancel(open("192.168.1.40").session)
        now += PairRequests.LONG_WAIT_MS
        for (from in listOf("192.168.1.41", "192.168.1.42", "192.168.1.43")) {
            shown(from)
            now += PairRequests.ANSWER_MS + 1
            requests.tick()
        }
        assertEquals(PairRequests.Opened.Refused("unavailable"), refusal())
    }

    @Test
    fun `addresses whose wait is over are forgotten before one still waiting`() {
        repeat(3) {
            cancelled(desk)
            now += PairRequests.SHORT_WAIT_MS
        }
        val left = refusal()!!.seconds
        repeat(PairRequests.REQUESTERS - 1) { cancelled("10.0.${it / 200}.${it % 200}") }
        now += PairRequests.SHORT_WAIT_MS
        cancelled("10.1.0.1")
        assertEquals(PairRequests.Opened.Refused("wait", left - 10), refusal(), "the 65th address didn't wipe this wait")
    }

    @Test
    fun `three prompts turned down in a row pause everyone for two minutes`() {
        for (from in listOf("192.168.1.31", "192.168.1.32", "192.168.1.33")) requests.decline(shown(from))
        assertEquals(PairRequests.Opened.Refused("unavailable"), refusal())
        now += PairRequests.LONG_WAIT_MS
        assertTrue(requests.open(computer, PairCode.commit(computerNonce), desk) is PairRequests.Opened.Ok)
    }

    @Test
    fun `the same computer turned down three times waits two minutes`() {
        repeat(3) {
            requests.decline(shown())
            now += PairRequests.SHORT_WAIT_MS
        }
        assertEquals(PairRequests.Opened.Refused("wait", 110), refusal())
    }

    @Test
    fun `a quiet while forgets earlier declines`() {
        repeat(2) {
            requests.decline(shown())
            now += PairRequests.SHORT_WAIT_MS
        }
        now += PairRequests.QUIET_RESET_MS
        requests.decline(shown())
        assertEquals(PairRequests.Opened.Refused("wait", 10), refusal())
    }

    @Test
    fun `pairing clears that computer's wait`() {
        requests.decline(shown())
        now += PairRequests.SHORT_WAIT_MS
        val session = shown()
        requests.accept(session) { _, _ -> }
        requests.confirm(session, token)
        assertTrue(requests.open(computer, PairCode.commit(computerNonce), desk) is PairRequests.Opened.Ok, "no wait after pairing")
    }

    @Test
    fun `an unknown session is not pending`() {
        assertEquals(PairRequests.Outcome.Unknown, requests.await("nope", 0))
    }

    // ── A computer this phone has already ────────────────────────────────

    @Test
    fun `the prompt says again only to a computer that shows it was paired before`() {
        val hash = PairCode.tokenHash(token)
        fun kind(proof: String, vararg paired: PairedComputer) = PairRequests.Prompt("s", computer.copy(proof = proof).claim, "Desk", "123456")
            .kind(PairedComputerList(paired.toList()), "phone-1", cert)
        val desk = PairedComputer("computer-1", "Desk", "old-token", 0L)
        val proof = samePairingProof("old-token", "phone-1", cert, "computer-1", hash)
        assertEquals(PairRequests.Kind.Again, kind(proof, desk))
        assertEquals(PairRequests.Kind.Unproven, kind("", desk))
        assertEquals(PairRequests.Kind.Unproven, kind(samePairingProof("another-token", "phone-1", cert, "computer-1", hash), desk))
        assertEquals(PairRequests.Kind.New, kind(proof, desk.copy(id = "computer-2")))
        assertEquals(PairRequests.Kind.Again, kind(proof, desk.copy(id = "pairing-7", sentId = "computer-1")))
    }

    @Test
    fun `a request's fields are bounded and the address it came from goes first`() {
        val params = mapOf("computer_id" to "c1", "computer_name" to "Desk", "token_sha256" to PairCode.tokenHash(token), "addresses" to "192.168.1.5, 100.64.0.2")
        assertEquals(listOf("192.168.1.9", "192.168.1.5", "100.64.0.2"), SessionServer.newComputer(params, "192.168.1.9")!!.addresses)
        assertEquals(listOf("192.168.1.5", "100.64.0.2"), SessionServer.newComputer(params, "127.0.0.1")!!.addresses)
        assertNull(SessionServer.newComputer(params + ("token_sha256" to "short"), null))
        assertNull(SessionServer.newComputer(params - "token_sha256" + ("token" to token), null), "the token itself never comes with the request")
        assertNull(SessionServer.newComputer(params + ("computer_id" to ""), null))
        assertNull(SessionServer.newComputer(params + ("proof" to "x".repeat(64)), null))
        assertEquals("ab".repeat(32), SessionServer.newComputer(params + ("proof" to "ab".repeat(32)), null)!!.claim.proof)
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
        // The test calls from loopback, so it has to say it stands for a computer on the network
        serving(SessionServer(0, { PairedComputerList() }, Commands(), isUsbPeer = { overUsb }, localOnly = { localOnly },
            pairing = requests, certSha256 = { cert }, pairable = { true }, isThisPhone = { false }), block)
    }

    private fun serving(server: SessionServer, block: (Int) -> Unit) {
        server.start()
        try {
            val field = SessionServer::class.java.getDeclaredField("serverSocket").apply { isAccessible = true }
            block((field.get(server) as ServerSocket).localPort)
        } finally {
            server.stop()
        }
    }

    private fun send(port: Int, method: String, path: String, body: String = "", host: String = "127.0.0.1",
                     protocol: Int = SessionServer.PROTOCOL_VERSION): Pair<Int, String> {
        Socket(host, port).use { socket ->
            socket.soTimeout = 20_000
            val bytes = body.toByteArray(StandardCharsets.UTF_8)
            val head = if (method == "POST") "Content-Type: application/json\r\nContent-Length: ${bytes.size}\r\nX-Telescope-Protocol: $protocol\r\n" else ""
            socket.getOutputStream().apply { write("$method $path HTTP/1.1\r\n$head\r\n$body".toByteArray(StandardCharsets.UTF_8)); flush() }
            val text = socket.getInputStream().readBytes().toString(StandardCharsets.UTF_8)
            val split = text.indexOf("\r\n\r\n")
            return text.substring(0, split).lineSequence().first().split(" ")[1].toInt() to text.substring(split + 4)
        }
    }

    private fun field(json: String, key: String): String? = Regex("\"$key\":\"?([^\",}]*)").find(json)?.groupValues?.get(1)

    private val requestBody =
        """{"computer_id":"computer-1","computer_name":"Desk","token_sha256":"${PairCode.tokenHash(token)}","addresses":"192.168.1.20","commit":"${PairCode.commit(computerNonce)}"}"""

    @Test
    fun `a computer pairs over HTTP once the person accepts and it confirms`() = withServer { port ->
        val (status, opened) = send(port, "POST", "/v1/pair/request", requestBody)
        assertEquals(200, status)
        val session = field(opened, "session")!!
        assertEquals("%032x".format(2), field(opened, "nonce"))
        assertEquals("true", field(send(port, "POST", "/v1/pair/reveal", """{"session":"$session","nonce":"$computerNonce"}""").second, "ok"))
        assertEquals(PairCode.code(cert, "phone-1", "computer-1", PairCode.tokenHash(token), computerNonce, "%032x".format(2)), requests.prompt()!!.code)
        var stored: String? = null
        requests.shown(session)
        now += PairRequests.ACCEPT_DELAY_MS
        requests.accept(session) { _, t -> stored = t }
        assertEquals("true", field(send(port, "POST", "/v1/pair/confirm", """{"session":"$session","token":"$token"}""").second, "ok"))
        assertEquals(token, stored)
        assertEquals("accepted", field(send(port, "POST", "/v1/pair/wait", """{"session":"$session"}""").second, "state"))
    }

    @Test
    fun `a refused request says no more than unavailable`() = withServer { port ->
        requests.setInFront(false)
        val (status, body) = send(port, "POST", "/v1/pair/request", requestBody)
        assertEquals(200, status)
        assertEquals("false", field(body, "ok"))
        assertEquals("unavailable", field(body, "error"))
        assertEquals(400, send(port, "POST", "/v1/pair/request", """{"computer_id":"c"}""").first)
        assertEquals(426, send(port, "POST", "/v1/pair/request", requestBody, protocol = SessionServer.PROTOCOL_VERSION - 1).first)
    }

    @Test
    fun `pairing's long waits have their own few slots and never take a paired computer's`() = withServer { port ->
        val session = field(send(port, "POST", "/v1/pair/request", requestBody).second, "session")!!
        // A wait that loses a race with the probe below tries again, until both hold a slot
        val waits = List(SessionServer.PAIR_SLOTS_PER_ADDRESS) {
            thread { while (send(port, "POST", "/v1/pair/wait", """{"session":"$session"}""").first == 503) Thread.sleep(20) }
        }
        val deadline = System.currentTimeMillis() + 5_000
        var full = 0
        while (System.currentTimeMillis() < deadline) {
            full = send(port, "POST", "/v1/pair/cancel", """{"session":"nope"}""").first
            if (full == 503) break
            Thread.sleep(50)
        }
        assertEquals(503, full, "a third pairing request from the same address waits its turn")
        assertEquals(401, send(port, "GET", "/v1/ping").first, "the session port still answers everyone else")
        requests.cancel(session)
        waits.forEach { it.join(5_000) }
    }

    @Test
    fun `Local only keeps pairing off the network`() = withServer(localOnly = true) { port ->
        assertEquals(403, send(port, "POST", "/v1/pair/request", "{}").first)
    }

    private val pairSteps = listOf("request", "reveal", "confirm", "wait", "cancel").map { "/v1/pair/$it" }

    @Test
    fun `no pairing step is answered over USB`() = withServer(overUsb = true) { port ->
        pairSteps.forEach { assertEquals(403, send(port, "POST", it, requestBody).first, it) }
        assertNull(requests.prompt())
    }

    @Test
    fun `a computer on the cable link pairs the same way, in Local only too`() =
        serving(SessionServer(0, { PairedComputerList() }, Commands(), localOnly = { true }, pairing = requests, certSha256 = { cert }, pairable = { true })) { port ->
            AccessorySession.connectToLoopback(port).use { socket -> assertTrue(post(socket, "/v1/pair/request", requestBody).contains("\"session\"")) }
            // An app calling from the phone right after is still an app on the phone
            pairSteps.forEach { assertEquals(403, send(port, "POST", it, requestBody).first, it) }
        }

    @Test
    fun `nothing is taken over the cable link while the app isn't in front`() {
        requests.setInFront(false)
        serving(SessionServer(0, { PairedComputerList() }, Commands(), pairing = requests, certSha256 = { cert })) { port ->
            AccessorySession.connectToLoopback(port).use { assertTrue(post(it, "/v1/pair/request", requestBody).contains("unavailable")) }
        }
        assertNull(requests.prompt())
    }

    @Test
    fun `each cable connection is known once and by its own port`() = ServerSocket(0, 5, java.net.InetAddress.getByName("127.0.0.1")).use { server ->
        val link = CableConnections.connect(server.localPort)
        val fromLink = server.accept()
        assertTrue(CableConnections.take(fromLink))
        assertFalse(CableConnections.take(fromLink), "good for one connection")
        val app = Socket("127.0.0.1", server.localPort)
        assertFalse(CableConnections.take(server.accept()), "an app on the phone")
        // Closed before any server asked: the next one to get that port isn't the link
        val gone = CableConnections.connect(server.localPort)
        val accepted = server.accept()
        gone.close()
        assertFalse(CableConnections.take(accepted))
        listOf(link, app).forEach { it.close() }
    }

    private fun post(socket: Socket, path: String, body: String): String {
        socket.soTimeout = 5_000
        socket.getOutputStream().apply {
            write(("POST $path HTTP/1.1\r\nContent-Type: application/json\r\nContent-Length: ${body.length}\r\n" +
                "X-Telescope-Protocol: ${SessionServer.PROTOCOL_VERSION}\r\n\r\n$body").toByteArray(StandardCharsets.UTF_8))
            flush()
        }
        return socket.getInputStream().readBytes().toString(StandardCharsets.UTF_8)
    }

    @Test
    fun `an app on the phone can't ask to pair from any of the phone's addresses`() {
        val own = NetworkInterface.getNetworkInterfaces().asSequence().filter { it.isUp }.flatMap { it.inetAddresses.asSequence() }
            .firstOrNull { it is Inet4Address && !it.isLoopbackAddress }?.hostAddress
        serving(SessionServer(0, { PairedComputerList() }, Commands(), pairing = requests, certSha256 = { cert }, pairable = { true })) { port ->
            listOfNotNull("127.0.0.1", own).forEach { host ->
                pairSteps.forEach { assertEquals(403, send(port, "POST", it, requestBody, host).first, "$host $it") }
            }
            assertNull(requests.prompt())
            // The desktop reads this through adb forward, to pair a plugged-in phone without a click
            assertEquals("true", field(send(port, "GET", "/v1/hello").second, "pairable"))
            own?.let { assertNull(field(send(port, "GET", "/v1/hello", host = it).second, "pairable")) }
        }
    }

    @Test
    fun `whether the app is in front is only told over USB`() {
        withServer(overUsb = false) { port -> assertNull(field(send(port, "GET", "/v1/hello").second, "pairable")) }
        withServer(overUsb = true) { port -> assertEquals("true", field(send(port, "GET", "/v1/hello").second, "pairable")) }
    }
}
