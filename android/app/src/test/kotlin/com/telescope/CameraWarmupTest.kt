package com.telescope

import org.junit.jupiter.api.AfterEach
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertSame
import org.junit.jupiter.api.Test

class CameraWarmupTest {
    private fun entry(id: String) = CameraEntry(id, null, "ID $id", false, 50, 3200, 100_000L, 1_000_000_000L)

    @AfterEach
    fun reset() = CameraWarmup.forget()

    @Test
    fun `reuses complete recent catalogues for matching ids and re-reads partial or changed lists`() {
        val ids = listOf("0", "1")
        var reads = 0
        val partial = CameraCatalogue(listOf(entry("0")), complete = false)
        val full = CameraCatalogue(listOf(entry("0"), entry("1")), complete = true)

        assertSame(partial, CameraWarmup.catalogue(ids, 0L) { reads++; partial }, "partial list returned")
        assertSame(full, CameraWarmup.catalogue(ids, 1_000L) { reads++; full }, "partial list not cached")
        assertEquals(2, reads)

        assertSame(full, CameraWarmup.catalogue(ids, 60_000L) { reads++; full }, "complete list reused")
        assertEquals(2, reads, "cached read skipped")
        CameraWarmup.catalogue(listOf("0"), 61_000L) { reads++; full }
        assertEquals(3, reads, "different id list re-reads")
    }
}
