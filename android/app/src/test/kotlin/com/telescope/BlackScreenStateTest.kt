package com.telescope

import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertFalse
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test

class BlackScreenStateTest {

    @Test
    fun `double-tap wakes screen, faded hints or re-entry reset first tap, and wake guard protects immediate touches`() {
        val state = BlackScreenState()
        assertFalse(state.justWoke(0), "not guarded initially")
        state.enter()
        assertEquals(BlackScreenState.Tap.ShowHint, state.tap(1000), "first tap shows hint")
        assertTrue(state.black)
        assertEquals(BlackScreenState.Tap.Wake, state.tap(1200), "second tap wakes")
        assertFalse(state.black)
        assertTrue(state.justWoke(1200 + BlackScreenState.WAKE_GUARD_MS - 1), "guarded right after wake")
        assertFalse(state.justWoke(1200 + BlackScreenState.WAKE_GUARD_MS), "unguarded after WAKE_GUARD_MS")

        val faded = BlackScreenState()
        faded.enter()
        faded.tap(1000)
        faded.hintGone()
        assertEquals(BlackScreenState.Tap.ShowHint, faded.tap(9000), "tap after hint faded starts over")
        assertTrue(faded.black)

        val reentered = BlackScreenState()
        reentered.enter()
        reentered.tap(1000)
        reentered.leave()
        assertFalse(reentered.justWoke(10), "leaving without wake sets no touch guard")
        reentered.enter()
        assertEquals(BlackScreenState.Tap.ShowHint, reentered.tap(2000), "re-entering forgets prior tap")
    }

    @Test
    fun `only a stream that ended wakes the screen`() {
        val state = BlackScreenState()
        assertFalse(state.shouldLeave(streaming = false, busy = false))
        state.enter()
        assertFalse(state.shouldLeave(streaming = true, busy = false))
        assertFalse(state.shouldLeave(streaming = false, busy = true))
        assertTrue(state.shouldLeave(streaming = false, busy = false))
    }
}
