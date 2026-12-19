package com.telescope

import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertFalse
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test

class OpensInFlightTest {
    @Test
    fun `whenSettled runs immediately when idle, waits once per open, and notifies every waiter`() {
        var idleStopped = false
        OpensInFlight().whenSettled { idleStopped = true }
        assertTrue(idleStopped, "idle runs immediately")

        val single = OpensInFlight()
        val open = single.begin()
        var waiters = 0
        single.whenSettled { waiters++ }
        single.whenSettled { waiters++ }
        assertEquals(0, waiters, "waits while opening")
        open.end()
        assertEquals(2, waiters, "both waiters run on settle")

        val multi = OpensInFlight()
        val first = multi.begin()
        val second = multi.begin()
        var stops = 0
        multi.whenSettled { stops++ }
        first.end()
        first.end()
        assertEquals(0, stops, "duplicate end counts once")
        second.end()
        assertEquals(1, stops, "settles after all opens end")
    }

    @Test
    fun `a camera service that never answers is given up on, once`() {
        val opens = OpensInFlight()
        val open = opens.begin()
        var stops = 0
        opens.whenSettled { stops++ }
        opens.giveUp()
        assertEquals(1, stops)
        opens.giveUp()
        open.end()
        assertEquals(1, stops)
    }

    @Test
    fun `a give-up is only asked for while something is opening, and before the stop that ends its thread`() {
        val events = mutableListOf<String>()
        OpensInFlight().whenSettledOrGivenUp({ events.add("later") }) { events.add("stopped") }
        assertEquals(listOf("stopped"), events)

        events.clear()
        val opens = OpensInFlight()
        opens.begin()
        var giveUp: (() -> Unit)? = null
        opens.whenSettledOrGivenUp({ events.add("later"); giveUp = it }) { events.add("stopped") }
        assertEquals(listOf("later"), events)
        giveUp!!()
        assertEquals(listOf("later", "stopped"), events)
    }
}
