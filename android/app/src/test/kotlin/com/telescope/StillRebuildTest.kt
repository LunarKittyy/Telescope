package com.telescope

import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertFalse
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test

class StillRebuildTest {
    @Test
    fun `only lens change, reopen, or stop interrupts a photo and reports its cause text`() {
        assertFalse(StillRebuild.interrupts(StillRebuild.Cause.SESSION), "same-camera session rebuild does not interrupt")
        assertTrue(StillRebuild.interrupts(StillRebuild.Cause.LENS), "lens interrupts")
        assertTrue(StillRebuild.interrupts(StillRebuild.Cause.REOPEN), "reopen interrupts")
        assertTrue(StillRebuild.interrupts(StillRebuild.Cause.OFF), "off interrupts")
        assertEquals("The lens changed during the photo", StillRebuild.text(StillRebuild.Cause.LENS))
        assertEquals("The stream restarted during the photo", StillRebuild.text(StillRebuild.Cause.REOPEN))
        assertEquals("The camera stopped during the photo", StillRebuild.text(StillRebuild.Cause.OFF))
    }

    @Test
    fun `afterLostSession chooses retry, alone, or fail from session and retry state`() {
        assertEquals(StillRebuild.Lost.RETRY, StillRebuild.afterLostSession(retried = false, outputsInSession = true, sessionUp = true), "first retry with outputs")
        assertEquals(StillRebuild.Lost.FAIL, StillRebuild.afterLostSession(retried = true, outputsInSession = true, sessionUp = true), "already retried")
        assertEquals(StillRebuild.Lost.ALONE, StillRebuild.afterLostSession(retried = false, outputsInSession = false, sessionUp = true), "session lacks photo outputs")
        assertEquals(StillRebuild.Lost.FAIL, StillRebuild.afterLostSession(retried = false, outputsInSession = true, sessionUp = false), "no stream session")
    }

    @Test
    fun `PhotoHold passes changes through when idle and defers them until the photo ends`() {
        val hold = PhotoHold<String>()
        assertFalse(hold.hold("frameRate", "cap 24"), "idle passes through")
        assertTrue(hold.end().isEmpty(), "idle end empty")

        hold.start()
        assertTrue(hold.hold("frameRate", "cap 24"), "held during photo")
        assertTrue(hold.hold("thermal", "severe"), "second kind held")
        assertTrue(hold.busy, "busy while photo active")
        assertEquals(listOf("cap 24", "severe"), hold.end(), "released in order")
        assertFalse(hold.busy, "not busy after end")
        assertFalse(hold.hold("frameRate", "cap 30"), "passes through again after end")
    }

    @Test
    fun `PhotoHold coalesces repeated changes of a kind so hitches cannot cascade rebuilds`() {
        val hold = PhotoHold<String>()
        hold.start()
        hold.hold("frameRate", "cap 24")
        hold.hold("capCheck", "check")
        hold.hold("frameRate", "cap 15")
        assertEquals(listOf("check", "cap 15"), hold.end(), "newest change per kind wins")

        val actions = PhotoHold<() -> Unit>()
        var rebuilds = 0
        actions.start()
        repeat(5) { if (!actions.hold("frameRate") { rebuilds++ }) rebuilds++ }
        assertEquals(0, rebuilds, "deferred during photo")
        actions.end().forEach { it() }
        assertEquals(1, rebuilds, "coalesced into one rebuild")
    }

    @Test
    fun `changes let go of as the next photo starts wait for that one`() {
        // The controller runs what the first photo held a moment later: a second photo may have begun meanwhile
        val hold = PhotoHold<() -> Unit>()
        var applied = 0
        fun change() { if (!hold.hold("thermal") { change() }) applied++ }
        hold.start()
        change()
        val released = hold.end()
        hold.start()
        released.forEach { it() }
        assertEquals(0, applied)
        hold.end().forEach { it() }
        assertEquals(1, applied)
    }
}
