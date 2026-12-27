package com.telescope

import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Test

class LensLabelTest {
    @Test
    fun `the label for reports and logs is in English`() {
        assertEquals("Back ~24mm OIS [auto]", LensLabel.english("back", 24, true, "auto"))
        assertEquals("Front ~25mm", LensLabel.english("front", 25, false, ""))
        assertEquals("Back ~13mm [phys]", LensLabel.english("back", 13, false, "physical"))
        assertEquals("Ext ?", LensLabel.english("external", 0, false, ""))
    }

    @Test
    fun `the label on the phone comes from its strings`() {
        assertEquals("Back ~24mm OIS Auto", LensLabel.local(EnglishStrings, "back", 24, true, "auto"))
        assertEquals("Front ~25mm", LensLabel.local(EnglishStrings, "front", 25, false, ""))
        assertEquals("Back ~13mm", LensLabel.local(EnglishStrings, "back", 13, false, "physical"))
        assertEquals("~24mm" to "Back · OIS · Auto", LensLabel.tile(EnglishStrings, "back", 24, true, "auto"))
    }

    @Test
    fun `a codec failure says whether trying again could help`() {
        val cant = CodecFailure(CodecFailure.CAMERA_CANT_FEED, 3840, 2160)
        assertEquals(true, cant.unsupported)
        val stopped = CodecFailure(CodecFailure.ENCODER_STOPPED, 1920, 1080)
        assertEquals(false, stopped.unsupported)
    }
}
