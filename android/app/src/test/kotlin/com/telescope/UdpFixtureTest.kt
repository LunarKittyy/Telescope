package com.telescope

import java.io.File
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.boolean
import kotlinx.serialization.json.int
import kotlinx.serialization.json.jsonArray
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import kotlinx.serialization.json.long
import org.junit.jupiter.api.Assertions.assertArrayEquals
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Test

// docs/udp.json is also read by the desktop's udp.rs
class UdpFixtureTest {
    private val fixture = Json.parseToJsonElement(File("../../docs/udp.json").readText()).jsonObject

    private fun hex(s: String) = s.chunked(2).map { it.toInt(16).toByte() }.toByteArray()

    @Test
    fun `the desktop's report reads`() {
        val want = fixture.getValue("report").jsonObject
        fun n(name: String) = want.getValue(name).jsonPrimitive.long
        assertEquals(UdpReport(n("received"), n("highest"), n("video_bytes"), n("clock_ms"), n("frame").toInt(), n("since_ms").toInt(), n("gave_up").toInt()),
            UdpReport.parse(hex(want.getValue("bytes").jsonPrimitive.content)))
    }

    @Test
    fun `fragments go out as the desktop puts them together`() {
        assertEquals(fixture.getValue("max_payload").jsonPrimitive.int, UdpWire.MAX_PAYLOAD)
        assertEquals(fixture.getValue("header").jsonPrimitive.int, UdpWire.HEADER)
        val want = fixture.getValue("frame").jsonObject
        val data = ByteArray(want.getValue("first_length").jsonPrimitive.int) { want.getValue("first_byte").jsonPrimitive.int.toByte() } +
            hex(want.getValue("rest").jsonPrimitive.content)
        val frame = UdpFrame(want.getValue("seq").jsonPrimitive.int, data, want.getValue("key").jsonPrimitive.boolean)
        val headers = want.getValue("headers").jsonArray.map { it.jsonPrimitive.content }
        assertEquals(headers.size, frame.count)
        val out = ByteArray(UdpWire.HEADER + UdpWire.MAX_PAYLOAD)
        headers.forEachIndexed { i, header ->
            val length = UdpWire.writeFragment(frame, i, out)
            val from = i * UdpWire.MAX_PAYLOAD
            assertArrayEquals(hex(header) + data.copyOfRange(from, minOf(data.size, from + UdpWire.MAX_PAYLOAD)), out.copyOf(length))
        }
    }
}
