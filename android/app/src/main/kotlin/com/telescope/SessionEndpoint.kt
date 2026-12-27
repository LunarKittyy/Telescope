package com.telescope

import android.content.Context
import android.os.SystemClock
import kotlinx.serialization.SerialName
import kotlinx.serialization.Serializable

// What `GET /v1/ping` answers with: the 200/401 status is the pairing verdict, this body is what the phone is doing.
@Serializable
data class SessionSnapshot(
    val protocol: Int,
    val streaming: Boolean,
    // Start in flight: desktop waits rather than retry.
    val busy: Boolean,
    // Local only: binds 127.0.0.1, reachable via adb not Wi-Fi (prevents desktop timeout).
    val localOnly: Boolean,
    // Stable per install; lets the desktop tell which paired phone answered, e.g. over a USB forward.
    val phoneId: String,
    val phoneName: String,
    // The other paired computer a running or starting stream belongs to, when it isn't the one asking.
    val streamingFor: String? = null,
    // The phone's two clocks sampled as the answer is made, so the desktop can turn frame capture times into its own clock.
    @SerialName("clock_boot_ns") val clockBootNs: Long? = null,
    @SerialName("clock_mono_ns") val clockMonoNs: Long? = null,
)

// appVersion/build: lets the desktop say which app needs updating instead of just "unreachable".
@Serializable
data class Hello(
    val protocol: Int,
    val phoneId: String,
    val phoneName: String,
    val appVersion: String = "",
    val build: Int = 0,
    // Over USB only: the main screen is in front, where a pairing offer sent over adb lands
    val pairable: Boolean? = null,
)

// What a /v1/pair step answers: ok, or why not (error, and seconds to wait), plus the step's own fields
@Serializable
data class PairAnswer(
    val ok: Boolean,
    val error: String? = null,
    val seconds: Int? = null,
    val session: String? = null,
    val nonce: String? = null,
    val state: String? = null,
)

// Narrow interface: server owns HTTP, this owns camera lifecycle - they don't cross.
// computer: the paired computer asking, or null for a request without one (hello).
interface SessionCommands {
    fun start(opening: StreamOpening? = null, computer: PairedComputer? = null): ControlResult
    fun stop(computer: PairedComputer? = null): ControlResult
    fun snapshot(computer: PairedComputer? = null): SessionSnapshot
    fun unpair(computer: PairedComputer)
}

// A stream belongs to the computer whose start opened it, or to the first one to watch a stream started on the phone.
// Another computer can't stop it or change its codec. An owner that has been unpaired no longer counts.
object StreamOwner {
    const val BUSY_OTHER = "busy_other"

    // The paired computer that has the stream instead of caller; null when caller may have it.
    fun other(ownerId: String?, caller: PairedComputer?, computers: PairedComputerList): PairedComputer? {
        if (ownerId == null || caller == null || ownerId == caller.id) return null
        return computers.computers.find { it.id == ownerId }
    }

    fun busyOther(owner: PairedComputer) = ControlResult(ok = false, error = BUSY_OTHER, computer = owner.name)
}

// The live stream service as far as a remote stop is concerned.
interface StopTarget {
    fun otherOwner(caller: PairedComputer?): PairedComputer?
    fun stop(op: String)
}

// Runs where the stop actually happens (the main thread): a start queued for another computer may have reached the
// service since the request was answered, and that stream isn't this computer's to stop.
internal fun stopForComputer(service: StopTarget?, computer: PairedComputer?): Boolean {
    if (service == null || service.otherOwner(computer) != null) return false
    service.stop("remoteStop")
    return true
}

// Runs [step] where [post] puts it and waits until it's done, though no longer than [timeoutMs].
internal fun runAndWait(timeoutMs: Long, post: (Runnable) -> Boolean, step: () -> Unit) {
    val done = java.util.concurrent.CountDownLatch(1)
    if (post(Runnable { try { step() } finally { done.countDown() } })) done.await(timeoutMs, java.util.concurrent.TimeUnit.MILLISECONDS)
}

// Counts the app screens on show: the first one up and the last one gone are the only changes anyone needs to hear of.
class VisibleScreens(private val onFirst: () -> Unit, private val onNone: () -> Unit) {
    private var count = 0

    @Synchronized
    fun started() { if (count++ == 0) onFirst() }

    @Synchronized
    fun stopped() { if (count > 0 && --count == 0) onNone() }

    @Synchronized
    fun any(): Boolean = count > 0
}

// Refcount design: Activity, stream service and waiting service hold tags; first acquire binds port, last release closes.
object SessionEndpoint {
    const val OWNER_ACTIVITY = "activity"
    const val OWNER_SERVICE = "service"
    const val OWNER_WAITING = "waiting"  // WaitingService, while "Wait for my computer" is on
    const val OWNER_ACCESSORY = "accessory"  // the USB cable link, while the computer has the phone in accessory mode (AccessoryLink)
    const val OWNER_STOPPED = "stopped"  // briefly after a stream stops, so its computer hears it stopped rather than dropped

    private const val STOPPED_HOLD_MS = 6_000L  // the computer asks within a second or two of its stream ending

    private const val RETRY_MS = 3_000L  // while held, what isn't right (port busy, storage full, no announcement) is tried again this often
    private const val CHECK_MS = 60_000L  // and with all of it right, only a look for trouble nobody reported

    private val owners = mutableSetOf<String>()
    private var server: SessionServer? = null
    private var oldServer: SessionServer? = null
    val oldComputer = OldComputerNotice()
    private var announcer: LanAnnouncer? = null
    private var presence: PresenceWorker? = null
    private var presenceGeneration = 0L
    @Volatile var presenceDegraded = false
        private set
    @Volatile private var watch: EndpointWatch? = null
    private var stoppedHold: java.util.TimerTask? = null

    @Synchronized
    fun acquire(context: Context, owner: String) {
        val app = context.applicationContext
        owners.add(owner)
        if (presence == null) {
            val generation = ++presenceGeneration
            presence = PresenceWorker(app, { isHeldBy(OWNER_WAITING) && !screens.any() }) { degraded ->
                synchronized(this) {
                    if (generation == presenceGeneration) {
                        if (degraded && !presenceDegraded) android.util.Log.w("SessionEndpoint", "Network presence unavailable, normal connection checks still work")
                        presenceDegraded = degraded
                    }
                }
            }
        }
        presence?.hint()
        bindSoon(app)
        if (watch == null) {
            watch = EndpointWatch(RETRY_MS, CHECK_MS) { look(app) }.also { it.later() }
            PairedComputers.addListener(pairingsChanged)
        }
    }

    private val pairingsChanged: () -> Unit = { watch?.later() }  // they may not have fitted in the storage

    // The server's accept loop or the announcement ended without having been asked to
    private val broke: () -> Unit = { watch?.soon() }

    private fun look(app: Context): Boolean {
        storageFull = !PhoneTls.save(app) or !PairedComputers.save(app)
        rebind(app)
        return !storageFull && settled
    }

    @get:Synchronized
    private val settled: Boolean get() = server?.listening == true && !oldPortMissing && announcer?.settled == true

    // A stream just stopped: keep answering /v1/ping for a bit even if the app leaves the screen right away.
    @Synchronized
    fun holdAfterStop(context: Context) {
        acquire(context, OWNER_STOPPED)
        stoppedHold?.cancel()
        stoppedHold = watch?.after(STOPPED_HOLD_MS) { release(OWNER_STOPPED) }
    }

    // The port was busy (the other Telescope build, an old socket after an update), the accept loop died or Android refused the LAN announcement: try again
    @Synchronized
    private fun rebind(app: Context) {
        if (owners.isEmpty()) return
        if (server?.listening != true || oldPortMissing) bind(app)
        else announcer?.start(SessionServer.DEFAULT_PORT)
    }

    private val oldPortMissing: Boolean get() = SessionServer.opensOldPort(BuildConfig.BUILD_TYPE) && oldServer?.listening != true

    // Callers are often the main thread: the first start makes the TLS identity (keys and a file) and opens the port, so a worker does both
    private val binder = lazy { java.util.concurrent.Executors.newSingleThreadExecutor { Thread(it, "session-bind").apply { isDaemon = true } } }

    private fun bindSoon(app: Context) {
        binder.value.execute {
            try { PhoneTls.identity(app) } catch (_: Exception) {}  // outside the lock: only this worker waits on the file
            synchronized(this) { if (owners.isNotEmpty()) bind(app) }
        }
    }

    private fun bind(app: Context) {
        // A server whose bind failed or whose accept loop died is replaced, not kept forever.
        if (server?.listening == true) {
            announcer?.start(SessionServer.DEFAULT_PORT)  // retries an announcement that failed; a no-op otherwise
            bindOldPort(app)
            return
        }
        server?.stop()
        announcer?.stop()
        server = try {
            SessionServer(
                port = SessionServer.DEFAULT_PORT,
                computers = { PairedComputers.list(app) },
                commands = ServiceSessionCommands(app),
                socketFactory = PhoneTls.identity(app).serverSocketFactory(),
                localOnly = { StreamPrefs.localOnly(app) },
                authenticatedContact = { computer, headers, address -> PairedComputers.authenticatedContact(app, computer, headers, address) },
                pairing = NetworkPairing.requests,
                certSha256 = { PhoneTls.identity(app).fingerprint },
                pairable = { NetworkPairing.requests.inFront },
                onOldComputer = { oldComputer.asked(it) },
                onDead = broke,
            ).also { it.start() }
        } catch (e: Exception) {
            android.util.Log.e("SessionEndpoint", "Could not start the session server", e)  // storage full saving the identity, say
            null
        }
        if (server?.listening == true) announcer = LanAnnouncer(app, broke).also { it.start(SessionServer.DEFAULT_PORT) }
        if (server?.listening == true) bindOldPort(app)
        portBusy = server?.portBusy == true
    }

    // Only to tell an older Telescope on a computer to update. Retried while something else has the port.
    private fun bindOldPort(app: Context) {
        if (!oldPortMissing) return
        oldServer?.stop()
        oldServer = try {
            SessionServer.forOldPort(
                port = SessionServer.OLD_PORT,
                computers = { PairedComputers.list(app) },
                commands = ServiceSessionCommands(app),
                socketFactory = PhoneTls.identity(app).serverSocketFactory(),
                localOnly = { StreamPrefs.localOnly(app) },
                onOldComputer = { oldComputer.asked(it) },
                onDead = broke,
            ).also { it.start() }
        } catch (e: Exception) {
            null
        }
    }

    // Another app holds the session port: the main screen says so instead of the phone just not answering.
    @Volatile var portBusy = false
        private set

    // The key or the pairings couldn't be saved: they work until the app closes, and are saved as soon as there's room
    @Volatile var storageFull = false
        private set

    // Local only was toggled: announce or go quiet to match.
    @Synchronized
    fun refreshAnnouncement() {
        presence?.refresh()
        val a = announcer ?: return
        a.stop()
        a.start(SessionServer.DEFAULT_PORT)
        watch?.later()  // Android may refuse it
    }

    @Synchronized
    fun release(owner: String) {
        if (!owners.remove(owner)) return
        if (owners.isNotEmpty()) return
        stoppedHold = null
        presenceGeneration++
        presence?.stop()
        presence = null
        presenceDegraded = false
        watch?.stop()
        watch = null
        PairedComputers.removeListener(pairingsChanged)
        server?.stop()
        server = null
        portBusy = false
        oldServer?.stop()
        oldServer = null
        announcer?.stop()
        announcer = null
    }

    // Each app screen (main, settings) calls these from onStart/onStop, so moving between them never drops the endpoint.
    private var appContext: Context? = null
    private val screens = VisibleScreens(
        onFirst = { appContext?.let { acquire(it, OWNER_ACTIVITY) } },
        onNone = { release(OWNER_ACTIVITY) },
    )

    fun screenStarted(context: Context) {
        appContext = context.applicationContext
        CameraWarmup.warmUp(context)  // reads the lenses in the background, so a stream's start has them ready
        screens.started()
        presence?.hint()
    }

    fun screenStopped() { screens.stopped(); presence?.hint() }

    @Synchronized
    fun isHeldBy(owner: String): Boolean = owner in owners
}

// Busy from an accepted start until the service has had a moment to report on it. A start can fail within milliseconds
// (Android refusing the camera, say), before the computer's first poll; without this the computer never sees busy and
// waits out its whole timeout instead of saying the camera stopped before it finished starting.
open class StartWindow(private val clock: () -> Long) {
    private data class QueuedStart(
        val owner: String?,
        val onAbort: (() -> Unit)?,
    )

    @Volatile private var until = 0L
    private var issued = 0L
    // Starts accepted and not stopped yet, by ticket: whose each one is (null when nobody is named)
    private val queued = mutableMapOf<Long, QueuedStart>()
    private val cancelled = mutableSetOf<Long>()
    private var settled = 0L  // every start up to this ticket has reached the service
    private var refused = 0L  // the last one Android didn't let have the camera

    // The ticket goes to the service with the start, so abort() can tell it which starts were stopped before they ran.
    @Synchronized
    fun begin(owner: String? = null, onAbort: (() -> Unit)? = null): Long {
        val now = clock()
        if (now >= until) queued.clear()  // the window had closed: those starts are long past
        if (cancelled.size > MAX_REMEMBERED) cancelled.removeAll { it <= issued - MAX_REMEMBERED }
        until = now + PENDING_MS
        queued[++issued] = QueuedStart(owner, onAbort)
        return issued
    }

    // A stop arrived while a start was still queued: the starts it may cancel are cancelled, and the window closes unless
    // another computer's start is still waiting in it. A stop from a known computer leaves a start queued for another alone.
    fun abort(by: String? = null): Boolean {
        val callbacks: List<() -> Unit>
        synchronized(this) {
            if (!open()) return false
            val mine = queued.filterValues { entry -> entry.owner == null || by == null || entry.owner == by }.keys.toList()
            if (mine.isEmpty()) return false
            cancelled.addAll(mine)
            callbacks = mine.mapNotNull { queued.remove(it)?.onAbort }
            if (queued.isEmpty()) until = 0L
        }
        callbacks.forEach { it() }
        return true
    }

    @Synchronized
    fun aborted(ticket: Long): Boolean = ticket in cancelled

    // The service left StartingServer: stay busy just long enough for one poll to see it, then report its own state.
    @Synchronized
    fun settle() {
        until = minOf(until, clock() + SETTLE_MS)
        settled = issued
        (this as Object).notifyAll()
    }

    // Android 14 and newer let the service start and then refuse it the camera while the app isn't on screen. Before settle()
    @Synchronized
    fun refuse(ticket: Long) { refused = ticket }

    // Waits for a start to reach the service (at most waitMs) and says whether Android refused it there; the window closes then
    @Synchronized
    fun wasRefused(ticket: Long, waitMs: Long): Boolean {
        val until = System.nanoTime() + waitMs * 1_000_000
        while (settled < ticket) {
            val left = (until - System.nanoTime()) / 1_000_000
            if (left <= 0) return false
            (this as Object).wait(left)
        }
        return (refused == ticket).also { if (it) cancel(ticket) }
    }

    fun open(): Boolean = clock() < until

    // This start couldn't be made: only its own ticket leaves, and the window closes unless another start still waits in it
    @Synchronized
    fun cancel(ticket: Long) {
        queued.remove(ticket)
        if (queued.isEmpty()) until = 0L
    }

    companion object {
        const val PENDING_MS = 5_000L  // the service never got to onStartCommand
        const val SETTLE_MS = 1_500L   // three of the computer's 0.5 s polls
        private const val MAX_REMEMBERED = 32
    }
}

object SessionStartWindow : StartWindow({ android.os.SystemClock.elapsedRealtime() })

// Well inside the 3 s a computer waits for an answer
private const val STOP_WAIT_MS = 1_500L
private const val START_WAIT_MS = 1_000L

// Holds app Context only: socket thread may outlive component that acquired endpoint.
private class ServiceSessionCommands(private val context: Context) : SessionCommands {

    override fun start(opening: StreamOpening?, computer: PairedComputer?): ControlResult {
        val service = CameraStreamService.instance
        service?.otherOwner(computer)?.let { return StreamOwner.busyOther(it) }
        if (service?.isStreaming == true) {
            computer?.let { service.claim(it) }  // one started on the phone is this computer's from now on
            return ControlResult(ok = true)
        }
        // Same guard as MainActivity.isBusy().
        if (service != null && service.state != StreamState.Idle && service.state != StreamState.Failed) {
            return ControlResult(ok = false, error = "busy")
        }
        return when (val result = StreamLauncher.startFromPrefs(context, opening, owner = computer?.id)) {
            is StreamLauncher.Result.Started ->
                if (SessionStartWindow.wasRefused(result.ticket, START_WAIT_MS)) ControlResult(ok = false, error = "start_refused") else ControlResult(ok = true)
            is StreamLauncher.Result.AlreadyStreaming -> ControlResult(ok = true)
            is StreamLauncher.Result.Rejected -> ControlResult(ok = false, error = result.reason)
        }
    }

    override fun stop(computer: PairedComputer?): ControlResult {
        val service = CameraStreamService.instance
        // Another computer's stream carries on, and so does a start it has queued
        service?.otherOwner(computer)?.let { return StreamOwner.busyOther(it) }
        // A start still queued (no instance yet, or one before onStartCommand) must not open the camera after this stop
        SessionStartWindow.abort(computer?.id)
        if (service == null) return ControlResult(ok = true)
        // On the main thread like every other stop, not this socket thread racing them, and checked again there. Answered once it
        // ran: the computer may start again right after, and a start that still found this stream would be told it's on
        runAndWait(STOP_WAIT_MS, android.os.Handler(android.os.Looper.getMainLooper())::post) {
            val live = CameraStreamService.instance
            stopForComputer(live?.let { svc ->
                object : StopTarget {
                    override fun otherOwner(caller: PairedComputer?) = svc.otherOwner(caller)
                    override fun stop(op: String) = svc.stopStreaming(op)
                }
            }, computer)
        }
        return ControlResult(ok = true)
    }

    override fun snapshot(computer: PairedComputer?): SessionSnapshot {
        val service = CameraStreamService.instance
        val state = service?.state ?: StreamState.Idle
        return SessionSnapshot(
            protocol = SessionServer.PROTOCOL_VERSION,
            streaming = state == StreamState.Streaming,
            busy = SessionStartWindow.open() || (
                state != StreamState.Idle &&
                    state != StreamState.Streaming &&
                    state != StreamState.Failed
                ),
            localOnly = StreamPrefs.localOnly(context),
            phoneId = PairedComputers.phoneId(context),
            phoneName = PairedComputers.phoneName(context),
            streamingFor = service?.otherOwner(computer)?.name,
            clockBootNs = SystemClock.elapsedRealtimeNanos(),
            clockMonoNs = System.nanoTime(),
        )
    }

    override fun unpair(computer: PairedComputer) {
        PairedComputers.remove(context, computer.id)
    }
}
