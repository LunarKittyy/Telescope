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
    fun `parses current-version offers with candidates, loopback, computer identity, and unknown fields`() {
        val offer = ok(payload(candidates = """[
            {"ip":"192.168.1.42","interface":"Wi-Fi","kind":"lan"},
            {"ip":"100.90.12.34","interface":"tailscale0","kind":"tailscale"},
            {"ip":"203.0.113.7","interface":"eth9","kind":"other"}
        ]"""))

        assertEquals(PAIRING_PROTOCOL_VERSION, offer.version, "version")
        assertEquals(7479, offer.port, "port")
        assertEquals("nonce-abc", offer.nonce, "nonce")
        assertEquals("token-xyz", offer.token, "token")
        assertEquals("pc-1", offer.computerId, "computer id")
        assertEquals("Home desktop", offer.computerName, "computer name")
        assertEquals(
            listOf(
                PairingCandidate("192.168.1.42", "Wi-Fi", PairingKind.LAN),
                PairingCandidate("100.90.12.34", "tailscale0", PairingKind.TAILSCALE),
                PairingCandidate("203.0.113.7", "eth9", PairingKind.OTHER),
            ),
            offer.candidates,
            "candidates",
        )

        val unknownField = payload().dropLast(1) + ""","future":{"nested":true}}"""
        assertEquals("nonce-abc", ok(unknownField).nonce, "unknown top-level field ignored")

        val loopback = ok(payload(candidates = """[{"ip":"127.0.0.1","interface":"USB (adb)","kind":"other"}]"""))
        assertEquals(PairingKind.OTHER, loopback.candidates.single().kind, "USB loopback accepted")
    }

    @Test
    fun `pairing_port controls connectPort and older-computer detection`() {
        val newer = ok(payload(port = "8765").dropLast(1) + ""","pairing_port":7479}""")
        assertEquals(8765, newer.port, "session port")
        assertEquals(7479, newer.connectPort, "pairing_port used for connectPort")
        assertFalse(newer.fromOlderComputer, "offer with pairing_port is current")

        val older = ok(payload(port = "8765"))
        assertEquals(8765, older.connectPort, "falls back to port")
        assertTrue(older.fromOlderComputer, "offer without pairing_port is older")
    }

    @Test
    fun `rejects older and newer protocol versions as unsupported`() {
        val cases = listOf(
            "future version" to payload(version = PAIRING_PROTOCOL_VERSION + 1),
            "v2 desktop" to payload(version = 2),
            "v1 without candidates" to """{"version":1,"port":7479,"ips":["192.168.1.42"],"nonce":"n","token":"t"}""",
        )
        for ((label, raw) in cases) {
            assertEquals(PairingParse.UnsupportedVersion, parsePairingOffer(raw), label)
        }
    }

    @Test
    fun `rejects malformed payloads, bad ports, blank secrets, missing ids, and bad candidate fields`() {
        val cases = listOf(
            "empty" to "",
            "not json" to "not json",
            "empty object" to "{}",
            "version only" to """{"version":$PAIRING_PROTOCOL_VERSION}""",
            "url" to "https://example.com",
            "empty candidates" to payload(candidates = "[]"),
            "unknown candidate kind" to payload(candidates = """[{"ip":"192.168.1.42","interface":"Wi-Fi","kind":"relay"}]"""),
            "missing candidate interface" to payload(candidates = """[{"ip":"192.168.1.42","kind":"lan"}]"""),
            "port 0" to payload(port = "0"),
            "port 70000" to payload(port = "70000"),
            "pairing_port 0" to (payload().dropLast(1) + ""","pairing_port":0}"""),
            "empty nonce" to payload(nonce = ""),
            "empty token" to payload(token = ""),
            "blank token" to payload(token = "   "),
            "empty computer id" to payload(computerId = ""),
        )
        for ((label, raw) in cases) {
            assertEquals(PairingParse.Invalid, parsePairingOffer(raw), label)
        }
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
    fun `validates IPv4 literals the same way the desktop does`() {
        listOf("0.0.0.0", "255.255.255.255", "1.2.3.4").forEach { assertTrue(isValidIpv4(it), it) }
        listOf("256.2.3.4", "01.2.3.4", "1.2.3", "1.2.3.4.5", "a.b.c.d", "", "1.2.3.-1")
            .forEach { assertFalse(isValidIpv4(it), it) }
    }

    private val lan = PairingCandidate("192.168.1.42", "Wi-Fi", PairingKind.LAN)
    private val lan2 = PairingCandidate("10.1.2.3", "eth0", PairingKind.LAN)
    private val ts = PairingCandidate("100.90.12.34", "tailscale0", PairingKind.TAILSCALE)

    @Test
    fun `tries LAN over Wi-Fi first when available and falls back to default without Wi-Fi`() {
        assertEquals(
            listOf(
                PairingRoute(lan, PairingRouteKind.WIFI),
                PairingRoute(lan2, PairingRouteKind.WIFI),
                PairingRoute(lan, PairingRouteKind.DEFAULT),
                PairingRoute(lan2, PairingRouteKind.DEFAULT),
                PairingRoute(ts, PairingRouteKind.DEFAULT),
            ),
            pairingRoutes(listOf(lan, lan2, ts), hasWifi = true),
            "with Wi-Fi",
        )
        assertEquals(
            listOf(
                PairingRoute(lan, PairingRouteKind.DEFAULT),
                PairingRoute(ts, PairingRouteKind.DEFAULT),
            ),
            pairingRoutes(listOf(lan, ts), hasWifi = false),
            "without Wi-Fi",
        )
    }

    @Test
    fun `never binds non-LAN candidates to Wi-Fi and tries USB loopback first`() {
        val usb = PairingCandidate("127.0.0.1", "USB (adb)", PairingKind.OTHER)
        val nonLan = pairingRoutes(listOf(ts, usb), hasWifi = true)
        assertTrue(nonLan.all { it.via == PairingRouteKind.DEFAULT }, "non-LAN stays on default")
        assertEquals(
            listOf(
                PairingRoute(usb, PairingRouteKind.DEFAULT),
                PairingRoute(lan, PairingRouteKind.WIFI),
                PairingRoute(lan, PairingRouteKind.DEFAULT),
                PairingRoute(ts, PairingRouteKind.DEFAULT),
            ),
            pairingRoutes(listOf(usb, lan, ts), hasWifi = true),
            "USB loopback tried before LAN",
        )
    }

    @Test
    fun `PairingRuns deduplicates in-flight and recent offers within its memory limit`() {
        val runs = PairingRuns()
        assertTrue(runs.begin("n1"), "first begin")
        assertFalse(runs.begin("n1"), "the desktop's next push while the first run is trying")
        assertTrue(runs.begin("n2"), "another offer is its own run")
        runs.end("n1", ok = true)
        assertFalse(runs.begin("n1"), "a push that was in flight as it paired")
        runs.end("n2", ok = false)
        assertTrue(runs.begin("n2"), "an offer that failed can be tried again")

        val bounded = PairingRuns(remember = 2)
        listOf("a", "b", "c").forEach { bounded.begin(it); bounded.end(it, ok = true) }
        assertTrue(bounded.begin("a"), "evicted oldest offer can run again")
        assertFalse(bounded.begin("c"), "newest offer stays remembered")
    }

    @Test
    fun `failure message formats attempts, untried count, and empty fallback`() {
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
            "full attempt list",
        )

        val withUntried = pairingFailureMessage(
            listOf(PairingAttemptFailure("192.168.1.42", PairingRouteKind.WIFI, "timed out")),
            EnglishStrings,
            untried = 3,
        )
        assertTrue(withUntried.contains("• 3 more not tried - gave up after 12 seconds"), withUntried)

        val empty = pairingFailureMessage(emptyList(), EnglishStrings)
        assertFalse(empty.contains("Tried:"), "empty omits Tried header")
        assertTrue(empty.contains("plug the phone in over USB"), "empty still mentions USB")
    }

    @Test
    fun `attemptTimeoutMs grants full attempts, trims the last, and stops at budget exhaustion`() {
        assertEquals(PAIR_ATTEMPT_TIMEOUT_MS, attemptTimeoutMs(0), "at start")
        assertEquals(PAIR_ATTEMPT_TIMEOUT_MS, attemptTimeoutMs(PAIR_TOTAL_BUDGET_MS - 2_000), "with full attempt left")
        assertEquals(900, attemptTimeoutMs(PAIR_TOTAL_BUDGET_MS - 900), "trimmed to remaining budget")
        assertEquals(null, attemptTimeoutMs(PAIR_TOTAL_BUDGET_MS), "at budget limit")
        assertEquals(null, attemptTimeoutMs(PAIR_TOTAL_BUDGET_MS + 5_000), "past budget")
        assertEquals(null, attemptTimeoutMs(PAIR_TOTAL_BUDGET_MS - 100), "sliver too short")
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
