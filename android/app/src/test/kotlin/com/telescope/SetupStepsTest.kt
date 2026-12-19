package com.telescope

import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Test

class SetupStepsTest {

    @Test
    fun `permission actions and current step index follow setup progress`() {
        assertEquals(SetupSteps.Action.NONE, SetupSteps.action(granted = true, askedBefore = true, showRationale = false), "granted")
        assertEquals(SetupSteps.Action.ASK, SetupSteps.action(granted = false, askedBefore = false, showRationale = false), "first ask")
        assertEquals(SetupSteps.Action.ASK, SetupSteps.action(granted = false, askedBefore = true, showRationale = true), "rationale")
        assertEquals(SetupSteps.Action.SETTINGS, SetupSteps.action(granted = false, askedBefore = true, showRationale = false), "permanently denied")

        assertEquals(0, SetupSteps.current(listOf(false, false, false)), "none done")
        assertEquals(1, SetupSteps.current(listOf(true, false, false)), "step 1")
        assertEquals(2, SetupSteps.current(listOf(true, true, false)), "step 2")
        assertEquals(-1, SetupSteps.current(listOf(true, true, true)), "all done")
    }
}
