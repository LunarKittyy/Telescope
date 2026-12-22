package com.telescope

import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Test

class DiagnosticsExtrasTest {
    @Test fun rawNoteNamesTheSizeWhenTheLensHasRaw() =
        assertEquals(", RAW 4000x3000", DiagnosticsExtras.rawNote(true, 4000 to 3000))

    @Test fun rawNoteSaysNoRawWhenReadButMissing() = assertEquals(", no RAW", DiagnosticsExtras.rawNote(true, null))

    @Test fun rawNoteIsEmptyWhenTheLensCouldNotBeRead() = assertEquals("", DiagnosticsExtras.rawNote(false, null))

    @Test fun encodersListHardwareBeforeSoftwarePerCodec() = assertEquals(
        "Video encoders: H.264 hw c2.qti.avc.encoder; H.264 sw c2.android.avc.encoder; HEVC hw c2.qti.hevc.encoder",
        DiagnosticsExtras.encoderLine(listOf(
            EncoderEntry("HEVC", "c2.qti.hevc.encoder", true),
            EncoderEntry("H.264", "c2.android.avc.encoder", false),
            EncoderEntry("H.264", "c2.qti.avc.encoder", true),
        )),
    )

    @Test fun sizesAreListedOnceWhenBothCodecsHaveTheSame() = assertEquals(
        "sizes: 1920x1080 1280x720", DiagnosticsExtras.sizesLine(listOf(1920 to 1080, 1280 to 720), listOf(1920 to 1080, 1280 to 720)))

    @Test fun sizesOnlyOneCodecHasShowInItsOwnList() = assertEquals(
        "sizes: 4096x3072 1920x1080; H.264 1920x1080 1280x720 640x480",
        DiagnosticsExtras.sizesLine(listOf(4096 to 3072, 1920 to 1080), listOf(1920 to 1080, 1280 to 720, 640 to 480)))

    @Test fun missingVideoSizesAreSaid() {
        assertEquals("sizes: 1920x1080; H.264 not said", DiagnosticsExtras.sizesLine(listOf(1920 to 1080), emptyList()))
        assertEquals(null, DiagnosticsExtras.sizesLine(emptyList(), emptyList()))
    }

    @Test fun noEncodersIsSaidPlainly() = assertEquals("Video encoders: none found", DiagnosticsExtras.encoderLine(emptyList()))
}
