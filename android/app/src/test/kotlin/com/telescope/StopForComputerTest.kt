package com.telescope

import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertFalse
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test

class StopForComputerTest {

    private val a = PairedComputer("a", "Desk", "t", 0L)
    private val b = PairedComputer("b", "Laptop", "t", 0L)

    private class Service(var owner: PairedComputer?) : StopTarget {
        val stops = mutableListOf<String>()
        override fun otherOwner(caller: PairedComputer?) = owner?.takeIf { caller != null && it.id != caller.id }
        override fun stop(op: String) { stops += op }
    }

    @Test
    fun `stop reaches unowned streams and streams owned by the caller`() {
        val unowned = Service(owner = null)
        assertTrue(stopForComputer(unowned, b), "unowned stream stopped")
        assertEquals(listOf("remoteStop"), unowned.stops)

        val owned = Service(owner = b)
        assertTrue(stopForComputer(owned, b), "own stream stopped")
        assertEquals(listOf("remoteStop"), owned.stops)
    }

    @Test
    fun `stop leaves another computer's stream alone and handles missing service`() {
        val other = Service(owner = a)
        assertFalse(stopForComputer(other, b), "other owner untouched")
        assertTrue(other.stops.isEmpty())
        assertFalse(stopForComputer(null, b), "null service returns false")
    }
}
