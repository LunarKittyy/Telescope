package com.telescope

import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.pm.PackageInstaller
import android.content.pm.PackageManager
import android.content.pm.Signature
import android.os.Build
import android.os.Handler
import android.os.Looper
import java.io.File
import java.util.concurrent.CopyOnWriteArraySet

// The phone app's own updates: check the channel's manifest.json, download the APK, verify its checksum
// and signer, and hand it to Android's installer (which asks the user to confirm). One shared state, so
// the update card shows the same thing after the activity is recreated.
object Updater {

    sealed class State {
        open val manifest: UpdateManifest? get() = null
        // The update a tap on the button installs now
        val installable: UpdateManifest? get() = manifest.takeIf { this is Available || this is Failed }

        object Idle : State()
        object Checking : State()
        object UpToDate : State()
        object CheckFailed : State()  // offline, or GitHub didn't answer
        data class Available(override val manifest: UpdateManifest) : State()
        data class Downloading(override val manifest: UpdateManifest, val percent: Int) : State()
        data class Installing(override val manifest: UpdateManifest, val sinceMs: Long = IntervalClock.nowMs()) : State()
        data class Failed(val message: String, override val manifest: UpdateManifest?) : State()
    }

    private const val PREFS = "updates"
    private const val KEY_CHANNEL = "channel"
    private const val KEY_LAST_CHECK = "last_check_ms"
    private val http = UpdateHttp("Telescope-Android/${BuildConfig.VERSION_NAME}")

    @Volatile var state: State = State.Idle
        private set
    @Volatile private var checkedThisRun = false
    // Held while the channel is written, a check starts and a check's result is published, so a switch lands either before the result is judged or after it is out, and one check runs at a time.
    private val lock = Any()
    private var checkId = 0L
    private val listeners = CopyOnWriteArraySet<() -> Unit>()
    private val main = Handler(Looper.getMainLooper())

    fun addListener(l: () -> Unit) { listeners.add(l) }
    fun removeListener(l: () -> Unit) { listeners.remove(l) }

    private fun set(newState: State) {
        state = newState
        main.post { listeners.forEach { it() } }
    }

    fun channel(context: Context): String =
        prefs(context).getString(KEY_CHANNEL, null) ?: UpdateLogic.defaultChannel(BuildConfig.CHANNEL)

    fun setChannel(context: Context, channel: String) {
        synchronized(lock) { prefs(context).edit().putString(KEY_CHANNEL, channel).apply() }
        check(context)
    }

    // Local builds ("dev") are signed with a debug key, so no release could install over them anyway.
    fun canUpdate(): Boolean = BuildConfig.CHANNEL != "dev"

    // An install the user walked away from goes back to Available, so the button works again.
    fun recoverStuckInstall() {
        val installing = state as? State.Installing ?: return
        if (canUpdate() && UpdateLogic.installStuck(installing.sinceMs, IntervalClock.nowMs())) {
            installSessionId = UpdateLogic.NO_SESSION
            installCancelled()
        }
    }

    // The installer session of the attempt in progress; a late result from an older one is ignored
    @Volatile private var installSessionId = UpdateLogic.NO_SESSION

    internal fun isActiveSession(reported: Int): Boolean = UpdateLogic.fromActiveSession(reported, installSessionId)

    // Once each time the app starts, then daily while it stays open.
    fun maybeCheck(context: Context) {
        if (state !is State.Downloading && state !is State.Installing) {
            File(context.applicationContext.cacheDir, "updates").listFiles()?.forEach { it.delete() }
        }
        if (!canUpdate()) return
        recoverStuckInstall()
        if (state !is State.Idle && state !is State.UpToDate && state !is State.CheckFailed) return
        val last = prefs(context).getLong(KEY_LAST_CHECK, 0)
        if (!checkedThisRun || UpdateLogic.checkDue(last, System.currentTimeMillis())) check(context)
    }

    fun check(context: Context) {
        val app = context.applicationContext
        val id = synchronized(lock) {
            if (state is State.Checking || state is State.Downloading || state is State.Installing) return
            checkedThisRun = true
            set(State.Checking)
            ++checkId
        }
        Thread { runCheck(app, id) }.start()
    }

    // Asks the current channel until an answer is for the channel still picked, and only publishes while this check still owns the Checking state.
    private fun runCheck(app: Context, id: Long) {
        while (true) {
            val channel = channel(app)
            val fetched = try {
                Result.success(http.fetchManifest(UpdateLogic.manifestUrl(channel)))
            } catch (e: Exception) {
                Result.failure(e)  // offline is normal; the next launch or Check tries again
            }
            val published = synchronized(lock) {
                if (!UpdateLogic.checkOwnsState(state is State.Checking, id, checkId)) return
                // The channel was switched while it was being asked: this answer is dropped and the new channel is asked
                if (!UpdateLogic.resultWanted(channel, channel(app))) return@synchronized false
                val manifest = fetched.getOrNull()
                if (fetched.isFailure) {
                    set(State.CheckFailed)
                } else {
                    prefs(app).edit().putLong(KEY_LAST_CHECK, System.currentTimeMillis()).apply()
                    set(
                        if (manifest != null && UpdateLogic.isNewer(manifest, BuildConfig.VERSION_CODE)) {
                            State.Available(manifest)
                        } else {
                            State.UpToDate
                        },
                    )
                }
                true
            }
            if (published) return
        }
    }

    // Downloads, verifies and installs. The caller has already made sure installs are allowed.
    fun downloadAndInstall(context: Context, manifest: UpdateManifest) {
        val app = context.applicationContext
        if (UpdateLogic.apkAsset(manifest) == null) return
        if (streamBusyNow()) return
        synchronized(lock) {  // under the lock, so a check's answer in flight can't land on top of it
            if (!UpdateLogic.downloadMayStart(state is State.Downloading, state is State.Installing)) return
            set(State.Downloading(manifest, 0))
        }
        Thread {
            val apk = File(File(app.cacheDir, "updates").apply { mkdirs() }, "Telescope.apk")
            try {
                val (selected, downloadProblem) = http.downloadUpdate(manifest, apk, app.strings(),
                    fetchLatest = { http.fetchManifest(UpdateLogic.manifestUrl(manifest.channel)) },
                    progress = { current, pct -> set(State.Downloading(current, pct)) })
                val problem = downloadProblem ?: UpdateLogic.checked(
                    { verifyApk(app, apk, selected) }, { app.getString(R.string.update_error_verify) })
                if (problem != null) {
                    set(State.Failed(problem, selected))
                    return@Thread
                }
                // Last look before the installer opens, since a stream can start during the download
                if (streamBusyNow()) {
                    set(State.Available(selected))
                    return@Thread
                }
                set(State.Installing(selected))
                try {
                    if (!install(app, apk)) set(State.Available(selected))
                } catch (e: Exception) {
                    set(State.Failed(app.getString(R.string.update_error_install_start), selected))
                }
            } finally {
                // PackageInstaller copies the APK into its own session before install() returns
                apk.delete()
            }
        }.start()
    }

    // A clear message instead of the installer's vague "App not installed" when the key differs.
    private fun verifyApk(context: Context, apk: File, manifest: UpdateManifest): String? {
        val pm = context.packageManager
        val flags = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
            PackageManager.GET_SIGNING_CERTIFICATES
        } else {
            @Suppress("DEPRECATION") PackageManager.GET_SIGNATURES
        }
        val archive = pm.getPackageArchiveInfo(apk.path, flags) ?: return context.getString(R.string.update_error_not_an_app)
        if (archive.packageName != context.packageName) return context.getString(R.string.update_error_not_telescope)
        val installed = pm.getPackageInfo(context.packageName, flags)
        val theirs = signers(archive)
        val ours = signers(installed)
        if (theirs.isNotEmpty() && ours.isNotEmpty() && theirs != ours) {
            return context.getString(R.string.update_error_signature, UpdateLogic.displayVersion(manifest))
        }
        return null
    }

    private fun signers(info: android.content.pm.PackageInfo): Set<Signature> =
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
            info.signingInfo?.apkContentsSigners?.toSet().orEmpty()
        } else {
            @Suppress("DEPRECATION") info.signatures?.toSet().orEmpty()
        }

    // False when a stream started meanwhile and the session was abandoned instead of committed.
    private fun install(context: Context, apk: File): Boolean {
        val installer = context.packageManager.packageInstaller
        val params = PackageInstaller.SessionParams(PackageInstaller.SessionParams.MODE_FULL_INSTALL)
        params.setAppPackageName(context.packageName)
        val sessionId = installer.createSession(params)
        installSessionId = sessionId
        return UpdateLogic.abandonOnFailure({ installer.abandonSession(sessionId) }) {
            installer.openSession(sessionId).use { session ->
                session.openWrite("Telescope.apk", 0, apk.length()).use { out ->
                    apk.inputStream().use { it.copyTo(out) }
                    session.fsync(out)
                }
                if (streamBusyNow()) {
                    session.abandon()
                    return@use false
                }
                val flags = PendingIntent.FLAG_UPDATE_CURRENT or
                    (if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) PendingIntent.FLAG_MUTABLE else 0)
                val intent = Intent(context, UpdateInstallReceiver::class.java)
                val pending = PendingIntent.getBroadcast(context, sessionId, intent, flags)
                session.commit(pending.intentSender)
                true
            }
        }
    }

    // From UpdateInstallReceiver: the installer finished without replacing this app.
    internal fun installFinished(context: Context, ok: Boolean, message: String?) {
        val manifest = (state as? State.Installing)?.manifest
        if (ok) { set(State.UpToDate); return }
        set(State.Failed(message?.takeIf { it.isNotBlank() }?.let { context.getString(R.string.update_error_not_installed_because, it) }
            ?: context.getString(R.string.update_error_not_installed), manifest))
    }

    // A stream started while the installer was preparing: drop the session and go back to Available.
    internal fun deferInstall(context: Context, sessionId: Int) {
        if (sessionId >= 0) runCatching { context.packageManager.packageInstaller.abandonSession(sessionId) }
        installCancelled()
    }

    internal fun installCancelled() {
        val manifest = (state as? State.Installing)?.manifest ?: return
        set(State.Available(manifest))
    }

    private fun prefs(context: Context) = context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
}

// Where Android reports on the install session. Needs to launch the confirm screen itself.
class UpdateInstallReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        if (!Updater.isActiveSession(intent.getIntExtra(PackageInstaller.EXTRA_SESSION_ID, -1))) return
        when (intent.getIntExtra(PackageInstaller.EXTRA_STATUS, PackageInstaller.STATUS_FAILURE)) {
            PackageInstaller.STATUS_PENDING_USER_ACTION -> {
                val confirm = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                    intent.getParcelableExtra(Intent.EXTRA_INTENT, Intent::class.java)
                } else {
                    @Suppress("DEPRECATION") intent.getParcelableExtra(Intent.EXTRA_INTENT)
                }
                if (confirm == null) {
                    Updater.installFinished(context, false, null)
                    return
                }
                // The very last look before the confirmation screen can appear
                if (streamBusyNow()) {
                    Updater.deferInstall(context, intent.getIntExtra(PackageInstaller.EXTRA_SESSION_ID, -1))
                    return
                }
                confirm.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                runCatching { context.startActivity(confirm) }
                    .onFailure { Updater.installFinished(context, false, null) }
            }
            PackageInstaller.STATUS_SUCCESS -> Updater.installFinished(context, true, null)
            PackageInstaller.STATUS_FAILURE_ABORTED -> Updater.installCancelled()
            else -> Updater.installFinished(context, false, intent.getStringExtra(PackageInstaller.EXTRA_STATUS_MESSAGE))
        }
    }
}
