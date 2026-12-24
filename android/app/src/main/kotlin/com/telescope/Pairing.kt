package com.telescope

import kotlinx.serialization.SerialName
import kotlinx.serialization.Serializable
import kotlinx.serialization.json.Json
import java.net.NoRouteToHostException
import java.net.SocketTimeoutException
import java.net.UnknownHostException

// QR-code pairing payload and routing logic; Android-free for JVM unit testing
// Version bumped in lockstep with desktop; mismatch means one is stale.
// 3: the offer names the computer (computer_id/computer_name) so the phone can keep one token per computer.
// 4: the phone answers with its TLS certificate's fingerprint and a proof of the token, never the token itself.
// 5: port is the pairing server's, and automatic is there.
const val PAIRING_PROTOCOL_VERSION = 5

@Serializable
enum class PairingKind {
    /** A physical local network - reachable over Wi-Fi, and the one route
     *  worth forcing off the default network when a VPN holds it. */
    @SerialName("lan") LAN,
    @SerialName("tailscale") TAILSCALE,
    @SerialName("other") OTHER,
}

@Serializable
data class PairingCandidate(
    val ip: String,
    /** The desktop-side adapter this address belongs to, for diagnostics. */
    @SerialName("interface") val iface: String,
    val kind: PairingKind,
)

@Serializable
data class PairingOffer(
    val version: Int,
    val port: Int,
    val candidates: List<PairingCandidate>,
    val nonce: String,
    val token: String,
    @SerialName("computer_id") val computerId: String,
    @SerialName("computer_name") val computerName: String,
    /** The desktop sent it to a phone on a cable by itself, nobody asked for it. */
    val automatic: Boolean = false,
)

sealed interface PairingParse {
    data class Ok(val offer: PairingOffer) : PairingParse
    /** Well-formed JSON, but a protocol version this app doesn't speak. */
    data object UnsupportedVersion : PairingParse
    data object Invalid : PairingParse
}

/** Which of the phone's own networks an attempt goes out over. */
enum class PairingRouteKind { WIFI, DEFAULT }

data class PairingRoute(val candidate: PairingCandidate, val via: PairingRouteKind)

data class PairingAttemptFailure(
    val ip: String,
    val via: PairingRouteKind,
    /** Short human-readable cause, e.g. "timed out". */
    val problem: String,
)

private val pairingJson = Json { ignoreUnknownKeys = true }

// Parses a scanned (or adb-pushed) pairing payload, rejecting anything unusable: wrong version, malformed JSON, bad port, missing nonce/token, or an empty/invalid candidate list.
fun parsePairingOffer(raw: String): PairingParse {
    val offer = try {
        pairingJson.decodeFromString(PairingOffer.serializer(), raw)
    } catch (_: Exception) {
        // Check version separately since v1 payloads also fail deserialization.
        return if (rawVersion(raw)?.let { it != PAIRING_PROTOCOL_VERSION } == true)
            PairingParse.UnsupportedVersion
        else
            PairingParse.Invalid
    }
    if (offer.version != PAIRING_PROTOCOL_VERSION) return PairingParse.UnsupportedVersion
    if (offer.port !in 1..65535) return PairingParse.Invalid
    if (offer.nonce.isBlank() || offer.token.isBlank() || offer.computerId.isBlank()) return PairingParse.Invalid
    if (offer.candidates.isEmpty()) return PairingParse.Invalid
    if (offer.candidates.any { !isValidIpv4(it.ip) }) return PairingParse.Invalid
    return PairingParse.Ok(offer)
}

// Of the offers pushed over the cable. A computer removed on this phone only pairs again when somebody asks for it, however often
// it offers. One of another version says so elsewhere (the main screen's card, the computer), not again with every push.
fun ignoresOffer(raw: String, removed: Set<String>): Boolean = when (val parsed = parsePairingOffer(raw)) {
    is PairingParse.Ok -> parsed.offer.automatic && parsed.offer.computerId in removed
    PairingParse.UnsupportedVersion -> true
    PairingParse.Invalid -> false
}

// HMAC-SHA256 under the QR's token over what the phone claims: proves it read the QR without sending the token.
fun pairingProof(token: String, nonce: String, phoneId: String, certSha256: String): String =
    hmacHex(token, "telescope-pair-v4\n$nonce\n$phoneId\n$certSha256")

// What a computer paired before sends when it pairs again, made with the token it has. Mirrors the desktop's util.rs
fun samePairingProof(oldToken: String, phoneId: String, certSha256: String, computerId: String, newTokenSha256: String): String =
    hmacHex(oldToken, "telescope-same-computer-v1\n$phoneId\n$certSha256\n$computerId\n$newTokenSha256")

// The proof in the computer's answer to a scanned code, "" when it has none
fun proofInAnswer(answer: String): String = try {
    (Json.parseToJsonElement(answer) as? kotlinx.serialization.json.JsonObject)?.get("proof")
        ?.let { (it as? kotlinx.serialization.json.JsonPrimitive)?.content }.orEmpty()
} catch (_: Exception) {
    ""
}

private fun hmacHex(token: String, message: String): String {
    val mac = javax.crypto.Mac.getInstance("HmacSHA256")
    mac.init(javax.crypto.spec.SecretKeySpec(token.toByteArray(Charsets.UTF_8), "HmacSHA256"))
    return mac.doFinal(message.toByteArray(Charsets.UTF_8)).joinToString("") { "%02x".format(it) }
}

// The desktop's setup checklist shows a QR of the APK download; people scan it with this app too.
fun isDownloadLink(raw: String): Boolean {
    val text = raw.trim()
    return text.startsWith("https://github.com/") && text.endsWith("/Telescope.apk")
}

private fun rawVersion(raw: String): Int? = try {
    Json.parseToJsonElement(raw)
        .let { it as? kotlinx.serialization.json.JsonObject }
        ?.get("version")
        ?.let { (it as? kotlinx.serialization.json.JsonPrimitive)?.content?.toIntOrNull() }
} catch (_: Exception) {
    null
}

/** Same rules as the desktop's valid_ipv4(): four decimal octets, 0-255, no
 *  leading zeros (which some resolvers read as octal). */
fun isValidIpv4(ip: String): Boolean {
    val parts = ip.split(".")
    if (parts.size != 4) return false
    return parts.all { part ->
        val value = part.toIntOrNull() ?: return@all false
        value in 0..255 && value.toString() == part
    }
}

// USB's loopback first (only an adb-pushed offer has it, and it can't fail to route), then LAN over Wi-Fi (works through VPNs), then the rest over the default network
fun pairingRoutes(candidates: List<PairingCandidate>, hasWifi: Boolean): List<PairingRoute> {
    val (usb, others) = candidates.partition { isLoopback(it.ip) }
    val overWifi =
        if (hasWifi)
            others.filter { it.kind == PairingKind.LAN }
                .map { PairingRoute(it, PairingRouteKind.WIFI) }
        else emptyList()
    return usb.map { PairingRoute(it, PairingRouteKind.DEFAULT) } + overWifi +
        others.map { PairingRoute(it, PairingRouteKind.DEFAULT) }
}

private fun isLoopback(ip: String): Boolean = ip.startsWith("127.")

// Offers by nonce that are being tried or have paired: the desktop pushes a USB offer every few seconds and closes it once paired, so a second run only ends in a failure dialog
class PairingRuns(private val remember: Int = 16) {
    private val running = mutableSetOf<String>()
    private val paired = ArrayDeque<String>()

    // False when this offer is already being tried or has paired
    @Synchronized
    fun begin(nonce: String): Boolean = nonce !in paired && running.add(nonce)

    @Synchronized
    fun end(nonce: String, ok: Boolean) {
        running.remove(nonce)
        if (!ok) return
        paired.addLast(nonce)
        while (paired.size > remember) paired.removeFirst()
    }
}

/** Connect/read timeout for a single attempt. */
const val PAIR_ATTEMPT_TIMEOUT_MS = 2_000

// Ceiling on the whole run, however many candidates there are - otherwise eight candidates tried twice is half a minute of progress-free waiting.
const val PAIR_TOTAL_BUDGET_MS = 12_000L

/** Below this there isn't enough left for an attempt to mean anything. */
private const val PAIR_MIN_ATTEMPT_MS = 500

// How long the next attempt may take given elapsedMs so far, or null when the budget is spent and remaining candidates should be abandoned.
fun attemptTimeoutMs(elapsedMs: Long, budgetMs: Long = PAIR_TOTAL_BUDGET_MS): Int? {
    val remaining = budgetMs - elapsedMs
    if (remaining < PAIR_MIN_ATTEMPT_MS) return null
    return minOf(PAIR_ATTEMPT_TIMEOUT_MS.toLong(), remaining).toInt()
}

/** Short, non-technical cause for the "Tried:" list in a failure report. */
fun describeNetworkError(error: Throwable, strings: Strings): String {
    val message = error.message.orEmpty().lowercase()
    return when {
        error is SocketTimeoutException -> strings.get(R.string.network_timed_out)
        error is NoRouteToHostException -> strings.get(R.string.network_no_route)
        message.contains("refused") -> strings.get(R.string.network_refused)
        message.contains("unreachable") -> strings.get(R.string.network_unreachable)
        error is UnknownHostException -> strings.get(R.string.network_unreachable)
        message.isNotBlank() -> message
        else -> error.javaClass.simpleName
    }
}

private fun PairingRouteKind.label(strings: Strings): String = when (this) {
    PairingRouteKind.WIFI -> strings.get(R.string.pairing_via_wifi)
    PairingRouteKind.DEFAULT -> strings.get(R.string.pairing_via_default)
}

// Failure message listing tried candidates and suggesting VPN/guest Wi-Fi/USB options
fun pairingFailureMessage(failures: List<PairingAttemptFailure>, strings: Strings, untried: Int = 0): String {
    val tried = failures.joinToString("\n") {
        strings.get(R.string.pairing_attempt, it.ip, it.via.label(strings), it.problem)
    }
    return buildString {
        append(strings.get(R.string.pairing_unreachable)).append("\n\n")
        // What to do comes before what was tried
        append(strings.get(R.string.pairing_advice)).append("\n\n")
        if (failures.isEmpty()) {
            append(strings.get(R.string.pairing_no_address)).append("\n\n")
        } else {
            append(strings.get(R.string.pairing_tried)).append("\n").append(tried).append("\n")
            if (untried > 0) {
                append(strings.plural(R.plurals.pairing_untried, untried, untried, PAIR_TOTAL_BUDGET_MS / 1000))
                append("\n")
            }
        }
    }.trimEnd()
}
