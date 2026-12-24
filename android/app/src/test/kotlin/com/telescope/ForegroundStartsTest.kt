package com.telescope

import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertThrows
import org.junit.jupiter.api.Test

class ForegroundStartsTest {
    private val starts = ForegroundStarts()
    private var stops = 0
    private fun stop() = starts.stop { stops++ }

    @Test
    fun `a service isn't stopped before every start reached the foreground`() {
        starts.start {}
        starts.start {}
        stop()
        starts.arrived()
        stop()
        assertEquals(0, stops)
        starts.arrived()
        stop()
        assertEquals(1, stops)
    }

    @Test
    fun `a start Android refused isn't waited for`() {
        assertThrows(IllegalStateException::class.java) { starts.start { throw IllegalStateException("refused") } }
        stop()
        assertEquals(1, stops)
    }
}
