package com.telescope

import java.security.MessageDigest
import java.security.SecureRandom

// The code both screens show when a computer asks to pair over the network or the USB cable link. Mirrors the desktop's net_pair.rs.
object PairCode {
    // What the computer sends first: its nonce stays hidden until the phone has sent its own
    fun commit(nonce: String): String = sha256Hex("telescope-pair-commit-v1\n$nonce")

    // Six digits from both nonces, the certificate the computer saw, both ids and the token's hash. A machine in the middle
    // shows the computer another certificate. Its two halves match by a one in a million chance
    fun code(certSha256: String, phoneId: String, computerId: String, tokenSha256: String, computerNonce: String, phoneNonce: String): String {
        val digest = sha256("telescope-pair-code-v1\n$certSha256\n$phoneId\n$computerId\n$tokenSha256\n$computerNonce\n$phoneNonce")
        var value = 0UL
        for (i in 0 until 8) value = (value shl 8) or digest[i].toUByte().toULong()
        return (value % 1_000_000UL).toString().padStart(6, '0')
    }

    // "123 456": two halves are easier to compare at a glance
    fun shown(code: String): String = if (code.length == 6) "${code.substring(0, 3)} ${code.substring(3)}" else code

    fun isNonce(value: String): Boolean = value.length == 32 && isHex(value)

    fun isHash(value: String): Boolean = value.length == 64 && isHex(value)

    fun tokenHash(token: String): String = sha256Hex(token)

    fun same(a: String, b: String): Boolean = MessageDigest.isEqual(a.toByteArray(), b.toByteArray())

    private fun isHex(value: String) = value.all { it in '0'..'9' || it in 'a'..'f' }

    private fun sha256(text: String): ByteArray = MessageDigest.getInstance("SHA-256").digest(text.toByteArray(Charsets.UTF_8))

    internal fun sha256Hex(text: String): String = sha256(text).joinToString("") { "%02x".format(it) }
}

private val secureRandom = SecureRandom()

private fun randomHex(): String = ByteArray(16).also { secureRandom.nextBytes(it) }.joinToString("") { "%02x".format(it) }

// Pair requests from computers on the network or the USB cable link, one at a time and only while the app is in front. A computer is paired once
// the person tapped Accept here and the computer's own Codes match sent the token the request committed to.
// Every request from an address that ends without pairing makes that address wait. Prompts the person saw and declined or
// let run out three times in a row pause everyone for a while. A requester can't cause that pause without a person seeing its
// prompts. The phone relies on the person comparing codes here: it can't tell whether a person clicked Codes match there.
class PairRequests(private val clock: () -> Long, private val random: () -> String = ::randomHex) {
    enum class Outcome(val wire: String) {
        Pending("pending"), Accepted("accepted"), Declined("declined"), Expired("expired"), Cancelled("cancelled"), Failed("failed"), Unknown("unknown")
    }

    sealed interface Opened {
        data class Ok(val session: String, val nonce: String) : Opened
        // error: "unavailable" (the app isn't in front, another request is up or prompts are paused) or "wait" (this
        // requester's own pause, in seconds)
        data class Refused(val error: String, val seconds: Int = 0) : Opened
    }

    // What the person is asked: pair with this computer, which shows this code
    data class Prompt(val session: String, val claim: PairClaim, val computerName: String, val code: String) {
        // What Accept does to the computers this phone has, which the prompt has to say
        fun kind(paired: PairedComputerList, phoneId: String, certSha256: String): Kind = when {
            paired.provenBy(claim, phoneId, certSha256) != null -> Kind.Again
            paired.computers.any { it.computerId == claim.computerId } -> Kind.Unproven
            else -> Kind.New
        }
    }

    // Again: takes the place of its pairing from before. Unproven: says it was paired before but can't show it, so it's added as a new one
    enum class Kind { New, Again, Unproven }

    // The computer a request names. Its token only arrives with the computer's Codes match
    data class NewComputer(val id: String, val name: String, val tokenSha256: String, val addresses: List<String>, val proof: String = "") {
        val claim: PairClaim get() = PairClaim(id, tokenSha256, proof)
    }

    // What Accept did: paired now, or paired once the computer's Codes match arrives. TooSoon: the prompt has only just
    // come up (or isn't drawn yet), and the tap doesn't count
    enum class Answer { Paired, WaitingForComputer, TooSoon, Gone }

    private class Request(
        val session: String,
        val computer: NewComputer,
        val commit: String,
        val nonce: String,
        val openedAt: Long,
        val from: String,
    ) {
        var code: String? = null
        // When the prompt was drawn on screen, null until then
        var shownAt: Long? = null
        var accepted = false
        var token: String? = null
        var store: ((NewComputer, String) -> Unit)? = null
    }

    private class Strikes {
        var count = 0
        var lastAt = Long.MIN_VALUE / 2
        var until = Long.MIN_VALUE / 2
    }

    private val lock = Object()
    private var current: Request? = null
    private val finished = LinkedHashMap<String, Outcome>()
    private val requesters = LinkedHashMap<String, Strikes>()
    private val turnedDown = Strikes()
    private var front = false

    // Called when the prompt to show changes (one comes up, or it ends)
    @Volatile var listener: (() -> Unit)? = null

    // Requests are only taken while the app is in front
    fun setInFront(inFront: Boolean) = change {
        front = inFront
        if (!inFront) current?.let { end(it, Outcome.Cancelled) }
    }

    val inFront: Boolean get() = synchronized(lock) { front }

    // The app left the screen: requests stop and one still up is cancelled, in one step
    fun leave() = setInFront(false)

    fun open(computer: NewComputer, commit: String, from: String): Opened = change {
        expire()
        val now = clock()
        val mine = requesters[from]
        when {
            mine != null && now < mine.until -> Opened.Refused("wait", ((mine.until - now + 999) / 1000).toInt())
            !front || current != null || now < turnedDown.until -> Opened.Refused("unavailable")
            else -> Request(random(), computer, commit, random(), now, from).also { current = it }.let { Opened.Ok(it.session, it.nonce) }
        }
    }

    // The computer's nonce, which has to match what it committed to. Only then does the code exist and the prompt show.
    // A wrong one ends the request
    fun reveal(session: String, computerNonce: String, certSha256: String, phoneId: String): Boolean = change {
        expire()
        val r = current?.takeIf { it.session == session && it.code == null } ?: return@change false
        if (!front) {
            end(r, Outcome.Cancelled)
            return@change false
        }
        if (!PairCode.isNonce(computerNonce) || !PairCode.same(PairCode.commit(computerNonce), r.commit)) {
            end(r, Outcome.Failed)
            return@change false
        }
        r.code = PairCode.code(certSha256, phoneId, r.computer.id, r.computer.tokenSha256, computerNonce, r.nonce)
        true
    }

    // The prompt for this session is on screen now
    fun shown(session: String) = synchronized(lock) {
        current?.takeIf { it.session == session && it.code != null && it.shownAt == null }?.shownAt = clock()
    }

    // Whether a tap on Accept counts yet: the prompt has been on screen a moment, so a tap meant for what was there before
    // doesn't land on it
    fun acceptable(session: String): Boolean = synchronized(lock) {
        current?.takeIf { it.session == session }?.shownAt?.let { clock() - it >= ACCEPT_DELAY_MS } == true
    }

    fun prompt(): Prompt? = synchronized(lock) {
        current?.takeIf { !it.accepted }?.let { r -> r.code?.let { Prompt(r.session, r.computer.claim, r.computer.name, it) } }
    }

    // Accept on the phone. store runs once the computer's token is in too, before the computer hears "accepted"
    fun accept(session: String, store: (NewComputer, String) -> Unit): Answer = change {
        expire()
        val r = current?.takeIf { it.session == session && it.code != null && !it.accepted } ?: return@change Answer.Gone
        if (!front) return@change Answer.Gone
        if (r.shownAt.let { it == null || clock() - it < ACCEPT_DELAY_MS }) return@change Answer.TooSoon
        r.accepted = true
        r.store = store
        if (finish(r)) Answer.Paired else Answer.WaitingForComputer
    }

    // The computer's Codes match, with the token its request committed to
    fun confirm(session: String, token: String): Boolean = change {
        expire()
        val r = current?.takeIf { it.session == session && it.code != null && it.token == null } ?: return@change false
        if (!PairCode.same(PairCode.tokenHash(token), r.computer.tokenSha256)) {
            end(r, Outcome.Failed)
            return@change false
        }
        if (!front) {
            end(r, Outcome.Cancelled)
            return@change false
        }
        r.token = token
        finish(r)
        true
    }

    fun decline(session: String) = change { current?.takeIf { it.session == session }?.let { end(it, Outcome.Declined) } }

    // The computer gave up (its Cancel)
    fun cancel(session: String) = change { current?.takeIf { it.session == session }?.let { end(it, Outcome.Cancelled) } }

    // Ends a request nobody answered in time. The main screen calls it every second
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

    private fun promptKey(): String? = current?.takeIf { it.code != null && !it.accepted }?.session

    private fun finish(r: Request): Boolean {
        val token = r.token ?: return false
        if (!r.accepted) return false
        r.store?.invoke(r.computer, token)
        end(r, Outcome.Accepted)
        return true
    }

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
            requesters.remove(r.from)
            turnedDown.count = 0
        } else {
            // The latest goes last, to be forgotten last
            val mine = requesters.remove(r.from) ?: Strikes()
            requesters[r.from] = mine
            strike(mine, now, SHORT_WAIT_MS)
            forgetRequesters(now)
            // Only a prompt the person saw and turned down (or let run out) counts for everyone
            if (outcome == Outcome.Declined || (outcome == Outcome.Expired && r.shownAt != null)) strike(turnedDown, now, 0)
        }
        lock.notifyAll()
    }

    // Over the cap, addresses whose wait is over go first, oldest first, and only then the oldest of those still waiting
    private fun forgetRequesters(now: Long) {
        while (requesters.size > REQUESTERS) {
            val key = requesters.entries.firstOrNull { now >= it.value.until }?.key ?: requesters.keys.first()
            requesters.remove(key)
        }
    }

    private fun strike(s: Strikes, now: Long, shortWait: Long) {
        if (now - s.lastAt > QUIET_RESET_MS) s.count = 0
        s.count++
        s.lastAt = now
        val wait = if (s.count >= STRIKES_FOR_LONG_WAIT) LONG_WAIT_MS else shortWait
        if (wait > 0) s.until = now + wait
    }

    companion object {
        const val REVEAL_MS = 5_000L
        const val ANSWER_MS = 60_000L
        // How long the prompt is on screen before Accept counts
        const val ACCEPT_DELAY_MS = 750L
        const val SHORT_WAIT_MS = 10_000L
        const val LONG_WAIT_MS = 120_000L
        const val STRIKES_FOR_LONG_WAIT = 3
        const val QUIET_RESET_MS = 600_000L
        // The longest one wait request is held open
        const val LONGEST_WAIT_MS = 15_000L
        private const val WAKE_MS = 1_000L
        private const val REMEMBERED = 16
        // Addresses whose pause is remembered
        const val REQUESTERS = 64
    }
}

// The app's one set of requests, on the phone's uptime clock
object NetworkPairing {
    val requests = PairRequests({ android.os.SystemClock.elapsedRealtime() })
}
