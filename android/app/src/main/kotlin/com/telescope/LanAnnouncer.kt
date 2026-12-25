package com.telescope

import android.content.Context
import android.net.nsd.NsdManager
import android.net.nsd.NsdServiceInfo

// Announces the session port on the LAN (mDNS/DNS-SD via NsdManager) so the desktop can find this
// phone's current address after the router hands it a new IP. The TXT "id" is the phone id the
// desktop paired with; the address alone proves nothing, the desktop still authenticates on connect.
class LanAnnouncer(private val context: Context, onDropped: () -> Unit = {}) {
    private val announcement = Announcement<NsdManager.RegistrationListener>(onDropped)

    @Synchronized
    fun start(port: Int) {
        if (announcement.asked) return
        // Local only means "keep this phone off the network", which includes not advertising it.
        if (StreamPrefs.localOnly(context)) return
        val nsd = context.getSystemService(Context.NSD_SERVICE) as? NsdManager ?: return
        val info = NsdServiceInfo().apply {
            serviceName = LanAnnouncer.serviceName(PairedComputers.phoneName(context))
            serviceType = SERVICE_TYPE
            setPort(port)
            setAttribute(TXT_ID, PairedComputers.phoneId(context))
        }
        val l = object : NsdManager.RegistrationListener {
            override fun onServiceRegistered(info: NsdServiceInfo) = announcement.made(this)
            override fun onRegistrationFailed(info: NsdServiceInfo, code: Int) {
                android.util.Log.w(TAG, "NSD registration failed: $code")
                announcement.refused(this)
            }
            override fun onServiceUnregistered(info: NsdServiceInfo) = announcement.dropped(this)
            override fun onUnregistrationFailed(info: NsdServiceInfo, code: Int) {}
        }
        announcement.ask(l)  // before Android is: its answer comes on another thread
        try {
            nsd.registerService(info, NsdManager.PROTOCOL_DNS_SD, l)
        } catch (e: Exception) {
            announcement.refused(l)
            android.util.Log.w(TAG, "NSD registration threw", e)
        }
    }

    // Announced, or meant not to be
    val settled: Boolean get() = announcement.up || StreamPrefs.localOnly(context)

    @Synchronized
    fun stop() {
        val l = announcement.stop() ?: return
        val nsd = context.getSystemService(Context.NSD_SERVICE) as? NsdManager ?: return
        try { nsd.unregisterService(l) } catch (_: Exception) {}
    }

    companion object {
        const val SERVICE_TYPE = "_telescope._tcp"
        const val TXT_ID = "id"
        private const val TAG = "LanAnnouncer"
        private const val MAX_NAME_BYTES = 63  // one DNS label; Android 13 and older refuse a longer name outright

        // The desktop goes by the TXT id, so a long phone name is only cut, never refused
        fun serviceName(phoneName: String): String {
            val full = "Telescope $phoneName"
            var bytes = 0
            var end = 0
            while (end < full.length) {
                val next = full.offsetByCodePoints(end, 1)
                val size = full.substring(end, next).toByteArray(Charsets.UTF_8).size
                if (bytes + size > MAX_NAME_BYTES) break
                bytes += size
                end = next
            }
            return full.substring(0, end).trimEnd()
        }
    }
}

// Whether the phone is announced, by the listener Android was asked with: one from before has no say any more
class Announcement<L : Any>(private val onDropped: () -> Unit) {
    private var listener: L? = null
    @Volatile var up = false
        private set

    val asked: Boolean @Synchronized get() = listener != null

    @Synchronized
    fun ask(l: L) { listener = l; up = false }

    @Synchronized
    fun made(l: L) { if (listener === l) up = true }

    // Android said no: the endpoint's next look asks again
    @Synchronized
    fun refused(l: L) { if (listener === l) stop() }

    // Android took it back without being asked to
    fun dropped(l: L) {
        synchronized(this) { if (listener !== l) return; stop() }
        onDropped()
    }

    // The listener to take back, null when nothing was asked
    @Synchronized
    fun stop(): L? = listener.also { listener = null; up = false }
}
