package com.telescope

import java.net.InetAddress
import java.net.InetSocketAddress
import java.net.NetworkInterface
import java.net.ServerSocket
import java.net.Socket
import java.util.concurrent.atomic.AtomicBoolean
import kotlin.concurrent.thread
import kotlinx.serialization.json.Json

// Out-of-band channel: always reachable (unlike MjpegServer). Routes: /v1/hello, /v1/ping, /v1/session, /v1/unpair and /v1/pair/*
class SessionServer(
    private val port: Int,
    private val computers: () -> PairedComputerList,
    private val commands: SessionCommands,
    private val appVersion: String = BuildConfig.VERSION_NAME,
    private val appBuild: Int = BuildConfig.VERSION_CODE,
    private val requestDeadlineMs: Int = HttpWire.REQUEST_DEADLINE_MS,
    private val pending: PendingLimiter = PendingLimiter(),
    // Pairing over the network has its own few slots: its long waits never take the ones paired computers use
    private val pairPending: PendingLimiter = PendingLimiter(PAIR_SLOTS, PAIR_SLOTS_PER_ADDRESS),
    // TLS in the app (PhoneTls); plain sockets only in tests.
    private val socketFactory: javax.net.ServerSocketFactory = javax.net.ServerSocketFactory.getDefault(),
    // Read per request, so flipping Local only takes effect without rebinding.
    private val localOnly: () -> Boolean = { false },
    // adb forward connects from the phone's own loopback, so that's what USB looks like here.
    private val isUsbPeer: (Socket) -> Boolean = LOOPBACK_IS_USB,
    private val authenticatedContact: (PairedComputer, Map<String, String>, String?) -> Unit = { _, _, _ -> },
    // An old port: a computer with an older Telescope still comes here. It is told to update (426), whatever it asked,
    // and this is told its name when its token is known.
    private val oldPort: Boolean = false,
    private val onOldPortContact: (String?) -> Unit = {},
    // Pair requests from computers on the network (PairRequests), and the certificate fingerprint their code covers
    private val pairing: PairRequests? = null,
    private val certSha256: () -> String = { "" },
    // The main screen is in front, so a pairing offer sent over adb would land; only told over USB
    private val pairable: () -> Boolean = { false },
    // An app on this phone is calling: from loopback, or from any other address the phone itself has
    private val isThisPhone: (Socket) -> Boolean = OWN_ADDRESS,
    // A computer on the USB cable link, told from an app on this phone for certain. Asked once, right after the accept
    private val isCableLink: (Socket) -> Boolean = CableConnections::take,
) {
    private var serverSocket: ServerSocket? = null
    private val running = AtomicBoolean(false)
    @Volatile private var busy = false

    // Bind failures just report as unreachable, never fatal.
    fun start() {
        try {
            running.set(true)
            val socket = socketFactory.createServerSocket()
            try {
                socket.reuseAddress = true
                socket.bind(InetSocketAddress(InetAddress.getByName("0.0.0.0"), port), 10)
            } catch (e: Exception) {
                socket.close()  // retried on every acquire while the port is busy, so don't leak one each time
                throw e
            }
            serverSocket = socket
            busy = false
        } catch (e: Exception) {
            busy = e is java.net.BindException
            running.set(false)
            runCatching { android.util.Log.w(TAG, "Could not bind port $port", e) }  // unit tests have no Log
            return
        }
        thread(name = "session-accept", isDaemon = true) {
            while (running.get()) {
                try {
                    val socket = serverSocket?.accept() ?: break
                    val address = socket.inetAddress?.hostAddress.orEmpty()
                    val cable = isCableLink(socket)
                    if (!pending.tryAcquire(address)) {
                        try { socket.close() } catch (_: Exception) {}
                        continue
                    }
                    thread(name = "session-client", isDaemon = true) {
                        val held = AtomicBoolean(true)
                        val release = { if (held.getAndSet(false)) pending.release(address) }
                        try { handle(socket, cable, release) } finally { release() }
                    }
                } catch (e: Exception) {
                    if (!running.get()) break
                    android.util.Log.e(TAG, "Accept error", e)
                    // The socket went away underneath us: stop, so the next acquire binds again. Else (out of files, say) back off.
                    if (serverSocket?.isClosed != false) { running.set(false); break }
                    Thread.sleep(ACCEPT_RETRY_MS)
                }
            }
        }
    }

    // The last bind failed because something else holds the port (the other Telescope build, say).
    val portBusy: Boolean get() = busy

    // Bound and accepting; false after a failed bind or a dead accept loop.
    val listening: Boolean get() = running.get()

    fun stop() {
        running.set(false)
        try { serverSocket?.close() } catch (_: Exception) {}
    }

    private fun handle(socket: Socket, cable: Boolean, releaseSlot: () -> Unit) {
        try {
            val request = HttpWire.readRequest(socket, requestDeadlineMs) ?: return  // already responded/closed
            val out = socket.getOutputStream()
            val route = route(request.method, request.path)
            if (oldPort) {
                answerOldPort(socket, route, request); return
            }

            // Still listening on Wi-Fi in Local only on purpose: ping lets the desktop see the toggle is on and tell the user
            if (route !in REACHABLE_WHEN_LOCAL_ONLY && localOnly() && !isUsbPeer(socket)) {
                HttpWire.sendError(out, 403, "Forbidden"); return
            }

            if (route in setOf(Route.Hello, Route.Ping, Route.Session)) {
                computers().matchToken(HttpWire.bearerToken(request))?.let { computer ->
                    authenticatedContact(computer, request.headers, socket.inetAddress?.hostAddress)
                }
            }
            when (route) {
                Route.NotFound -> HttpWire.sendError(out, 404, "Not Found")
                Route.MethodNotAllowed -> HttpWire.sendError(out, 405, "Method Not Allowed")

                // Unauthenticated identity only (what the LAN announcement already broadcasts): lets a desktop
                // tell "a different phone is plugged in" from "your phone no longer recognizes this computer".
                Route.Hello -> {
                    val snap = commands.snapshot()
                    // Whether the app is in front is only told over USB, never to the network
                    val front = if (isUsbPeer(socket)) pairable() else null
                    HttpWire.sendJson(out, Json.encodeToString(
                        Hello.serializer(), Hello(PROTOCOL_VERSION, snap.phoneId, snap.phoneName, appVersion, appBuild, presence = 1, accessory = 1, accessoryPairing = true, pairable = front)))
                }

                Route.PairRequest, Route.PairReveal, Route.PairConfirm, Route.PairWait, Route.PairCancel -> {
                    val requests = pairing
                    if (requests == null) {
                        HttpWire.sendError(out, 404, "Not Found"); return
                    }
                    // Only a computer pairs this way, on the network or the cable link. Any app here could otherwise raise the prompt and answer for itself
                    if (!cable && (isUsbPeer(socket) || isThisPhone(socket))) {
                        HttpWire.sendError(out, 403, "Forbidden"); return
                    }
                    // Moves from the shared slots to pairing's own for the rest, the long wait included
                    releaseSlot()
                    val from = if (cable) CABLE else socket.inetAddress?.hostAddress.orEmpty()
                    if (!pairPending.tryAcquire(from)) {
                        HttpWire.sendError(out, 503, "Service Unavailable"); return
                    }
                    try {
                        answerPair(socket, out, request, requests, route, from)
                    } finally {
                        pairPending.release(from)
                    }
                }

                Route.Ping -> {
                    val computer = computers().matchToken(HttpWire.bearerToken(request))
                    if (computer == null) {
                        HttpWire.sendError(out, 401, "Unauthorized"); return
                    }
                    HttpWire.sendJson(
                        out,
                        Json.encodeToString(SessionSnapshot.serializer(), commands.snapshot(computer).copy(presence = 1)),
                    )
                }

                Route.Unpair -> {
                    // A computer can only revoke its own pairing: the token it authenticates with.
                    val computer = computers().matchToken(HttpWire.bearerToken(request))
                    if (computer == null) {
                        HttpWire.sendError(out, 401, "Unauthorized"); return
                    }
                    commands.unpair(computer)
                    HttpWire.sendJson(out, Json.encodeToString(ControlResult.serializer(), ControlResult(ok = true)))
                }

                Route.Session -> {
                    val computer = computers().matchToken(HttpWire.bearerToken(request))
                    if (computer == null) {
                        HttpWire.sendError(out, 401, "Unauthorized"); return
                    }
                    if (!HttpWire.isJsonBody(request)) {
                        HttpWire.sendError(out, 400, "Bad Request"); return
                    }
                    val body = HttpWire.readBody(socket, request) ?: return  // already responded
                    val params = HttpWire.parseJsonParams(body)
                    if (params == null) {
                        HttpWire.sendError(out, 400, "Bad Request"); return
                    }
                    // Unpaired while the body was arriving: the early check above is stale by now
                    if (computers().matchToken(HttpWire.bearerToken(request)) == null) {
                        HttpWire.sendError(out, 401, "Unauthorized"); return
                    }
                    val result = when (val action = params["action"]) {
                        "start" -> commands.start(StreamOpening.from(params), computer)
                        "stop" -> commands.stop(computer)
                        else -> ControlResult(ok = false, error = "unknown action '$action'")
                    }
                    HttpWire.sendJson(out, Json.encodeToString(ControlResult.serializer(), result))
                }
            }
        } catch (_: Exception) {
        } finally {
            try { socket.close() } catch (_: Exception) {}
        }
    }

    // An older computer asks who this is first, then pings with its token: only that token proves it is one of the paired
    // computers, so only a ping that carries it shows the notice. Everything else, session commands included, is refused.
    private fun answerOldPort(socket: Socket, route: Route, request: HttpWire.Request) {
        val out = socket.getOutputStream()
        if (route == Route.Hello) {
            if (localOnly() && !isUsbPeer(socket)) {
                HttpWire.sendError(out, 403, "Forbidden"); return
            }
            val snap = commands.snapshot()
            HttpWire.sendJson(out, Json.encodeToString(
                Hello.serializer(), Hello(PROTOCOL_VERSION, snap.phoneId, snap.phoneName, appVersion, appBuild, presence = 1)))
            return
        }
        if (route == Route.Ping) {
            computers().matchToken(HttpWire.bearerToken(request))?.let { onOldPortContact(it.name) }
        }
        HttpWire.sendError(out, 426, "Upgrade Required")
    }

    private fun answerPair(socket: Socket, out: java.io.OutputStream, request: HttpWire.Request, requests: PairRequests, route: Route, from: String) {
        if (!HttpWire.isJsonBody(request)) {
            HttpWire.sendError(out, 400, "Bad Request"); return
        }
        val body = HttpWire.readBody(socket, request) ?: return  // already responded
        val params = HttpWire.parseJsonParams(body)
        val answer = params?.let { pairAnswer(requests, route, it, from) }
        if (answer == null) {
            HttpWire.sendError(out, 400, "Bad Request"); return
        }
        HttpWire.sendJson(out, Json.encodeToString(PairAnswer.serializer(), answer))
    }

    // One step of pairing over the network or the cable link; null for a request that doesn't make sense (a 400)
    private fun pairAnswer(requests: PairRequests, route: Route, params: Map<String, String>, from: String): PairAnswer? {
        val session = params["session"].orEmpty()
        return when (route) {
            Route.PairRequest -> {
                val computer = newComputer(params, from) ?: return null
                val commit = params["commit"].orEmpty()
                if (commit.length != 64 || !commit.all { it in '0'..'9' || it in 'a'..'f' }) return null
                when (val opened = requests.open(computer, commit, from)) {
                    is PairRequests.Opened.Ok -> PairAnswer(ok = true, session = opened.session, nonce = opened.nonce)
                    is PairRequests.Opened.Refused -> PairAnswer(ok = false, error = opened.error, seconds = opened.seconds.takeIf { it > 0 })
                }
            }
            Route.PairReveal -> {
                val nonce = params["nonce"].orEmpty()
                if (requests.reveal(session, nonce, certSha256(), commands.snapshot().phoneId)) PairAnswer(ok = true)
                else PairAnswer(ok = false, error = "failed")
            }
            Route.PairConfirm -> {
                val token = params["token"].orEmpty()
                if (token.length !in MIN_TOKEN..MAX_TOKEN) return null
                if (requests.confirm(session, token)) PairAnswer(ok = true) else PairAnswer(ok = false, error = "failed")
            }
            Route.PairWait -> PairAnswer(ok = true, state = requests.await(session, PairRequests.LONGEST_WAIT_MS).wire)
            Route.PairCancel -> { requests.cancel(session); PairAnswer(ok = true) }
            else -> null
        }
    }

    enum class Route { Hello, Ping, Session, Unpair, PairRequest, PairReveal, PairConfirm, PairWait, PairCancel, NotFound, MethodNotAllowed }

    companion object {
        const val DEFAULT_PORT = 7480

        // Where the desktop's pairing server and the phone's session server were before the move to 7479 and 7480. Still
        // listened on for a couple of releases, only to tell an older Telescope on a computer to update.
        val OLD_PORTS = listOf(8765, 8766)

        // An old port's server; localOnly has no default, since the real port's Local only must hold here too.
        fun forOldPort(
            port: Int,
            computers: () -> PairedComputerList,
            commands: SessionCommands,
            socketFactory: javax.net.ServerSocketFactory,
            localOnly: () -> Boolean,
            onOldPortContact: (String?) -> Unit,
            isUsbPeer: (Socket) -> Boolean = LOOPBACK_IS_USB,
        ) = SessionServer(port, computers, commands, socketFactory = socketFactory, localOnly = localOnly, isUsbPeer = isUsbPeer,
            oldPort = true, onOldPortContact = onOldPortContact)

        private val LOOPBACK_IS_USB: (Socket) -> Boolean = { it.inetAddress?.isLoopbackAddress == true }

        // Loopback or an address of one of this phone's interfaces; a lookup that fails counts as this phone
        private val OWN_ADDRESS: (Socket) -> Boolean = { socket ->
            val peer = socket.inetAddress
            peer == null || peer.isLoopbackAddress || runCatching { NetworkInterface.getByInetAddress(peer) != null }.getOrDefault(true)
        }

        // A dev build runs next to the real app, and holding 8766 would stop an older real app from opening its session port
        fun oldPortsFor(buildType: String): List<Int> = if (buildType == "dev") emptyList() else OLD_PORTS
        const val ACCEPT_RETRY_MS = 200L

        // Optional metadata and presence capability are additive and do not bump this strictly matched protocol.
        // Bumped on incompatible shape changes. 2: /v1/hello, ping carries phoneId/phoneName, /v1/unpair. 3: TLS, pinned at pairing.
        const val PROTOCOL_VERSION = 3

        // Whose pair requests the cable link's are, in place of an address
        private const val CABLE = "cable"

        private const val TAG = "SessionServer"

        // What a Local only phone still answers off USB: the status check, and a computer revoking its own pairing.
        private val REACHABLE_WHEN_LOCAL_ONLY = setOf(Route.Ping, Route.Unpair, Route.NotFound, Route.MethodNotAllowed)

        private const val MAX_FIELD = 64
        private const val MAX_TOKEN = 128
        private const val MIN_TOKEN = 16
        private const val MAX_ADDRESSES = 4
        // A computer pairing holds two at most: its wait, and a cancel or confirm next to it
        const val PAIR_SLOTS = 4
        const val PAIR_SLOTS_PER_ADDRESS = 2

        // The computer a pair request names, or null when a field is missing or out of bounds. The address it came from
        // goes first: it reaches this phone by construction.
        internal fun newComputer(params: Map<String, String>, from: String?): PairRequests.NewComputer? {
            val id = params["computer_id"].orEmpty().trim()
            val name = params["computer_name"].orEmpty().trim()
            val tokenSha256 = params["token_sha256"].orEmpty()
            if (id.isEmpty() || id.length > MAX_FIELD || name.length > MAX_FIELD || !PairCode.isHash(tokenSha256)) return null
            val listed = params["addresses"].orEmpty().split(",").map { it.trim() }.filter { it.isNotEmpty() }
            if (listed.size > MAX_ADDRESSES || listed.any { !isValidIpv4(it) }) return null
            val addresses = (listOfNotNull(from?.takeIf { isValidIpv4(it) && !it.startsWith("127.") }) + listed).distinct().take(MAX_ADDRESSES)
            return PairRequests.NewComputer(id, name, tokenSha256, addresses)
        }

        fun route(method: String, path: String): Route = when (path) {
            "/v1/hello" -> if (method == "GET") Route.Hello else Route.MethodNotAllowed
            "/v1/ping" -> if (method == "GET") Route.Ping else Route.MethodNotAllowed
            "/v1/session" -> if (method == "POST") Route.Session else Route.MethodNotAllowed
            "/v1/unpair" -> if (method == "POST") Route.Unpair else Route.MethodNotAllowed
            "/v1/pair/request" -> if (method == "POST") Route.PairRequest else Route.MethodNotAllowed
            "/v1/pair/reveal" -> if (method == "POST") Route.PairReveal else Route.MethodNotAllowed
            "/v1/pair/confirm" -> if (method == "POST") Route.PairConfirm else Route.MethodNotAllowed
            "/v1/pair/wait" -> if (method == "POST") Route.PairWait else Route.MethodNotAllowed
            "/v1/pair/cancel" -> if (method == "POST") Route.PairCancel else Route.MethodNotAllowed
            else -> Route.NotFound
        }
    }
}
