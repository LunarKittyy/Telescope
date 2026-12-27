package com.telescope

import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test
import java.net.DatagramSocket
import java.net.InetAddress
import java.net.InetSocketAddress
import java.net.ServerSocket
import java.net.Socket
import java.util.concurrent.CopyOnWriteArrayList

class UdpNetworkTest {
    private fun ip(text: String) = InetAddress.getByName(text)

    private fun picked(peer: String, own: String?, vararg networks: Triple<String, String, Int>): String? {
        var bound: String? = null
        val network = UdpNetwork { networks.map { (name, address, prefix) -> UdpNetwork.Way(listOf(ip(address) to prefix)) { bound = name } } }
        DatagramSocket().use { network.bind(it, ip(peer), own?.let(::ip)) }
        return bound
    }

    @Test
    fun `datagrams go out on the computer's network, whichever one Android prefers`() {
        val mobile = Triple("mobile", "10.20.30.40", 30)
        val wifi = Triple("wifi", "192.168.1.50", 24)
        val vpn = Triple("vpn", "100.90.1.2", 32)
        assertEquals("wifi", picked("192.168.1.7", "192.168.1.50", mobile, vpn, wifi))
        assertEquals("vpn", picked("100.90.7.7", "100.90.1.2", mobile, wifi, vpn))
        assertEquals("wifi", picked("192.168.1.7", "192.168.1.33", mobile, wifi), "another address on the same Wi-Fi")
        assertEquals(null, picked("192.168.43.9", "192.168.43.1", mobile, vpn), "the phone's own hotspot")
        assertEquals(null, picked("192.168.1.7", "192.168.1.50", mobile), "the Wi-Fi is gone")
    }

    // Android gives a Wi-Fi that went and came back a new network, and what was sent on the old one never arrives
    @Test
    fun `a stream's datagrams go back to a Wi-Fi that returns with the same address`() {
        val here = InetAddress.getLoopbackAddress()
        val bound = CopyOnWriteArrayList<Pair<String, Int>>()
        var wifi = "first"
        val network = UdpNetwork { listOf(UdpNetwork.Way(listOf(here to 8)) { bound += wifi to it.localPort }) }
        ServerSocket(0, 1, here).use { listener -> DatagramSocket(0, here).use { desktop -> Socket(here, listener.localPort).use {
            desktop.soTimeout = 2000
            val client = UdpVideoClient(listener.accept(), InetSocketAddress(here, desktop.localPort), network = network) {}
            val hello = client.hello()
            val port = Regex("\"port\":(\\d+)").find(hello)!!.groupValues[1].toInt()
            val key = java.util.Base64.getDecoder().decode(Regex("\"key\":\"([^\"]+)\"").find(hello)!!.groupValues[1])
            assertTrue("first" to port in bound)
            val runner = Thread { client.run() }.apply { start() }
            try {
                // Heard from once, then quiet as when the Wi-Fi goes
                val sealed = UdpSeal(key, UdpWire.TO_PHONE).seal(byteArrayOf(UdpWire.HELLO))
                desktop.send(java.net.DatagramPacket(sealed, sealed.size, here, port))
                wifi = "second"
                val until = System.nanoTime() + 3_000_000_000
                while ("second" to port !in bound && System.nanoTime() < until) Thread.sleep(10)
                assertTrue("second" to port in bound, "$bound")
            } finally { client.close(); runner.join(2000) }
        } } }
    }
}
