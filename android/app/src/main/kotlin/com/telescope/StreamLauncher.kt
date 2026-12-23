package com.telescope

import android.Manifest
import android.content.Context
import android.content.Intent
import androidx.core.app.NotificationManagerCompat
import androidx.core.content.ContextCompat

// Single start point for CameraStreamService, opening with the selection the computer last picked.
object StreamLauncher {

    sealed interface Result {
        object Started : Result
        object AlreadyStreaming : Result
        // Reason is machine-readable token, not display text; desktop maps to UI message.
        data class Rejected(val reason: String) : Result
    }

    // Remote path: reachable only while MainActivity is visible, a stream runs, or WaitingService waits. While it waits,
    // the stream runs under its foreground service: Android 14+ refuses a new camera foreground service started from the
    // background. Otherwise Android may still refuse the start (Rejected) or the camera (the service then fails and stops
    // itself).
    fun start(
        context: Context,
        selection: StreamPrefs.Selection?,
        remote: Boolean = false,
        fps: Int? = null,
        cameraOff: Boolean = false,
        owner: String? = null,
        codec: String? = null,
        overdrive: Boolean = false,
    ): Result {
        if (CameraStreamService.instance?.isStreaming == true) return Result.AlreadyStreaming
        if (ContextCompat.checkSelfPermission(context, Manifest.permission.CAMERA)
            != android.content.pm.PackageManager.PERMISSION_GRANTED
        ) {
            return Result.Rejected("no_camera_permission")
        }

        val covered = WaitingService.covering
        if (remote && !RemoteStartPolicy.allowed(
                foreground = SessionEndpoint.isHeldBy(SessionEndpoint.OWNER_ACTIVITY),
                notificationsShown = NotificationManagerCompat.from(context).areNotificationsEnabled() &&
                    channelShown(context, if (covered) WaitingService.CHANNEL_ID else CameraStreamService.CHANNEL_ID),
            )
        ) return Result.Rejected(RemoteStartPolicy.REFUSED)

        // Reserve camera ownership atomically so a remote start cannot race an active Camera2 probe.
        // Overlapping STREAM leases are allowed during startup so a duplicate start still reaches duplicateStart.
        val lease = CameraOwnership.tryAcquire(CameraOwner.STREAM, adopted = false)
            ?: return if (CameraStreamService.instance?.isStreaming == true) Result.AlreadyStreaming else Result.Rejected("busy")

        val intent = Intent(context, CameraStreamService::class.java).apply {
            putExtra(CameraStreamService.EXTRA_LOCAL_ONLY, StreamPrefs.localOnly(context))
            putExtra(CameraStreamService.EXTRA_REMOTE, remote)
            putExtra(CameraStreamService.EXTRA_COVERED, covered)
            putExtra(CameraStreamService.EXTRA_OWNERSHIP_LEASE, lease.id)
            if (selection != null) {
                putExtra(CameraStreamService.EXTRA_CAMERA_ID, selection.cameraId)
                putExtra(CameraStreamService.EXTRA_LOGICAL_ID, selection.logicalId)
                putExtra(CameraStreamService.EXTRA_WIDTH, selection.width)
                putExtra(CameraStreamService.EXTRA_HEIGHT, selection.height)
                putExtra(CameraStreamService.EXTRA_OIS, selection.ois)
            }
            if (fps != null) putExtra(CameraStreamService.EXTRA_FPS, fps)
            putExtra(CameraStreamService.EXTRA_CAMERA_OFF, cameraOff)
            if (owner != null) putExtra(CameraStreamService.EXTRA_OWNER, owner)
            if (codec != null) putExtra(CameraStreamService.EXTRA_CODEC, codec)
            putExtra(CameraStreamService.EXTRA_OVERDRIVE, overdrive)
        }
        // Opened before the start, or a service that settles first would have its settle() undone;
        // a stop-before-start abort releases the unadopted lease at once rather than waiting for PENDING_MS.
        val ticket = SessionStartWindow.begin(owner) {
            CameraOwnership.releaseIfUnadopted(lease.id)
        }
        intent.putExtra(CameraStreamService.EXTRA_START_TICKET, ticket)
        return try {
            // A plain start is allowed: the waiting service already keeps the app in the foreground.
            if (covered) context.startService(intent) else ContextCompat.startForegroundService(context, intent)
            Result.Started
        } catch (e: Exception) {
            CameraOwnership.release(lease.id)
            SessionStartWindow.cancel(ticket)
            android.util.Log.w("StreamLauncher", "Could not start stream service", e)
            Result.Rejected("start_refused")
        }
    }

    // False when the user turned off this notification channel (API 26+), which hides the notification as well
    private fun channelShown(context: Context, id: String): Boolean {
        val channel = NotificationManagerCompat.from(context).getNotificationChannel(id)
        return RemoteStartPolicy.channelShown(channel?.importance)
    }

    // Remote start using the remembered selection, at the size and rate the computer asks for when it says.
    // owner: the id of the paired computer asking, which the stream then belongs to (StreamOwner).
    fun startFromPrefs(context: Context, opening: StreamOpening? = null, owner: String? = null): Result {
        val remembered = StreamPrefs.lastSelection(context)
        val selection = if (opening?.width != null && opening.height != null)
            (remembered ?: StreamPrefs.DEFAULT_SELECTION).copy(width = opening.width, height = opening.height)
        else remembered
        return start(context, selection, remote = true, fps = opening?.fps, cameraOff = opening?.cameraOff == true, owner = owner,
            codec = opening?.codec, overdrive = opening?.overdrive == true)
    }
}

// A computer's start with the app out of sight and no notification to show the camera is on is refused, since nothing
// would tell the owner. The desktop words start_refused as "bring Telescope to the front".
object RemoteStartPolicy {
    const val REFUSED = "start_refused"

    // A channel not made yet (null) will be made on the start, and below API 26 there are none
    fun channelShown(importance: Int?): Boolean = importance == null || importance != NotificationManagerCompat.IMPORTANCE_NONE

    fun allowed(foreground: Boolean, notificationsShown: Boolean): Boolean = foreground || notificationsShown
}

// What a computer's start asks for, so a size that just failed (too much for the encoder) isn't what opens again.
// Each part is optional: an older computer sends none of them, and the phone then opens as it last did.
// codec is the one the computer is going to read (h264 or mjpeg), so the camera opens once with it instead of again when its
// video request arrives; an older phone ignores it and an older computer sends none.
data class StreamOpening(val width: Int?, val height: Int?, val fps: Int?, val cameraOff: Boolean = false, val codec: String? = null,
                         val overdrive: Boolean = false) {
    companion object {
        private const val MAX_SIDE = 16_384

        fun from(params: Map<String, String>): StreamOpening? {
            val w = params["width"]?.toIntOrNull()?.takeIf { it in 1..MAX_SIDE }
            val h = params["height"]?.toIntOrNull()?.takeIf { it in 1..MAX_SIDE }
            val fps = params["fps"]?.toIntOrNull()?.takeIf { it > 0 }?.coerceAtMost(120)
            val sized = w != null && h != null
            val cameraOff = params["camera"] == "off"
            val codec = params["codec"]?.takeIf { it == H264Stream.CODEC_H264 || it == H264Stream.CODEC_MJPEG }
            val overdrive = params["overdrive"] == "1"
            if (!sized && fps == null && !cameraOff && codec == null && !overdrive) return null
            return StreamOpening(if (sized) w else null, if (sized) h else null, fps, cameraOff, codec, overdrive)
        }
    }
}
