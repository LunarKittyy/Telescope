package com.telescope

import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertFalse
import org.junit.jupiter.api.Assertions.assertNull
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test

class AeHandoffTest {
    private val settled = mutableListOf<HeldExposure>()
    private val settle: (HeldExposure) -> Unit = { settled += it }
    private var holds = 0
    private val hold: () -> Unit = { holds++ }
    private fun frame(iso: Int, ns: Long, boost: Int = 100) = HeldExposure(iso, ns, boost)

    @Test
    fun `only a locked frame with its exposure settles, and its exposure is the one taken`() {
        val h = AeHandoff(500)
        h.begin(1_000)
        assertTrue(h.waiting)

        // Still moving, or locked but with no exposure to take
        assertEquals(AeEnd.NONE, h.onFrame(1_033, lockedByRequest = false, frame(400, 10_000_000L), settle, hold))
        assertEquals(AeEnd.NONE, h.onFrame(1_050, lockedByRequest = true, null, settle, hold))
        assertTrue(h.waiting)
        assertTrue(settled.isEmpty())

        assertEquals(AeEnd.SETTLED, h.onFrame(1_066, lockedByRequest = true, frame(420, 9_500_000L, boost = 200), settle, hold))
        assertEquals(listOf(frame(420, 9_500_000L, boost = 200)), settled)
        assertFalse(h.waiting)
    }

    @Test
    fun `no locked frame by the deadline gives up to Hold, from a frame or from the timer`() {
        val ways = mapOf<String, (AeHandoff, Int) -> AeEnd>(
            "an unlocked frame" to { h, _ ->
                assertEquals(AeEnd.NONE, h.onFrame(499, lockedByRequest = false, frame(400, 10_000_000L), settle, hold))
                h.onFrame(500, lockedByRequest = false, frame(410, 10_500_000L), settle, hold)
            },
            "the timer" to { h, id -> h.onTimeout(id, hold) },
        )
        for ((way, ends) in ways) {
            val h = AeHandoff(500)
            val id = h.begin(0)!!
            assertEquals(AeEnd.GAVE_UP, ends(h, id), way)
            assertFalse(h.waiting, way)
            assertEquals(1, holds, way)
            assertTrue(settled.isEmpty(), way)
            holds = 0
        }
    }

    @Test
    fun `a timer from a finished wait does nothing to the next one`() {
        val h = AeHandoff(500)
        val first = h.begin(0)!!
        assertEquals(AeEnd.SETTLED, h.onFrame(50, lockedByRequest = true, frame(400, 10_000_000L), settle, hold))

        val second = h.begin(300)!!
        assertEquals(AeEnd.NONE, h.onTimeout(first, hold))
        assertTrue(h.waiting)
        assertEquals(AeEnd.GAVE_UP, h.onTimeout(second, hold))
    }

    @Test
    fun `another change ends the wait and nothing settles over it`() {
        val h = AeHandoff(500)
        val id = h.begin(0)!!
        var manual: Int? = null
        h.override { manual = 800 }
        assertFalse(h.waiting)
        // Frames and the timer arriving later, with the wait over, change nothing
        assertEquals(AeEnd.NONE, h.onFrame(10, lockedByRequest = true, frame(400, 10_000_000L), settle, hold))
        assertEquals(AeEnd.NONE, h.onTimeout(id, hold))
        assertEquals(800, manual)
        assertTrue(settled.isEmpty())
    }

    @Test
    fun `a second begin while waiting keeps the first wait`() {
        val h = AeHandoff(500)
        h.begin(0)!!
        assertNull(h.begin(100))
        // The deadline is still the first one's
        assertEquals(AeEnd.GAVE_UP, h.onFrame(500, lockedByRequest = false, frame(400, 10_000_000L), settle, hold))
    }

    @Test
    fun `the post-RAW boost counts toward the ISO, and only what the lens can't hold rides on the boost`() {
        assertEquals(800, frame(400, 1L, boost = 200).effectiveIso)
        assertEquals(400, frame(400, 1L).effectiveIso)
        val cam = TestCameras.backFull
        val wanted = frame(cam.isoMax, 1L, boost = 300).effectiveIso
        assertEquals(300, CameraRequestSelection.leftoverBoost(wanted, cam.isoMax, boostMax = 400))
        assertEquals(200, CameraRequestSelection.leftoverBoost(wanted, cam.isoMax, boostMax = 200))
        assertNull(CameraRequestSelection.leftoverBoost(wanted, wanted, boostMax = 400))
        assertNull(CameraRequestSelection.leftoverBoost(wanted, cam.isoMax, boostMax = 100))
    }
}
