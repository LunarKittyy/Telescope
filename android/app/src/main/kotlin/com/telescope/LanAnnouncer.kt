package com.telescope

import android.content.Context
import android.net.nsd.NsdManager
import android.net.nsd.NsdServiceInfo

// Announces the session port on the LAN (mDNS/DNS-SD via NsdManager) so the desktop can find this
// phone's current address after the router hands it a new IP. The TXT "id" is the phone id the
// desktop paired with; the address alone proves nothing, the desktop still authenticates on connect.
class LanAnnouncer(private val context: Context) {
    private var listener: NsdManager.RegistrationListener? = null

    @Synchronized
    fun start(port: Int) {
        if (listener != null) return
        // Local only means "keep this phone off the network", which includes not advertising it.
        if (StreamPrefs.localOnly(context)) return
        val nsd = context.getSystemService(Context.NSD_SERVICE) as? NsdManager ?: return
        val info = NsdServiceInfo().apply {
            serviceName = LanAnnouncer.serviceName(PairedComputers.phoneName(context))
            serviceType = SERVICE_TYPE
            setPort(port)
            setAttribute("id", PairedComputers.phoneId(context))
        }
        val l = object : NsdManager.RegistrationListener {
            override fun onServiceRegistered(info: NsdServiceInfo) { announced = true }
            override fun onRegistrationFailed(info: NsdServiceInfo, code: Int) {
                android.util.Log.w(TAG, "NSD registration failed: $code")
                forget(this)  // so the next start() tries again instead of thinking it's announced
            }
            override fun onServiceUnregistered(info: NsdServiceInfo) {}
            override fun onUnregistrationFailed(info: NsdServiceInfo, code: Int) {}
        }
        try {
            nsd.registerService(info, NsdManager.PROTOCOL_DNS_SD, l)
            listener = l
        } catch (e: Exception) {
            android.util.Log.w(TAG, "NSD registration threw", e)
        }
    }

    // Announced, or meant not to be
    val settled: Boolean get() = announced || StreamPrefs.localOnly(context)
    @Volatile private var announced = false

    @Synchronized
    private fun forget(l: NsdManager.RegistrationListener) {
        if (listener === l) { listener = null; announced = false }
    }

    @Synchronized
    fun stop() {
        val l = listener ?: return
        listener = null
        announced = false
        val nsd = context.getSystemService(Context.NSD_SERVICE) as? NsdManager ?: return
        try { nsd.unregisterService(l) } catch (_: Exception) {}
    }

    companion object {
        const val SERVICE_TYPE = "_telescope._tcp"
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
