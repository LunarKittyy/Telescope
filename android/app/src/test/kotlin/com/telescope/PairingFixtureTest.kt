package com.telescope

import java.io.File
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.int
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Test

// docs/pairing.json is also read by the desktop's pairing.rs and session_client.rs
class PairingFixtureTest {
    private val fixture = Json.parseToJsonElement(File("../../docs/pairing.json").readText()).jsonObject

    private fun number(name: String) = fixture.getValue(name).jsonPrimitive.int

    @Test
    fun `versions, ports and the announced name are the shared ones`() {
        assertEquals(number("pairing_protocol"), PAIRING_PROTOCOL_VERSION)
        assertEquals(number("session_protocol"), SessionServer.PROTOCOL_VERSION)
        assertEquals(number("session_port"), SessionServer.DEFAULT_PORT)
        assertEquals(listOf(number("old_pairing_port"), number("old_session_port")), SessionServer.OLD_PORTS)
        val mdns = fixture.getValue("mdns").jsonObject
        assertEquals(mdns.getValue("service").jsonPrimitive.content, LanAnnouncer.SERVICE_TYPE)
        assertEquals(mdns.getValue("id_key").jsonPrimitive.content, LanAnnouncer.TXT_ID)
    }

    @Test
    fun `the desktop's offer reads, and one without a pairing port counts as an older computer`() {
        val offer = fixture.getValue("offer").jsonObject
        val parsed = (parsePairingOffer(offer.toString()) as PairingParse.Ok).offer
        assertEquals(number("pairing_port"), parsed.connectPort)
        assertEquals(listOf(PairingKind.LAN, PairingKind.TAILSCALE), parsed.candidates.map { it.kind })
        assertEquals(listOf("pc-1", "Desk", "token-1", "nonce-1"), listOf(parsed.computerId, parsed.computerName, parsed.token, parsed.nonce))
        val older = (parsePairingOffer(kotlinx.serialization.json.JsonObject(offer - "pairing_port").toString()) as PairingParse.Ok).offer
        assertEquals(true, older.fromOlderComputer)
    }

    @Test
    fun `the hello answer is the shared one`() {
        val hello = Hello(SessionServer.PROTOCOL_VERSION, "phone-1", "Phone", "5.4.1", 60, presence = 1, accessory = 1, accessoryPairing = true)
        assertEquals(fixture.getValue("hello"), Json.encodeToJsonElement(Hello.serializer(), hello))
    }
}
