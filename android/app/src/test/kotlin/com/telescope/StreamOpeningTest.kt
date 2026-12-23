package com.telescope

import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertNull
import org.junit.jupiter.api.Test

class StreamOpeningTest {
    @Test
    fun `an older computer's start asks for nothing`() {
        assertNull(StreamOpening.from(mapOf("action" to "start")))
    }

    @Test
    fun `size and rate come through`() {
        assertEquals(StreamOpening(1280, 720, 30),
            StreamOpening.from(mapOf("width" to "1280", "height" to "720", "fps" to "30")))
    }

    @Test
    fun `half a size or a nonsense one is left out, the rate kept`() {
        assertEquals(StreamOpening(null, null, 60), StreamOpening.from(mapOf("width" to "1280", "fps" to "60")))
        assertEquals(StreamOpening(null, null, 60),
            StreamOpening.from(mapOf("width" to "0", "height" to "720", "fps" to "60")))
        assertEquals(StreamOpening(null, null, 60),
            StreamOpening.from(mapOf("width" to "99999", "height" to "720", "fps" to "60")))
    }

    @Test
    fun `a start with the camera off comes through, alone or with a size`() {
        assertEquals(StreamOpening(null, null, null, cameraOff = true),
            StreamOpening.from(mapOf("action" to "start", "camera" to "off")))
        assertEquals(StreamOpening(1280, 720, 30, cameraOff = true),
            StreamOpening.from(mapOf("width" to "1280", "height" to "720", "fps" to "30", "camera" to "off")))
        assertEquals(StreamOpening(1280, 720, 30),
            StreamOpening.from(mapOf("width" to "1280", "height" to "720", "fps" to "30", "camera" to "on")))
    }

    @Test
    fun `a rate is kept to what the phone takes`() {
        assertEquals(StreamOpening(1280, 720, 120),
            StreamOpening.from(mapOf("width" to "1280", "height" to "720", "fps" to "500")))
        assertEquals(StreamOpening(1280, 720, null),
            StreamOpening.from(mapOf("width" to "1280", "height" to "720", "fps" to "0")))
    }

    @Test
    fun `the codec the computer will read comes through, alone or with a size`() {
        assertEquals(StreamOpening(null, null, null, codec = "h264"),
            StreamOpening.from(mapOf("action" to "start", "codec" to "h264")))
        assertEquals(StreamOpening(1280, 720, 30, codec = "mjpeg"),
            StreamOpening.from(mapOf("width" to "1280", "height" to "720", "fps" to "30", "codec" to "mjpeg")))
    }

    @Test
    fun `Overdrive comes through, alone or with a size`() {
        assertEquals(StreamOpening(null, null, null, overdrive = true), StreamOpening.from(mapOf("action" to "start", "overdrive" to "1")))
        assertEquals(StreamOpening(1280, 720, 60, overdrive = true),
            StreamOpening.from(mapOf("width" to "1280", "height" to "720", "fps" to "60", "overdrive" to "1")))
        assertNull(StreamOpening.from(mapOf("action" to "start", "overdrive" to "0")))
    }

    @Test
    fun `a codec the phone doesn't know is left out`() {
        assertNull(StreamOpening.from(mapOf("action" to "start", "codec" to "av1")))
        assertEquals(StreamOpening(null, null, 30), StreamOpening.from(mapOf("fps" to "30", "codec" to "H265")))
    }
}
