package com.telescope

import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertFalse
import org.junit.jupiter.api.Assertions.assertNull
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test

class PairedComputerListTest {

    private fun pc(id: String, token: String) = PairedComputer(id, "PC $id", token, 0L)

    @Test
    fun `adding, replacing, removing, and token matching preserve other computers and reject blank tokens`() {
        val replaced = PairedComputerList().withAdded(pc("a", "old")).withAdded(pc("a", "new"))
        assertEquals(listOf("new"), replaced.computers.map { it.token }, "re-pair replaces token")
        assertNull(replaced.matchToken("old"), "old token revoked")

        val kept = PairedComputerList().withAdded(pc("a", "ta")).withAdded(pc("b", "tb")).without("a")
        assertEquals(listOf("b"), kept.computers.map { it.id }, "other computer survives removal")
        assertEquals("b", kept.matchToken("tb")?.id, "remaining token matches")
        assertNull(kept.matchToken(null), "null token never matches")
        assertNull(kept.matchToken(""), "empty token never matches")
    }

    @Test
    fun `round-trips through storage and treats garbage as no pairings`() {
        val list = PairedComputerList().withAdded(pc("a", "ta")).withAdded(pc("b", "tb"))
        assertEquals(list.computers, PairedComputerList.decode(list.encode()).computers)
        assertEquals(emptyList<PairedComputer>(), PairedComputerList.decode("{not json").computers)
        assertEquals(emptyList<PairedComputer>(), PairedComputerList.decode(null).computers)
    }

    @Test
    fun `Manage screen orders newest first and offers Remove all from two computers on`() {
        val list = (1..5).fold(PairedComputerList()) { l, i -> l.withAdded(PairedComputer("$i", "PC $i", "t$i", i * 1000L)) }
        assertEquals(listOf("5", "4", "3", "2", "1"), list.newestFirst.map { it.id }, "newest first")
        assertFalse(PairedComputerList().offersRemoveAll, "0 computers")
        assertFalse(PairedComputerList().withAdded(pc("a", "ta")).offersRemoveAll, "1 computer")
        assertTrue(PairedComputerList().withAdded(pc("a", "ta")).withAdded(pc("b", "tb")).offersRemoveAll, "2 computers")
    }
}
