package com.telescope

import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Test

class DiagnosticsExtrasTest {
    @Test
    fun `rawNote formats RAW size, missing RAW, or unreadable lens`() {
        assertEquals(", RAW 4000x3000", DiagnosticsExtras.rawNote(true, 4000 to 3000), "with RAW")
        assertEquals(", no RAW", DiagnosticsExtras.rawNote(true, null), "read without RAW")
        assertEquals("", DiagnosticsExtras.rawNote(false, null), "unreadable lens")
    }

    @Test
    fun `encoderLine lists hardware before software per codec and handles empty list`() {
        assertEquals(
            "Video encoders: H.264 hw c2.qti.avc.encoder; H.264 sw c2.android.avc.encoder; HEVC hw c2.qti.hevc.encoder",
            DiagnosticsExtras.encoderLine(listOf(
                EncoderEntry("HEVC", "c2.qti.hevc.encoder", true),
                EncoderEntry("H.264", "c2.android.avc.encoder", false),
                EncoderEntry("H.264", "c2.qti.avc.encoder", true),
            )),
            "ordered hw then sw",
        )
        assertEquals("Video encoders: none found", DiagnosticsExtras.encoderLine(emptyList()), "empty encoders")
    }
}
