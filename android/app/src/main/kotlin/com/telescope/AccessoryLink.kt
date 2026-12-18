package com.telescope

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.hardware.usb.UsbAccessory
import android.hardware.usb.UsbManager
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
