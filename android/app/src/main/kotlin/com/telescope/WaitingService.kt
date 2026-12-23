package com.telescope

import android.Manifest
import android.annotation.SuppressLint
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.os.IBinder
import androidx.core.app.NotificationCompat
import androidx.core.content.ContextCompat

// "Wait for my computer": keeps the session port up while the screen is off or the app is closed, so a paired computer
// can still start the camera. Android 14+ only lets a camera or microphone foreground service start while the app is on
// screen, so this one takes those types then and the stream runs under it (StreamLauncher starts CameraStreamService as
// a plain service). It never opens the camera or mic itself and holds no wake lock. Opt-in and off by default, and only
// ever started while MainActivity is visible, never from the background or at boot. Not sticky: if Android kills it, it
// comes back the next time the app is opened. After a restart or an update a notification asks for that (WaitAgainReceiver).
class WaitingService : Service() {

    private var holdsEndpoint = false

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onCreate() {
        super.onCreate()
        RecentRuns.recordCrashes(this)
        KeptPhotos.tidy(this)
        createChannel(this)
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        if (intent?.action == ACTION_STOP) {
            // "Stop waiting" on the notification: the same as switching it off in the app.
            StreamPrefs.setWaitForComputer(this, false)
            stopSelf(startId)
            return START_NOT_STICKY
        }
        try {
            // Must come first: Android stops an app whose foreground service doesn't promote itself in time.
            startForegroundCompat()
        } catch (e: Exception) {
            android.util.Log.w(TAG, "Could not start waiting in the foreground", e)
            covering = false
            starts.arrived()
            stopSelf(startId)
            return START_NOT_STICKY
        }
        starts.arrived()
        // Switched off again while this was starting
        if (!StreamPrefs.waitForComputer(this)) {
            stopSelf(startId)
            return START_NOT_STICKY
        }
        if (!holdsEndpoint) {
            SessionEndpoint.acquire(this, SessionEndpoint.OWNER_WAITING)
            holdsEndpoint = true
        }
        return START_NOT_STICKY
    }

    override fun onDestroy() {
        covering = false
        hasMic = false
        // A stream running under this service loses its camera access with it.
        CameraStreamService.instance?.onCoverLost()
        if (holdsEndpoint) {
            SessionEndpoint.release(SessionEndpoint.OWNER_WAITING)
            holdsEndpoint = false
        }
        super.onDestroy()
    }

    private fun startForegroundCompat() {
        val withMic = AudioStreamer.permitted(this)
        // Opening or switching lens counts too; it only gets another update when a new stream starts
        val state = CameraStreamService.instance?.state
        val live = state != null && state != StreamState.Idle && state != StreamState.Failed && state != StreamState.Stopping
        val n = buildNotification(this, streaming = live)
        hasMic = Foreground.promote(this, NOTIF_ID, n, withMic)
        covering = true
    }

    companion object {
        private const val TAG = "WaitingService"
        const val CHANNEL_ID = "telescope_waiting"
        private const val NOTIF_ID = 2  // CameraStreamService uses 1; both can show at once
        private const val ACTION_STOP = "com.telescope.action.STOP_WAITING"

        private val starts = ForegroundStarts()

        // True while this runs in the foreground with the camera type: a stream can then run under it.
        @Volatile
        var covering = false
            private set

        // Whether that includes the microphone type.
        @Volatile
        var hasMic = false
            private set

        private fun createChannel(context: Context): NotificationManager {
            val ch = NotificationChannel(CHANNEL_ID, context.getString(R.string.notif_channel_waiting), NotificationManager.IMPORTANCE_LOW)
                .apply { description = context.getString(R.string.notif_channel_waiting_desc) }
            return (context.getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager).apply { createNotificationChannel(ch) }
        }

        // The real notification takes this one's place once the tap has opened the app
        fun askToWaitAgain(context: Context) {
            val open = PendingIntent.getActivity(context, 0, Intent(context, MainActivity::class.java), PendingIntent.FLAG_IMMUTABLE)
            createChannel(context).notify(NOTIF_ID, NotificationCompat.Builder(context, CHANNEL_ID)
                .setContentTitle("Telescope")
                .setContentText(context.getString(R.string.notif_wait_again))
                .setSmallIcon(R.drawable.ic_notification)
                .setColor(context.lookColor(R.attr.tsAccent))
                .setContentIntent(open)
                .setAutoCancel(true)
                .build())
        }

        private fun buildNotification(context: Context, streaming: Boolean, cameraOff: Boolean = false, micOn: Boolean = true): android.app.Notification {
            val open = PendingIntent.getActivity(context, 0,
                Intent(context, MainActivity::class.java), PendingIntent.FLAG_IMMUTABLE)
            val stop = PendingIntent.getService(context, 0,
                Intent(context, WaitingService::class.java).setAction(ACTION_STOP), PendingIntent.FLAG_IMMUTABLE)
            val builder = NotificationCompat.Builder(context, CHANNEL_ID)
                .setContentTitle("Telescope")
                .setContentText(if (streaming) CameraStreamService.streamingText(context, cameraOff, micOn)
                    else context.getString(R.string.notif_waiting))
                .setSmallIcon(R.drawable.ic_notification)
                .setColor(context.lookColor(R.attr.tsAccent))
                .setContentIntent(open)
                .addAction(0, context.getString(R.string.notif_stop_waiting), stop)
                .setOngoing(true)
            // Only a running stream is a Live Update; waiting on its own is just a quiet notification
            return (if (streaming) CameraStreamService.asLiveUpdate(context, builder) else builder).build()
        }

        // A stream under this service shows here instead of its own notification. Only a notify: calling
        // startForeground again from the background would be refused. Without the notification permission the
        // foreground notification is hidden anyway, so a refused notify changes nothing.
        @SuppressLint("MissingPermission")
        fun showStreaming(context: Context, streaming: Boolean, cameraOff: Boolean = false, micOn: Boolean = true) {
            if (!covering) return
            (context.getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager)
                .notify(NOTIF_ID, buildNotification(context, streaming, cameraOff, micOn))
        }

        // Only from a visible activity: starting a foreground service from the background is refused. Not without the
        // camera: Android 14+ refuses the camera type then, and a foreground service that never promotes ends the app.
        fun start(context: Context) {
            if (ContextCompat.checkSelfPermission(context, Manifest.permission.CAMERA) != PackageManager.PERMISSION_GRANTED) return
            try {
                starts.start { ContextCompat.startForegroundService(context, Intent(context, WaitingService::class.java)) }
            } catch (e: Exception) {
                android.util.Log.w(TAG, "Could not start waiting", e)
            }
        }

        fun stop(context: Context) = starts.stop { context.stopService(Intent(context, WaitingService::class.java)) }
    }
}

// Android lets the app start waiting only while it's on screen, never by itself after a restart or an update
class WaitAgainReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        val ended = intent.action == Intent.ACTION_BOOT_COMPLETED || intent.action == Intent.ACTION_MY_PACKAGE_REPLACED
        // Android can send this long after the phone started, with the app opened and waiting already
        if (ended && !WaitingService.covering && StreamPrefs.waitForComputer(context)) WaitingService.askToWaitAgain(context)
    }
}
