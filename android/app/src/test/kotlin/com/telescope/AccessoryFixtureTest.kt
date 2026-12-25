package com.telescope

import java.io.ByteArrayOutputStream
import java.io.File
import java.io.PipedInputStream
import java.io.PipedOutputStream
import java.nio.ByteBuffer
import java.nio.ByteOrder
import kotlin.concurrent.thread
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.int
import kotlinx.serialization.json.jsonArray
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import org.junit.jupiter.api.Assertions.assertArrayEquals
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test

// docs/accessory.json is also read by the desktop's aoa module
class AccessoryFixtureTest {
    private val fixture = Json.parseToJsonElement(File("../../docs/accessory.json").readText()).jsonObject

    private fun text(name: String) = fixture.getValue(name).jsonPrimitive.content

    private fun frame(name: String) = fixture.getValue("frames").jsonArray.map { it.jsonObject }.first { it.getValue("name").jsonPrimitive.content == name }

    private fun bytes(name: String) = frame(name).getValue("bytes").jsonPrimitive.content.chunked(2).map { it.toInt(16).toByte() }.toByteArray()

    @Test
    fun `the names are the shared ones, in the filter the system reads too`() {
        for ((build, model, filter) in listOf(Triple("release", text("model"), "main"), Triple("dev", text("dev_model"), "dev"))) {
            assertTrue(AccessoryLink.ours(text("manufacturer"), model, text("version"), build))
            val xml = File("src/$filter/res/xml/accessory_filter.xml").readText()
            assertTrue(xml.contains("manufacturer=\"${text("manufacturer")}\" model=\"$model\" version=\"${text("version")}\""), filter)
        }
        assertTrue(AccessoryLink.wantsPairing(text("pair_description")))
    }

    @Test
    fun `sizes and frame kinds are the shared ones`() {
        assertEquals(fixture.getValue("batch").jsonPrimitive.int, AccessorySession.BATCH)
        assertEquals(fixture.getValue("header").jsonPrimitive.int, AccessorySession.HEADER)
        val kinds = with(AccessorySession) {
            mapOf("ping" to PING, "pong" to PONG, "open" to OPEN, "data" to DATA, "close" to CLOSE, "reset" to RESET, "release" to RELEASE)
        }
        kinds.forEach { (name, kind) -> assertEquals(frame(name).getValue("kind").jsonPrimitive.int, kind, name) }
    }

    @Test
    fun `the shared ping is answered with the shared pong, and a full frame comes back whole`() {
        val full = ByteBuffer.allocate(AccessorySession.BATCH).order(ByteOrder.LITTLE_ENDIAN)
            .put(AccessorySession.MAGIC.toByte()).put(AccessorySession.PING.toByte()).putShort(0).putInt(AccessorySession.MAX_PAYLOAD).array()
        for ((sent, answered) in listOf(bytes("ping") to bytes("pong"), full to full.copyOf().also { it[1] = AccessorySession.PONG.toByte() })) {
            val toPhone = PipedOutputStream()
            val phoneIn = PipedInputStream(toPhone, 1 shl 16)
            val fromPhone = ByteArrayOutputStream()
            val session = AccessorySession(phoneIn, fromPhone, emptySet())
            val running = thread(isDaemon = true) { session.run() }
            toPhone.write(sent)
            toPhone.close()
            running.join(5_000)
            assertArrayEquals(answered, fromPhone.toByteArray())
        }
    }
}
