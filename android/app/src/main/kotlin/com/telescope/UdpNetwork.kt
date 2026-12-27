package com.telescope

import android.content.Context
import android.net.ConnectivityManager
import java.net.DatagramSocket
import java.net.InetAddress

// Sends a stream's datagrams over the network its computer is on. Left alone they take Android's default one, which is mobile data while the
// Wi-Fi has no internet, and never arrive
class UdpNetwork(private val networks: () -> List<Way>) {
    // One of the phone's networks: its addresses there with their prefix lengths
    class Way(val addresses: List<Pair<InetAddress, Int>>, val bind: (DatagramSocket) -> Unit)

    // own: the phone's address on the connection the computer opened. That one's network, or the one the computer is on once it's gone; on none
    // of them (the phone's own hotspot) the socket stays as it is
    fun bind(socket: DatagramSocket, peer: InetAddress, own: InetAddress?) {
        try {
            val ways = networks()
            val way = ways.firstOrNull { way -> way.addresses.any { it.first == own } }
                ?: ways.firstOrNull { way -> way.addresses.any { (address, prefix) -> sameNet(address, peer, prefix) } }
            way?.bind?.invoke(socket)
        } catch (_: Exception) {}  // an always-on VPN doesn't let an app pick
    }

    companion object {
        fun of(context: Context) = UdpNetwork {
            val cm = context.getSystemService(ConnectivityManager::class.java)
            @Suppress("DEPRECATION")  // no other way to list them
            cm?.allNetworks.orEmpty().map { network ->
                Way(cm?.getLinkProperties(network)?.linkAddresses.orEmpty().map { it.address to it.prefixLength }) { network.bindSocket(it) }
            }
        }

        fun sameNet(a: InetAddress, b: InetAddress, prefix: Int): Boolean {
            val (x, y) = a.address to b.address
            return x.size == y.size && prefix > 0 && (0 until minOf(prefix, x.size * 8)).all { bit ->
                (x[bit / 8].toInt() xor y[bit / 8].toInt()) ushr (7 - bit % 8) and 1 == 0
            }
        }
    }
}
