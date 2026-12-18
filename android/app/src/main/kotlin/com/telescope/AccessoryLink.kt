package com.telescope

import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.hardware.usb.UsbAccessory
import android.hardware.usb.UsbManager
import android.os.Build
import android.os.ParcelFileDescriptor
import android.util.Log
import androidx.core.content.ContextCompat
import java.io.FileInputStream
import java.io.FileOutputStream
import kotlin.concurrent.thread

// The USB cable link: while the computer has this phone in accessory mode, its session and stream ports are reachable over the cable
// without adb (AccessorySession). The link keeps the session server up for as long as the cable is in, and ends with the cable.
object AccessoryLink {
    private const val TAG = "AccessoryLink"

    private var descriptor: ParcelFileDescriptor? = null
    private var receiver: BroadcastReceiver? = null
    private var appContext: Context? = null
    private var asking = false
    private var refused = false

    private const val ACTION_PERMISSION = "com.telescope.ACCESSORY_PERMISSION"

    enum class Reopen { NOTHING, ATTACH, ASK }

    // What to do about an accessory found when the app is opened by hand with the cable in
    fun reopen(linked: Boolean, ours: Boolean, permitted: Boolean, asked: Boolean): Reopen = when {
        linked || !ours -> Reopen.NOTHING
        permitted -> Reopen.ATTACH
        asked -> Reopen.NOTHING
        else -> Reopen.ASK
    }

    // The names the desktop app gives the phone (res/xml/accessory_filter.xml of this build)
    fun ours(manufacturer: String?, model: String?, version: String?, buildType: String): Boolean =
        manufacturer == "Telescope" && model == (if (buildType == "dev") "TelescopeDev" else "Telescope") && version == "1"

    // The app was started the usual way. Only the accessory activity hears of a new accessory, so one still attached from before
    // (the app was closed or stopped since) is opened here, asking for permission if the system wants that again.
    @Synchronized
    fun resume(context: Context) {
        val app = context.applicationContext
        val usb = app.getSystemService(UsbManager::class.java) ?: return
        val found = usb.accessoryList?.firstOrNull()
        if (found == null) {
            refused = false
            return
        }
        val ours = ours(found.manufacturer, found.model, found.version, BuildConfig.BUILD_TYPE)
        when (reopen(descriptor != null, ours, usb.hasPermission(found), asking || refused)) {
            Reopen.NOTHING -> {}
            Reopen.ATTACH -> attach(app, found)
            Reopen.ASK -> ask(app, usb, found)
        }
    }

    private fun ask(app: Context, usb: UsbManager, accessory: UsbAccessory) {
        asking = true
        val answer = object : BroadcastReceiver() {
            override fun onReceive(c: Context, i: Intent) {
                runCatching { app.unregisterReceiver(this) }
                asking = false
                if (i.getBooleanExtra(UsbManager.EXTRA_PERMISSION_GRANTED, false)) attach(app, accessory) else refused = true
            }
        }
        ContextCompat.registerReceiver(app, answer, IntentFilter(ACTION_PERMISSION), ContextCompat.RECEIVER_NOT_EXPORTED)
        // The system fills in the answer, so the intent has to be mutable
        val flags = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) PendingIntent.FLAG_MUTABLE else 0
        usb.requestPermission(accessory, PendingIntent.getBroadcast(app, 0, Intent(ACTION_PERMISSION).setPackage(app.packageName), flags))
    }

    // The accessory attached, or the app was opened for it: a link already open is replaced, since the computer asked again
    @Synchronized
    fun attach(context: Context, accessory: UsbAccessory?) {
        val app = context.applicationContext
        appContext = app
        val usb = app.getSystemService(UsbManager::class.java) ?: return
        val found = accessory ?: usb.accessoryList?.firstOrNull() ?: return
        if (!usb.hasPermission(found)) {
            Log.i(TAG, "no permission for the accessory, not linking")
            return
        }
        close()
        val fd = usb.openAccessory(found)
        if (fd == null) {
            Log.w(TAG, "openAccessory gave nothing")
            return
        }
        descriptor = fd
        SessionEndpoint.acquire(app, SessionEndpoint.OWNER_ACCESSORY)
        val detached = object : BroadcastReceiver() {
            override fun onReceive(c: Context, i: Intent) {
                if (i.action == UsbManager.ACTION_USB_ACCESSORY_DETACHED) closeIf(fd)
            }
        }
        receiver = detached
        ContextCompat.registerReceiver(app, detached, IntentFilter(UsbManager.ACTION_USB_ACCESSORY_DETACHED), ContextCompat.RECEIVER_NOT_EXPORTED)
        thread(name = "accessory-link", isDaemon = true) {
            try {
                AccessorySession(FileInputStream(fd.fileDescriptor), FileOutputStream(fd.fileDescriptor), AccessorySession.ports()).run()
            } catch (e: Exception) {
                Log.i(TAG, "link ended: $e")
            }
            closeIf(fd)
        }
        Log.i(TAG, "linked")
    }

    @Synchronized
    private fun closeIf(fd: ParcelFileDescriptor) {
        if (descriptor !== fd) return
        close()
    }

    @Synchronized
    private fun close() {
        val fd = descriptor ?: return
        descriptor = null
        runCatching { fd.close() }
        receiver?.let { r -> runCatching { appContext?.unregisterReceiver(r) } }
        receiver = null
        SessionEndpoint.release(SessionEndpoint.OWNER_ACCESSORY)
    }

}
