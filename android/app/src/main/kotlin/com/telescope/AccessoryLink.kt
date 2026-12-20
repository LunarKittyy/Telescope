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

    @Volatile
    private var descriptor: ParcelFileDescriptor? = null
    val linked get() = descriptor != null
    private var receiver: BroadcastReceiver? = null
    @Volatile
    private var session: AccessorySession? = null
    private var appContext: Context? = null
    private val question = Question()
    private var answer: BroadcastReceiver? = null
    private var unplugged: BroadcastReceiver? = null

    // Whether the person moved the phone out of accessory mode by hand, as opposed to the cable being pulled or the computer ending the link
    class Cable {
        @get:Synchronized var byHand = false
            private set
        private var out = false
        private var told = false
        private var armed = false

        @Synchronized
        fun linkStarted() {
            out = false
            told = false
            armed = true
        }

        // The computer said it ended the link itself (and is about to reset the phone)
        @Synchronized
        fun computerEnded() {
            told = true
        }

        // Accessory mode ended. With the cable still in and the computer silent about it, the person changed the USB mode
        @Synchronized
        fun accessoryGone() {
            if (!armed) return
            armed = false
            if (!out && !told) byHand = true
        }

        // The cable was pulled (the order of this and accessoryGone isn't fixed)
        @Synchronized
        fun unplugged() {
            out = true
            byHand = false
        }
    }

    val cable = Cable()
    private var watching: BroadcastReceiver? = null

    private fun watchCable(app: Context) {
        if (watching != null) return
        val r = object : BroadcastReceiver() {
            override fun onReceive(c: Context, i: Intent) {
                Log.i(TAG, "cable event ${i.action} connected=${i.getBooleanExtra("connected", true)} accessory=${i.getBooleanExtra("accessory", false)}")
                when (i.action) {
                    UsbManager.ACTION_USB_ACCESSORY_DETACHED -> cable.accessoryGone()
                    Intent.ACTION_POWER_DISCONNECTED -> cable.unplugged()
                }
            }
        }
        watching = r
        val filter = IntentFilter().apply {
            addAction(UsbManager.ACTION_USB_ACCESSORY_DETACHED)
            addAction(Intent.ACTION_POWER_DISCONNECTED)
            addAction("android.hardware.usb.action.USB_STATE")
        }
        ContextCompat.registerReceiver(app, r, filter, ContextCompat.RECEIVER_NOT_EXPORTED)
    }

    private const val ACTION_PERMISSION = "com.telescope.ACCESSORY_PERMISSION"

    // What the desktop calls the link while pairing (rust/crates/link/src/aoa/mod.rs), as in "Open Telescope to handle ...?"
    const val PAIRING = "pairing with a computer"

    enum class Reopen { NOTHING, ATTACH, ASK }

    // The permission question for the accessory plugged in now. A no holds until that one is unplugged, not for the next
    class Question {
        private var open = false
        private var refused = false
        val asked get() = open || refused

        fun put() {
            open = true
        }

        fun answered(granted: Boolean) {
            open = false
            refused = !granted
        }

        fun unplugged() {
            open = false
            refused = false
        }
    }

    // What to do about an accessory found when the app is opened by hand with the cable in
    fun reopen(inMode: Boolean, linked: Boolean, ours: Boolean, permitted: Boolean, asked: Boolean): Reopen = when {
        !inMode || linked || !ours -> Reopen.NOTHING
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
            forget(app)
            return
        }
        val ours = ours(found.manufacturer, found.model, found.version, BuildConfig.BUILD_TYPE)
        when (reopen(inAccessoryMode(app), descriptor != null, ours, usb.hasPermission(found), question.asked)) {
            Reopen.NOTHING -> {}
            Reopen.ATTACH -> attach(app, found)
            Reopen.ASK -> ask(app, usb, found)
        }
    }

    // Android can go on listing an accessory after the phone has left accessory mode, and opening that one blocks the next switch
    private fun inAccessoryMode(app: Context): Boolean {
        val state = ContextCompat.registerReceiver(app, null, IntentFilter("android.hardware.usb.action.USB_STATE"), ContextCompat.RECEIVER_NOT_EXPORTED)
        return state?.getBooleanExtra("accessory", false) ?: true
    }

    // The accessory asked about is gone, and what was said about it with it
    @Synchronized
    private fun forget(app: Context) {
        for (registered in listOfNotNull(answer, unplugged)) runCatching { app.unregisterReceiver(registered) }
        answer = null
        unplugged = null
        question.unplugged()
    }

    private fun ask(app: Context, usb: UsbManager, accessory: UsbAccessory) {
        forget(app)
        question.put()
        val gone = object : BroadcastReceiver() {
            override fun onReceive(c: Context, i: Intent) = forget(app)
        }
        unplugged = gone
        ContextCompat.registerReceiver(app, gone, IntentFilter(UsbManager.ACTION_USB_ACCESSORY_DETACHED), ContextCompat.RECEIVER_NOT_EXPORTED)
        val answer = object : BroadcastReceiver() {
            override fun onReceive(c: Context, i: Intent) {
                runCatching { app.unregisterReceiver(this) }
                val granted = i.getBooleanExtra(UsbManager.EXTRA_PERMISSION_GRANTED, false)
                question.answered(granted)
                // The computer can have taken the phone out of accessory mode while the question was up
                if (granted && inAccessoryMode(app)) attach(app, accessory)
            }
        }
        this@AccessoryLink.answer = answer
        ContextCompat.registerReceiver(app, answer, IntentFilter(ACTION_PERMISSION), ContextCompat.RECEIVER_NOT_EXPORTED)
        // The system fills in the answer, so the intent has to be mutable
        val flags = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) PendingIntent.FLAG_MUTABLE else 0
        usb.requestPermission(accessory, PendingIntent.getBroadcast(app, 0, Intent(ACTION_PERMISSION).setPackage(app.packageName), flags))
    }

    // The computer names the link this way when a person there picked this phone to pair it. The question shows on the main screen
    fun wantsPairing(description: String?): Boolean = description == PAIRING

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
        forget(app)
        close()
        val fd = usb.openAccessory(found)
        if (fd == null) {
            Log.w(TAG, "openAccessory gave nothing")
            return
        }
        descriptor = fd
        watchCable(app)
        cable.linkStarted()
        SessionEndpoint.acquire(app, SessionEndpoint.OWNER_ACCESSORY)
        AccessoryService.start(app)
        val detached = object : BroadcastReceiver() {
            override fun onReceive(c: Context, i: Intent) {
                if (i.action == UsbManager.ACTION_USB_ACCESSORY_DETACHED) closeIf(fd)
            }
        }
        receiver = detached
        ContextCompat.registerReceiver(app, detached, IntentFilter(UsbManager.ACTION_USB_ACCESSORY_DETACHED), ContextCompat.RECEIVER_NOT_EXPORTED)
        thread(name = "accessory-link", isDaemon = true) {
            try {
                val input = FileInputStream(fd.fileDescriptor)
                val output = FileOutputStream(fd.fileDescriptor)
                val s = AccessorySession(input, output, AccessorySession.ports(), onSilent = { closeIf(fd) },
                    releaseAtStart = cable.byHand && !wantsPairing(found.description), onBye = cable::computerEnded)
                session = s
                s.run()
            } catch (e: Exception) {
                Log.i(TAG, "link ended: $e")
            }
            closeIf(fd)
        }
        Log.i(TAG, "linked")
    }

    // The person wants the cable for files: the computer is told, and it gives the phone back to its usual USB mode
    fun release() {
        val s = session ?: return
        s.release()
        // The computer ends the link when it has heard; if it never does the cable going quiet ends it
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
        session = null
        runCatching { fd.close() }
        receiver?.let { r -> runCatching { appContext?.unregisterReceiver(r) } }
        receiver = null
        SessionEndpoint.release(SessionEndpoint.OWNER_ACCESSORY)
        appContext?.let(AccessoryService::stop)
    }

}
