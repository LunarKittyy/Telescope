package com.telescope

import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.os.IBinder
import androidx.core.app.NotificationCompat
import androidx.core.app.ServiceCompat
import androidx.core.content.ContextCompat

// Runs while the USB cable link is up (AccessoryLink). With nothing on screen and no service, Android 14+ freezes the app after
// a few seconds, the link's threads stop answering and the computer takes the link for dead. It does nothing else.
class AccessoryService : Service() {

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onCreate() {
        super.onCreate()
        RecentRuns.recordCrashes(this)
        val ch = NotificationChannel(CHANNEL_ID, getString(R.string.notif_channel_usb), NotificationManager.IMPORTANCE_LOW)
        (getSystemService(NOTIFICATION_SERVICE) as NotificationManager).createNotificationChannel(ch)
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        if (intent?.action == ACTION_FILES) {
            // From the notification, with the service already in the foreground
            AccessoryLink.release()
            return START_NOT_STICKY
        }
        val open = PendingIntent.getActivity(this, 0, Intent(this, MainActivity::class.java), PendingIntent.FLAG_IMMUTABLE)
        val files = PendingIntent.getService(this, 1, Intent(this, AccessoryService::class.java).setAction(ACTION_FILES), PendingIntent.FLAG_IMMUTABLE)
        val notification = NotificationCompat.Builder(this, CHANNEL_ID)
            .setContentTitle("Telescope")
            .setContentText(getString(R.string.notif_usb_link))
            .setSmallIcon(R.drawable.ic_notification)
            .setColor(lookColor(R.attr.tsAccent))
            .setContentIntent(open)
            .setOngoing(true)
            .addAction(0, getString(R.string.notif_usb_files), files)
            .build()
        try {
            // Must come first: Android stops an app whose foreground service doesn't promote itself in time
            ServiceCompat.startForeground(this, NOTIF_ID, notification, ServiceInfo.FOREGROUND_SERVICE_TYPE_CONNECTED_DEVICE)
        } catch (e: Exception) {
            android.util.Log.w(TAG, "Could not stay in the foreground for the USB link", e)
            starts.arrived()
            stopSelf(startId)
            return START_NOT_STICKY
        }
        starts.arrived()
        // The link can have ended while this was starting, when stopping it would have crashed the app. With a later start
        // still on its way, stopSelf(startId) leaves the service for that one
        if (!AccessoryLink.linked) stopSelf(startId)
        return START_NOT_STICKY
    }

    companion object {
        private const val TAG = "AccessoryService"
        private const val CHANNEL_ID = "telescope_usb"
        private const val ACTION_FILES = "com.telescope.USB_FOR_FILES"
        private const val NOTIF_ID = 3  // 1 is the stream's, 2 waiting's

        private val starts = ForegroundStarts()

        // Refused from the background; the link then lasts as long as something else keeps the app running
        fun start(context: Context) {
            try {
                starts.start { ContextCompat.startForegroundService(context, Intent(context, AccessoryService::class.java)) }
            } catch (e: Exception) {
                android.util.Log.w(TAG, "Could not start the USB link service", e)
            }
        }

        fun stop(context: Context) = starts.stop { context.stopService(Intent(context, AccessoryService::class.java)) }
    }
}
