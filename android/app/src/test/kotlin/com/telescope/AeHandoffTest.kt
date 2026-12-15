package com.telescope

import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertFalse
import org.junit.jupiter.api.Assertions.assertNull
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test

class AeHandoffTest {
    private val settled = mutableListOf<Pair<Int, Long>>()
    private val settle: (Int, Long) -> Unit = { iso, ns -> settled += iso to ns }

    @Test
    fun `an unlocked frame keeps waiting and the locked one's pair is taken`() {
        val h = AeHandoff(500)
        h.begin(1_000)
        assertTrue(h.waiting)

        assertFalse(h.onFrame(1_033, lockedByRequest = false, 400, 10_000_000L, settle))
        assertTrue(h.waiting)
        assertTrue(settled.isEmpty())

        assertTrue(h.onFrame(1_066, lockedByRequest = true, 420, 9_500_000L, settle))
        assertEquals(listOf(420 to 9_500_000L), settled)
        assertFalse(h.waiting)
    }

    @Test
    fun `a locked frame missing half the pair is skipped`() {
        val h = AeHandoff(500)
        h.begin(0)
        assertFalse(h.onFrame(10, lockedByRequest = true, null, 9_500_000L, settle))
        assertFalse(h.onFrame(20, lockedByRequest = true, 420, null, settle))
        assertTrue(h.waiting)
        assertTrue(settled.isEmpty())
    }

    @Test
    fun `no lock after the timeout takes the current frame's pair`() {
        val h = AeHandoff(500)
        h.begin(0)
        assertFalse(h.onFrame(499, lockedByRequest = false, 400, 10_000_000L, settle))
        assertTrue(h.onFrame(500, lockedByRequest = false, 410, 10_500_000L, settle))
        assertEquals(listOf(410 to 10_500_000L), settled)
        assertFalse(h.waiting)
    }

    @Test
    fun `the timer takes the pair when no frames came, and gives up with none`() {
        val h = AeHandoff(500)
        val id = h.begin(0)!!
        assertTrue(h.onTimeout(id, 300, 8_000_000L, settle))
        assertEquals(listOf(300 to 8_000_000L), settled)

        val again = h.begin(1_000)!!
        assertTrue(h.onTimeout(again, null, null, settle))
        assertEquals(1, settled.size)
        assertFalse(h.waiting)
    }

    @Test
    fun `a timer from a finished wait does nothing to the next one`() {
        val h = AeHandoff(500)
        val first = h.begin(0)!!
        assertTrue(h.onFrame(50, lockedByRequest = true, 400, 10_000_000L, settle))

        val second = h.begin(300)!!
        assertFalse(h.onTimeout(first, 999, 1L, settle))
        assertTrue(h.waiting)
        assertEquals(1, settled.size)
        assertTrue(h.onTimeout(second, 401, 10_100_000L, settle))
    }

    @Test
    fun `another change ends the wait and no frame settles over it`() {
        val h = AeHandoff(500)
        h.begin(0)
        var manual: Int? = null
        h.override { manual = 800 }
        assertFalse(h.waiting)
        assertFalse(h.onFrame(10, lockedByRequest = true, 400, 10_000_000L, settle))
        assertEquals(800, manual)
        assertTrue(settled.isEmpty())
    }

    @Test
    fun `a second begin while waiting keeps the first wait`() {
        val h = AeHandoff(500)
        h.begin(0)!!
        assertNull(h.begin(100))
        // The deadline is still the first one's
        assertTrue(h.onFrame(500, lockedByRequest = false, 400, 10_000_000L, settle))
    }

    @Test
    fun `frames when no wait is running are ignored`() {
        val h = AeHandoff(500)
        assertFalse(h.onFrame(0, lockedByRequest = true, 400, 10_000_000L, settle))
        assertFalse(h.onTimeout(1, 400, 10_000_000L, settle))
        assertTrue(settled.isEmpty())
    }
}
