package com.telescope

import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertFalse
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test

class FlipHoldTest {
    private class FakeClock(var now: Long = 0L) : () -> Long {
        override fun invoke(): Long = now
        fun advance(ms: Long) { now += ms }
    }

    @Test
    fun `short tap with hold on shows the ring start and drain without flipping`() {
        val clock = FakeClock()
        val hold = FlipHold(clock)

        hold.down(requireHold = true)
        assertTrue(hold.holding)
        clock.advance(60L)
        assertFalse(hold.up())
        assertFalse(hold.holding)
        assertEquals(FlipHold.Phase.DRAINING, hold.phase)
        assertTrue(hold.progress >= FlipHold.MIN_HINT)

        clock.advance(FlipHold.MIN_DRAIN_MS / 2)
        assertFalse(hold.step())
        assertTrue(hold.progress > 0f && hold.progress < FlipHold.MIN_HINT)

        clock.advance(FlipHold.MIN_DRAIN_MS)
        assertFalse(hold.step())
        assertEquals(0f, hold.progress)
        assertEquals(FlipHold.Phase.IDLE, hold.phase)
        assertFalse(hold.active)
    }

    @Test
    fun `full hold fills over 1 s and fires once`() {
        val clock = FakeClock()
        val hold = FlipHold(clock)

        hold.down(requireHold = true)
        clock.advance(FlipHold.HOLD_MS / 4)
        assertFalse(hold.step())
        assertEquals(0.25f, hold.progress, 1e-5f)
        assertTrue(hold.holding)

        clock.advance(FlipHold.HOLD_MS * 3 / 4 - 1)
        assertFalse(hold.step())
        assertTrue(hold.progress < 1f)
        assertTrue(hold.holding)

        clock.advance(1L)
        assertTrue(hold.step())
        assertEquals(1f, hold.progress)
        assertEquals(FlipHold.Phase.FIRED, hold.phase)
        assertFalse(hold.holding)
        assertFalse(hold.active)

        // Staying down or lifting after firing must not flip a second time.
        clock.advance(200L)
        assertFalse(hold.step())
        assertFalse(hold.up())
        assertEquals(FlipHold.Phase.IDLE, hold.phase)
        assertEquals(0f, hold.progress)
    }

    @Test
    fun `early release drains the ring back quickly without flipping`() {
        val clock = FakeClock()
        val hold = FlipHold(clock)

        hold.down(requireHold = true)
        clock.advance(FlipHold.HOLD_MS / 2)
        assertFalse(hold.step())
        assertEquals(0.5f, hold.progress, 1e-5f)

        assertFalse(hold.up())
        assertEquals(FlipHold.Phase.DRAINING, hold.phase)
        assertEquals(0.5f, hold.progress, 1e-5f)
        assertFalse(hold.holding)
        assertTrue(hold.active)

        clock.advance(FlipHold.MIN_DRAIN_MS / 2)
        assertFalse(hold.step())
        assertEquals(0.25f, hold.progress, 0.02f)

        clock.advance(FlipHold.MIN_DRAIN_MS)
        assertFalse(hold.step())
        assertEquals(0f, hold.progress)
        assertEquals(FlipHold.Phase.IDLE, hold.phase)
    }

    @Test
    fun `hold off flips at once on tap and never fills a ring`() {
        val clock = FakeClock()
        val hold = FlipHold(clock)

        hold.down(requireHold = false)
        assertFalse(hold.holding)
        assertFalse(hold.active)
        assertEquals(0f, hold.progress)

        clock.advance(50L)
        assertTrue(hold.up())
        assertEquals(FlipHold.Phase.IDLE, hold.phase)

        // Sliding off before lift cancels the tap.
        hold.down(requireHold = false)
        hold.cancel()
        assertFalse(hold.up())
    }

    @Test
    fun `cancel mid-hold drains without firing even past hold duration`() {
        val clock = FakeClock()
        val hold = FlipHold(clock)

        hold.down(requireHold = true)
        clock.advance(FlipHold.HOLD_MS * 3 / 5)
        hold.cancel()
        assertEquals(FlipHold.Phase.DRAINING, hold.phase)
        assertEquals(0.6f, hold.progress, 1e-5f)

        clock.advance(FlipHold.DRAIN_MS)
        assertFalse(hold.step())
        assertEquals(0f, hold.progress)
        assertEquals(FlipHold.Phase.IDLE, hold.phase)
    }
}
