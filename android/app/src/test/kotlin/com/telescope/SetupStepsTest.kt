package com.telescope

import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertFalse
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test

class SetupStepsTest {

    @Test
    fun `the settings open only when Android said no without showing its question`() {
        assertTrue(SetupSteps.needsSettings(granted = false, showRationale = false, answeredInMs = 150))
        assertFalse(SetupSteps.needsSettings(granted = true, showRationale = false, answeredInMs = 150))
        assertFalse(SetupSteps.needsSettings(granted = false, showRationale = true, answeredInMs = 150))
        // Back on the question, or a second "Don't allow"
        assertFalse(SetupSteps.needsSettings(granted = false, showRationale = false, answeredInMs = 1500))
    }

    @Test
    fun `the first step not done is the current one`() {
        assertEquals(0, SetupSteps.current(listOf(false, false, false)))
        assertEquals(1, SetupSteps.current(listOf(true, false, false)))
        assertEquals(2, SetupSteps.current(listOf(true, true, false)))
        assertEquals(-1, SetupSteps.current(listOf(true, true, true)))
    }
}
