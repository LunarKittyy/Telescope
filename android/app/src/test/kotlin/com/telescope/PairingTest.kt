package com.telescope

import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertFalse
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test
import java.net.ConnectException
import java.net.NoRouteToHostException
import java.net.SocketTimeoutException

class PairingTest {

    private fun payload(
        version: Int = PAIRING_PROTOCOL_VERSION,
        port: String = "7479",
        candidates: String = """[{"ip":"192.168.1.42","interface":"Wi-Fi","kind":"lan"}]""",
        nonce: String = "nonce-abc",
        token: String = "token-xyz",
        computerId: String = "pc-1",
        computerName: String = "Home desktop",
    ) = """{"version":$version,"port":$port,"candidates":$candidates,"nonce":"$nonce","token":"$token",""" +
        """"computer_id":"$computerId","computer_name":"$computerName"}"""

    private fun ok(raw: String): PairingOffer {
        val parsed = parsePairingOffer(raw)
        assertTrue(parsed is PairingParse.Ok, "expected a valid payload, got $parsed")
        return (parsed as PairingParse.Ok).offer
    }

    @Test
    fun `parses a current-version payload with lan and tailscale candidates`() {
        val offer = ok(payload(candidates = """[
            {"ip":"192.168.1.42","interface":"Wi-Fi","kind":"lan"},
            {"ip":"100.90.12.34","interface":"tailscale0","kind":"tailscale"},
            {"ip":"203.0.113.7","interface":"eth9","kind":"other"}
        ]"""))

        assertEquals(PAIRING_PROTOCOL_VERSION, offer.version)
        assertEquals(7479, offer.port)
        assertEquals("nonce-abc", offer.nonce)
        assertEquals("token-xyz", offer.token)
        assertEquals(
            listOf(
                PairingCandidate("192.168.1.42", "Wi-Fi", PairingKind.LAN),
                PairingCandidate("100.90.12.34", "tailscale0", PairingKind.TAILSCALE),
                PairingCandidate("203.0.113.7", "eth9", PairingKind.OTHER),
            ),
            offer.candidates,
        )
    }

    @Test
    fun `pairs on pairing_port when the offer has one, else on port`() {
        val raw = payload(port = "8765").dropLast(1) + ""","pairing_port":7479}"""
        assertEquals(8765, ok(raw).port)
        assertEquals(7479, ok(raw).connectPort)
        // An older desktop's offer
        assertEquals(8765, ok(payload(port = "8765")).connectPort)
    }

    @Test
    fun `a removed computer's own offer over the cable is ignored and one somebody asked for isn't`() {
        val cable = """{"ip":"127.0.0.1","interface":"USB (adb)","kind":"other"}"""
        val lan = """{"ip":"192.168.1.42","interface":"Wi-Fi","kind":"lan"}"""
        fun offer(candidates: String, automatic: Boolean? = null) =
            payload(candidates = "[$candidates]").dropLast(1) + (automatic?.let { ""","automatic":$it""" } ?: "") + "}"
        val removed = setOf("pc-1")
        assertTrue(ignoresOffer(offer(cable), removed))  // a desktop from before the field
        assertTrue(ignoresOffer(offer(cable, automatic = true), removed))
        assertFalse(ignoresOffer(offer(cable, automatic = false), removed))  // picked on a desktop with no network
        assertFalse(ignoresOffer(offer("$cable,$lan"), removed))
        assertFalse(ignoresOffer(offer(cable), setOf("pc-2")))
        assertFalse(ignoresOffer(offer(cable), emptySet()))
    }

    @Test
    fun `an offer without pairing_port is from an older computer`() {
        assertTrue(ok(payload(port = "8765")).fromOlderComputer)
        assertFalse(ok(payload(port = "8765").dropLast(1) + ""","pairing_port":7479}""").fromOlderComputer)
    }

    @Test
    fun `rejects a pairing_port that is not a port`() {
        assertEquals(PairingParse.Invalid, parsePairingOffer(payload().dropLast(1) + ""","pairing_port":0}"""))
    }

    @Test
    fun `ignores unknown top-level fields`() {
        val raw = payload().dropLast(1) + ""","future":{"nested":true}}"""
        assertEquals("nonce-abc", ok(raw).nonce)
    }

    @Test
    fun `rejects other protocol versions as unsupported, not invalid`() {
        assertEquals(PairingParse.UnsupportedVersion, parsePairingOffer(payload(version = PAIRING_PROTOCOL_VERSION + 1)))
        // V1 lacks "candidates"; distinguish from parse error.
        assertEquals(
            PairingParse.UnsupportedVersion,
            parsePairingOffer("""{"version":1,"port":7479,"ips":["192.168.1.42"],"nonce":"n","token":"t"}"""),
        )
    }

    @Test
    fun `rejects malformed and non-pairing payloads`() {
        listOf(
            "",
            "not json",
            "{}",
            """{"version":$PAIRING_PROTOCOL_VERSION}""",
            "https://example.com",
        ).forEach { assertEquals(PairingParse.Invalid, parsePairingOffer(it), "for: $it") }
    }

    @Test
    fun `rejects an empty candidate list`() {
        assertEquals(PairingParse.Invalid, parsePairingOffer(payload(candidates = "[]")))
    }

    @Test
    fun `rejects candidates that are not valid IPv4 literals`() {
        listOf(
            """[{"ip":"not-an-ip","interface":"Wi-Fi","kind":"lan"}]""",
            """[{"ip":"192.168.1.256","interface":"Wi-Fi","kind":"lan"}]""",
            """[{"ip":"01.2.3.4","interface":"Wi-Fi","kind":"lan"}]""",
            """[{"ip":"192.168.1","interface":"Wi-Fi","kind":"lan"}]""",
            """[{"ip":"fe80::1","interface":"Wi-Fi","kind":"lan"}]""",
            // One bad entry taints whole batch (don't half-trust misbehaving desktop).
            """[{"ip":"192.168.1.42","interface":"Wi-Fi","kind":"lan"},
                {"ip":"nope","interface":"eth0","kind":"lan"}]""",
        ).forEach { assertEquals(PairingParse.Invalid, parsePairingOffer(payload(candidates = it)), "for: $it") }
    }

    @Test
    fun `rejects candidates with a kind this app does not know`() {
        assertEquals(
            PairingParse.Invalid,
            parsePairingOffer(payload(candidates = """[{"ip":"192.168.1.42","interface":"Wi-Fi","kind":"relay"}]""")),
        )
    }

    @Test
    fun `rejects a candidate missing the interface field`() {
        assertEquals(
            PairingParse.Invalid,
            parsePairingOffer(payload(candidates = """[{"ip":"192.168.1.42","kind":"lan"}]""")),
        )
    }

    @Test
    fun `rejects unusable ports and blank secrets`() {
        assertEquals(PairingParse.Invalid, parsePairingOffer(payload(port = "0")))
        assertEquals(PairingParse.Invalid, parsePairingOffer(payload(port = "70000")))
        assertEquals(PairingParse.Invalid, parsePairingOffer(payload(nonce = "")))
        assertEquals(PairingParse.Invalid, parsePairingOffer(payload(token = "   ")))
    }

    @Test
    fun `accepts the loopback candidate USB pairing advertises`() {
        val offer = ok(payload(candidates = """[{"ip":"127.0.0.1","interface":"USB (adb)","kind":"other"}]"""))
        assertEquals(PairingKind.OTHER, offer.candidates.single().kind)
    }

    @Test
    fun `validates IPv4 literals the same way the desktop does`() {
        listOf("0.0.0.0", "255.255.255.255", "1.2.3.4").forEach { assertTrue(isValidIpv4(it), it) }
        listOf("256.2.3.4", "01.2.3.4", "1.2.3", "1.2.3.4.5", "a.b.c.d", "", "1.2.3.-1")
            .forEach { assertFalse(isValidIpv4(it), it) }
    }

    private val lan = PairingCandidate("192.168.1.42", "Wi-Fi", PairingKind.LAN)
    private val lan2 = PairingCandidate("10.1.2.3", "eth0", PairingKind.LAN)
    private val ts = PairingCandidate("100.90.12.34", "tailscale0", PairingKind.TAILSCALE)

    @Test
    fun `tries LAN candidates over Wi-Fi first, then everything over the default network`() {
        assertEquals(
            listOf(
                PairingRoute(lan, PairingRouteKind.WIFI),
                PairingRoute(lan2, PairingRouteKind.WIFI),
                PairingRoute(lan, PairingRouteKind.DEFAULT),
                PairingRoute(lan2, PairingRouteKind.DEFAULT),
                PairingRoute(ts, PairingRouteKind.DEFAULT),
            ),
            pairingRoutes(listOf(lan, lan2, ts), hasWifi = true),
        )
    }

    @Test
    fun `never binds a non-LAN candidate to Wi-Fi`() {
        // Tailscale tunnels and USB loopback must use the default network interface.
        val usb = PairingCandidate("127.0.0.1", "USB (adb)", PairingKind.OTHER)
        val routes = pairingRoutes(listOf(ts, usb), hasWifi = true)
        assertTrue(routes.all { it.via == PairingRouteKind.DEFAULT })
    }

    @Test
    fun `an adb-pushed offer tries the USB loopback before any LAN address times out`() {
        // A firewalled LAN address costs 2 s per try, long enough for the desktop's next push to start a second run
        val usb = PairingCandidate("127.0.0.1", "USB (adb)", PairingKind.OTHER)
        assertEquals(
            listOf(
                PairingRoute(usb, PairingRouteKind.DEFAULT),
                PairingRoute(lan, PairingRouteKind.WIFI),
                PairingRoute(lan, PairingRouteKind.DEFAULT),
                PairingRoute(ts, PairingRouteKind.DEFAULT),
            ),
            pairingRoutes(listOf(usb, lan, ts), hasWifi = true),
        )
    }

    @Test
    fun `a pushed offer that arrives again while it's being tried or after it paired starts no second run`() {
        val runs = PairingRuns()
        assertTrue(runs.begin("n1"))
        assertFalse(runs.begin("n1"), "the desktop's next push while the first run is trying")
        assertTrue(runs.begin("n2"), "another offer is its own run")
        runs.end("n1", ok = true)
        assertFalse(runs.begin("n1"), "a push that was in flight as it paired")
        runs.end("n2", ok = false)
        assertTrue(runs.begin("n2"), "an offer that failed can be tried again")
    }

    @Test
    fun `only the last few paired offers are remembered`() {
        val runs = PairingRuns(remember = 2)
        listOf("a", "b", "c").forEach { runs.begin(it); runs.end(it, ok = true) }
        assertTrue(runs.begin("a"))
        assertFalse(runs.begin("c"))
    }

    @Test
    fun `falls back to the default network when there is no Wi-Fi network`() {
        assertEquals(
            listOf(
                PairingRoute(lan, PairingRouteKind.DEFAULT),
                PairingRoute(ts, PairingRouteKind.DEFAULT),
            ),
            pairingRoutes(listOf(lan, ts), hasWifi = false),
        )
    }

    @Test
    fun `failure message names every attempt and points at the VPN and USB`() {
        val message = pairingFailureMessage(listOf(
            PairingAttemptFailure("192.168.1.42", PairingRouteKind.WIFI, "timed out"),
            PairingAttemptFailure("100.90.12.34", PairingRouteKind.DEFAULT, "unreachable"),
        ), EnglishStrings)

        assertEquals(
            """
            Couldn't reach your computer.

            Tried:
            • 192.168.1.42 over Wi-Fi: timed out
            • 100.90.12.34 over the default network: unreachable

            Check that the phone and computer are on the same Wi-Fi. The computer's firewall may be blocking Telescope. If so, the computer shows how to allow it. A VPN that's on may be blocking local network access. Turn on its LAN access option or pause it. Or plug the phone in over USB to pair without scanning.
            """.trimIndent(),
            message,
        )
    }

    @Test
    fun `failure message says how many addresses were abandoned`() {
        val message = pairingFailureMessage(
            listOf(PairingAttemptFailure("192.168.1.42", PairingRouteKind.WIFI, "timed out")),
            EnglishStrings,
            untried = 3,
        )

        assertTrue(message.contains("• 3 more not tried - gave up after 12 seconds"), message)
    }

    @Test
    fun `each attempt gets the full per-attempt timeout while the budget lasts`() {
        assertEquals(PAIR_ATTEMPT_TIMEOUT_MS, attemptTimeoutMs(0))
        assertEquals(PAIR_ATTEMPT_TIMEOUT_MS, attemptTimeoutMs(PAIR_TOTAL_BUDGET_MS - 2_000))
    }

    @Test
    fun `the last attempt is trimmed to whatever budget is left`() {
        assertEquals(900, attemptTimeoutMs(PAIR_TOTAL_BUDGET_MS - 900))
    }

    @Test
    fun `attempts stop once the budget is spent`() {
        // Eight candidates over two passes at 2s each would be half a minute.
        assertEquals(null, attemptTimeoutMs(PAIR_TOTAL_BUDGET_MS))
        assertEquals(null, attemptTimeoutMs(PAIR_TOTAL_BUDGET_MS + 5_000))
        // And a sliver of budget isn't worth an attempt that can't finish.
        assertEquals(null, attemptTimeoutMs(PAIR_TOTAL_BUDGET_MS - 100))
    }

    @Test
    fun `failure message still explains itself with nothing to list`() {
        val message = pairingFailureMessage(emptyList(), EnglishStrings)
        assertFalse(message.contains("Tried:"))
        assertTrue(message.contains("plug the phone in over USB"))
    }

    @Test
    fun `network errors are described in plain language`() {
        assertEquals("timed out", describeNetworkError(SocketTimeoutException("connect timed out"), EnglishStrings))
        assertEquals("no route to host", describeNetworkError(NoRouteToHostException("No route to host"), EnglishStrings))
        assertEquals("connection refused", describeNetworkError(ConnectException("Connection refused"), EnglishStrings))
        assertEquals("unreachable", describeNetworkError(ConnectException("Network is unreachable"), EnglishStrings))
        assertEquals("IllegalStateException", describeNetworkError(IllegalStateException(), EnglishStrings))
    }

    @Test
    fun `v3 offers carry the computer's id and name`() {
        val offer = ok(payload())
        assertEquals("pc-1", offer.computerId)
        assertEquals("Home desktop", offer.computerName)
    }

    @Test
    fun `an offer without a computer id is rejected, since the phone keys pairings by it`() {
        assertEquals(PairingParse.Invalid, parsePairingOffer(payload(computerId = "")))
    }

    @Test
    fun `a v2 code from an older desktop asks for an update rather than failing oddly`() {
        assertEquals(PairingParse.UnsupportedVersion, parsePairingOffer(payload(version = 2)))
    }

    @Test
    fun `the desktop's APK download QR is told apart from junk`() {
        assertTrue(isDownloadLink("https://github.com/LunarKittyy/Telescope/releases/download/nightly/Telescope.apk"))
        assertFalse(isDownloadLink("https://example.com/"))
        assertEquals(
            PairingParse.Invalid,
            parsePairingOffer("https://github.com/LunarKittyy/Telescope/releases/download/nightly/Telescope.apk"),
        )
    }

    @Test
    fun `the pairing proof matches the desktop's computation`() {
        // Same vector as the desktop's test_pairing_server.py.
        assertEquals(
            "fabf87423641e2c832e78a0385ce388ccadc57e896fe2b028586b22c2873d915",
            pairingProof("tok-123", "nonce-abc", "phone-1", "ab".repeat(32)),
        )
    }

    @Test
    fun `the proof changes with every input it covers`() {
        val base = pairingProof("t", "n", "p", "c")
        assertTrue(base != pairingProof("t2", "n", "p", "c"))
        assertTrue(base != pairingProof("t", "n2", "p", "c"))
        assertTrue(base != pairingProof("t", "n", "p2", "c"))
        assertTrue(base != pairingProof("t", "n", "p", "c2"))
    }
}
