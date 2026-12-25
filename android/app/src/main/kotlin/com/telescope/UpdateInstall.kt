package com.telescope

import android.content.ActivityNotFoundException
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.provider.Settings
import android.widget.TextView
import androidx.appcompat.app.AppCompatActivity

// A held update installs once the screen is back from "Allow from this source", but never over a stream that started meanwhile
fun shouldResumePendingUpdate(hasPending: Boolean, canInstall: Boolean, streaming: Boolean): Boolean =
    hasPending && canInstall && !streaming

// Read straight from the running service and the start window, since an activity's bound service can lag behind a start that came from the computer
fun streamBusyNow(): Boolean {
    val state = CameraStreamService.instance?.state ?: StreamState.Idle
    return streamBusy(state, SessionStartWindow.open())
}

fun streamBusy(state: StreamState, startWindowOpen: Boolean): Boolean =
    startWindowOpen || (state != StreamState.Idle && state != StreamState.Failed)

// What the main screen's card and Settings say about an update; found is their own words for one that's ready
fun Context.showUpdate(state: Updater.State, manifest: UpdateManifest, streaming: Boolean, text: TextView, button: TextView, found: (String) -> String) {
    val version = "Telescope ${UpdateLogic.displayVersion(manifest)}"
    text.show(when (state) {
        is Updater.State.Downloading -> getString(R.string.update_downloading, version, state.percent)
        is Updater.State.Installing -> getString(R.string.update_installing, version)
        is Updater.State.Failed -> state.message
        else -> if (streaming) getString(R.string.update_stop_streaming_first, version) else found(version)
    })
    val busy = state is Updater.State.Downloading || state is Updater.State.Installing
    button.show(getString(if (busy) R.string.updating else if (state is Updater.State.Failed) R.string.try_again else R.string.update))
    button.isEnabled = !busy && !streaming
}

fun AppCompatActivity.canInstallUpdates(): Boolean = packageManager.canRequestPackageInstalls()

// Some phones leave a settings screen out: the app's own settings page then, rather than a crash
fun AppCompatActivity.openSettings(intent: Intent) {
    try {
        startActivity(intent)
    } catch (_: ActivityNotFoundException) {
        try {
            startActivity(Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS, Uri.parse("package:$packageName")))
        } catch (_: ActivityNotFoundException) {}
    }
}

// Installs the update, or first asks for "Allow from this source", which Android asks once per app. `waitForAllow` holds the update until the screen is back from that setting.
fun AppCompatActivity.installUpdate(manifest: UpdateManifest, waitForAllow: (UpdateManifest?) -> Unit) {
    if (canInstallUpdates()) {
        Updater.downloadAndInstall(this, manifest)
        return
    }
    waitForAllow(manifest)
    lookDialog()
        .setTitle(R.string.allow_installs_title)
        .setMessage(R.string.allow_installs_message)
        .setNegativeButton(R.string.cancel) { _, _ -> waitForAllow(null) }
        .setPositiveButton(R.string.open_settings) { _, _ ->
            openSettings(Intent(Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES, Uri.parse("package:$packageName")))
        }
        .showLook()
}
