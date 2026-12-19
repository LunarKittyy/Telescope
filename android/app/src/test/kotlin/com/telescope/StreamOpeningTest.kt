package com.telescope

import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertNull
import org.junit.jupiter.api.Test

class StreamOpeningTest {
    @Test
    fun `parses size, clamped rate, and camera-off while omitting partial or invalid dimensions`() {
        assertNull(StreamOpening.from(mapOf("action" to "start")), "plain start asks for nothing")
        assertEquals(StreamOpening(1280, 720, 30), StreamOpening.from(mapOf("width" to "1280", "height" to "720", "fps" to "30")), "size and rate")
        assertEquals(StreamOpening(null, null, 60), StreamOpening.from(mapOf("width" to "1280", "fps" to "60")), "half size dropped")
        assertEquals(StreamOpening(null, null, 60), StreamOpening.from(mapOf("width" to "0", "height" to "720", "fps" to "60")), "zero width dropped")
        assertEquals(StreamOpening(null, null, 60), StreamOpening.from(mapOf("width" to "99999", "height" to "720", "fps" to "60")), "oversize width dropped")
        assertEquals(StreamOpening(null, null, null, cameraOff = true), StreamOpening.from(mapOf("action" to "start", "camera" to "off")), "camera off alone")
        assertEquals(StreamOpening(1280, 720, 30, cameraOff = true), StreamOpening.from(mapOf("width" to "1280", "height" to "720", "fps" to "30", "camera" to "off")), "camera off with size")
        assertEquals(StreamOpening(1280, 720, 30), StreamOpening.from(mapOf("width" to "1280", "height" to "720", "fps" to "30", "camera" to "on")), "camera on")
        assertEquals(StreamOpening(1280, 720, 120), StreamOpening.from(mapOf("width" to "1280", "height" to "720", "fps" to "500")), "fps clamped to 120")
        assertEquals(StreamOpening(1280, 720, null), StreamOpening.from(mapOf("width" to "1280", "height" to "720", "fps" to "0")), "zero fps omitted")
    }

    @Test
    fun `parses known codecs alone or with size and omits unknown codecs`() {
        assertEquals(StreamOpening(null, null, null, codec = "h264"), StreamOpening.from(mapOf("action" to "start", "codec" to "h264")), "h264 alone")
        assertEquals(StreamOpening(1280, 720, 30, codec = "mjpeg"), StreamOpening.from(mapOf("width" to "1280", "height" to "720", "fps" to "30", "codec" to "mjpeg")), "mjpeg with size")
        assertNull(StreamOpening.from(mapOf("action" to "start", "codec" to "av1")), "unknown av1 omitted")
        assertEquals(StreamOpening(null, null, 30), StreamOpening.from(mapOf("fps" to "30", "codec" to "H265")), "unknown H265 omitted")
    }
}
