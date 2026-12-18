package com.telescope

import java.security.MessageDigest
import java.security.SecureRandom

// The code both screens show when a computer asks to pair over the network. Mirrors the desktop's net_pair.rs.
object PairCode {
    // What the computer sends first: its nonce stays hidden until the phone has sent its own
    fun commit(nonce: String): String = sha256Hex("telescope-pair-commit-v1\n$nonce")

    // Six digits from both nonces, the certificate the computer saw, both ids and the token. A machine in the middle shows
    // the computer another certificate: its two sessions match by a one in a million chance
    fun code(certSha256: String, phoneId: String, computerId: String, token: String, computerNonce: String, phoneNonce: String): String {
        val digest = sha256("telescope-pair-code-v1\n$certSha256\n$phoneId\n$computerId\n${sha256Hex(token)}\n$computerNonce\n$phoneNonce")
        var value = 0UL
        for (i in 0 until 8) value = (value shl 8) or digest[i].toUByte().toULong()
        return (value % 1_000_000UL).toString().padStart(6, '0')
    }

    // "123 456": two halves are easier to compare at a glance
    fun shown(code: String): String = if (code.length == 6) "${code.substring(0, 3)} ${code.substring(3)}" else code

    fun isNonce(value: String): Boolean = value.length == 32 && value.all { it in '0'..'9' || it in 'a'..'f' }

    private fun sha256(text: String): ByteArray = MessageDigest.getInstance("SHA-256").digest(text.toByteArray(Charsets.UTF_8))

    private fun sha256Hex(text: String): String = sha256(text).joinToString("") { "%02x".format(it) }
}

private val secureRandom = SecureRandom()

private fun randomHex(): String = ByteArray(16).also { secureRandom.nextBytes(it) }.joinToString("") { "%02x".format(it) }

// Pair requests from computers on the network, one at a time and only while the app is in front. Every request that ends
// without Accept makes the next one wait (longer after a few in a row): nothing can fill the screen with prompts.
class PairRequests(private val clock: () -> Long, private val random: () -> String = ::randomHex) {
    enum class Outcome(val wire: String) {
        Pending("pending"), Accepted("accepted"), Declined("declined"), Expired("expired"), Cancelled("cancelled"), Failed("failed"), Unknown("unknown")
    }

    sealed interface Opened {
        data class Ok(val session: String, val nonce: String) : Opened
        // error: "closed" (app not in front), "busy" (another request is up) or "wait" (seconds until the next is taken)
        data class Refused(val error: String, val seconds: Int = 0) : Opened
    }

    // What the person is asked: pair with this computer, which shows this code
    data class Prompt(val session: String, val computerName: String, val code: String)

    // What Accept stores
    data class NewComputer(val id: String, val name: String, val token: String, val addresses: List<String>)

    private class Request(
        val session: String,
        val computer: NewComputer,
        val commit: String,
        val nonce: String,
        val openedAt: Long,
    ) {
        var code: String? = null
    }

    private val lock = Object()
    private var current: Request? = null
    private val finished = LinkedHashMap<String, Outcome>()
    private var strikes = 0
    private var lastStrikeAt = Long.MIN_VALUE / 2
    private var quietUntil = Long.MIN_VALUE / 2
    private var front = false

    // Called when the prompt to show changes (one comes up, or it ends)
    @Volatile var listener: (() -> Unit)? = null

    // Requests are only taken while the app is in front
    fun setInFront(inFront: Boolean) = synchronized(lock) { front = inFront }

    val inFront: Boolean get() = synchronized(lock) { front }

    // The app left the screen: a request still up is cancelled
    fun leftScreen() = change { current?.let { end(it, Outcome.Cancelled) } }

    fun open(computer: NewComputer, commit: String): Opened = change {
        expire()
        val now = clock()
        when {
            !front -> Opened.Refused("closed")
            current != null -> Opened.Refused("busy")
            now < quietUntil -> Opened.Refused("wait", ((quietUntil - now + 999) / 1000).toInt())
            else -> Request(random(), computer, commit, random(), now).also { current = it }.let { Opened.Ok(it.session, it.nonce) }
        }
    }

    // The computer's nonce, which has to match what it committed to; only then does the code exist and the prompt show.
    // A wrong one ends the request.
    fun reveal(session: String, computerNonce: String, certSha256: String, phoneId: String): Boolean = change {
        expire()
        val r = current?.takeIf { it.session == session && it.code == null } ?: return@change false
        if (!PairCode.isNonce(computerNonce) || !MessageDigest.isEqual(PairCode.commit(computerNonce).toByteArray(), r.commit.toByteArray())) {
            end(r, Outcome.Failed)
            return@change false
        }
        r.code = PairCode.code(certSha256, phoneId, r.computer.id, r.computer.token, computerNonce, r.nonce)
        true
    }

    fun prompt(): Prompt? = synchronized(lock) {
        current?.let { r -> r.code?.let { Prompt(r.session, r.computer.name, it) } }
    }

    // Accept: store runs first; the computer hears "accepted" only once the phone holds its token
    fun accept(session: String, store: (NewComputer) -> Unit): Boolean = change {
        val r = current?.takeIf { it.session == session && it.code != null } ?: return@change false
        store(r.computer)
        end(r, Outcome.Accepted)
        true
    }

    fun decline(session: String) = change { current?.takeIf { it.session == session }?.let { end(it, Outcome.Declined) } }

    // The computer gave up (its Cancel)
    fun cancel(session: String) = change { current?.takeIf { it.session == session }?.let { end(it, Outcome.Cancelled) } }

    // Ends a request nobody answered in time; the main screen calls it every second
    fun tick() = change { expire() }

    // How the request stands, waiting up to waitMs for it to be answered
    fun await(session: String, waitMs: Long): Outcome {
        val until = clock() + waitMs
        var ended = false
        val outcome = synchronized(lock) {
            var result: Outcome? = null
            while (result == null) {
                ended = expire() || ended
                val left = until - clock()
                result = finished[session]
                    ?: if (current?.session != session) Outcome.Unknown
                    else if (left <= 0) Outcome.Pending
                    else null
                if (result == null) lock.wait(minOf(left, WAKE_MS))
            }
            result
        }
        if (ended) listener?.invoke()
        return outcome
    }

    // Runs a change under the lock and tells the listener after, outside it, when the prompt changed
    private fun <T> change(block: () -> T): T {
        val before: String?
        val after: String?
        val result: T
        synchronized(lock) {
            before = promptKey()
            result = block()
            after = promptKey()
        }
        if (before != after) listener?.invoke()
        return result
    }

    private fun promptKey(): String? = current?.takeIf { it.code != null }?.session

    // True when it ended one
    private fun expire(): Boolean {
        val r = current ?: return false
        val age = clock() - r.openedAt
        if ((r.code == null && age > REVEAL_MS) || age > ANSWER_MS) {
            end(r, Outcome.Expired)
            return true
        }
        return false
    }

    private fun end(r: Request, outcome: Outcome) {
        if (current === r) current = null
        finished[r.session] = outcome
        while (finished.size > REMEMBERED) finished.remove(finished.keys.first())
        val now = clock()
        if (outcome == Outcome.Accepted) {
            strikes = 0
        } else {
            if (now - lastStrikeAt > QUIET_RESET_MS) strikes = 0
            strikes++
            lastStrikeAt = now
            quietUntil = now + if (strikes >= STRIKES_FOR_LONG_WAIT) LONG_WAIT_MS else SHORT_WAIT_MS
        }
        lock.notifyAll()
    }

    companion object {
        const val REVEAL_MS = 10_000L
        const val ANSWER_MS = 60_000L
        const val SHORT_WAIT_MS = 10_000L
        const val LONG_WAIT_MS = 120_000L
        const val STRIKES_FOR_LONG_WAIT = 3
        const val QUIET_RESET_MS = 600_000L
        // The longest one wait request is held open
        const val LONGEST_WAIT_MS = 15_000L
        private const val WAKE_MS = 1_000L
        private const val REMEMBERED = 16
    }
}

// The app's one set of requests, on the phone's uptime clock
object NetworkPairing {
    val requests = PairRequests({ android.os.SystemClock.elapsedRealtime() })
}
