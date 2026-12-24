package com.telescope

import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertFalse
import org.junit.jupiter.api.Assertions.assertNull
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test

class PairedComputerListTest {

    private fun pc(id: String, token: String) = PairedComputer(id, "PC $id", token, 0L)

    @Test
    fun `re-pairing the same computer replaces its entry and old token`() {
        val list = PairedComputerList().withAdded(pc("a", "old")).withAdded(pc("a", "new"))
        assertEquals(listOf("new"), list.computers.map { it.token })
        assertNull(list.matchToken("old"))
    }

    private val cert = "ab".repeat(32)

    private fun PairedComputerList.pair(newToken: String, provenWith: String?): PairedComputerList {
        val hash = PairCode.tokenHash(newToken)
        val claim = PairClaim("pc", hash, provenWith?.let { samePairingProof(it, "phone", cert, "pc", hash) }.orEmpty())
        return withPaired(PairedComputer("id of $newToken", "Desk", newToken, 0L, sentId = "pc"), provenBy(claim, "phone", cert))
    }

    @Test
    fun `a computer that shows it was paired before keeps its pairing's id`() {
        // As 5.4 saved it, then twice more
        val list = PairedComputerList(listOf(pc("pc", "t1"))).pair("t2", provenWith = "t1").pair("t3", provenWith = "t2")
        assertEquals(listOf(Triple("pc", "pc", "t3")), list.computers.map { Triple(it.id, it.computerId, it.token) })
    }

    @Test
    fun `a computer that can't show it is added next to the one with its id`() {
        val old = PairedComputerList(listOf(pc("pc", "t1")))
        for (provenWith in listOf(null, "guess")) {
            val list = old.pair("t2", provenWith)
            assertEquals(listOf("pc" to "t1", "id of t2" to "t2"), list.computers.map { it.id to it.token })
            assertEquals(listOf("pc", "pc"), PairedComputerList.decode(list.encode()).computers.map { it.computerId })
        }
    }

    @Test
    fun `a proof only counts for the phone, certificate and new token it was made for`() {
        val list = PairedComputerList(listOf(pc("pc", "t1")))
        val hash = PairCode.tokenHash("t2")
        val claim = PairClaim("pc", hash, samePairingProof("t1", "phone", cert, "pc", hash))
        assertEquals("pc", list.provenBy(claim, "phone", cert)?.id)
        assertNull(list.provenBy(claim, "other phone", cert))
        assertNull(list.provenBy(claim, "phone", "cd".repeat(32)))
        assertNull(list.provenBy(claim.copy(tokenSha256 = PairCode.tokenHash("t3")), "phone", cert))
        assertNull(list.provenBy(claim.copy(computerId = "other"), "phone", cert))
    }

    @Test
    fun `an offer taken twice stays one pairing`() {
        val list = PairedComputerList().pair("t1", provenWith = null)
        assertEquals(listOf("id of t1"), list.pair("t1", provenWith = null).computers.map { it.id })
    }

    @Test
    fun `other computers survive adding and removing one`() {
        val list = PairedComputerList().withAdded(pc("a", "ta")).withAdded(pc("b", "tb")).without("a")
        assertEquals(listOf("b"), list.computers.map { it.id })
        assertEquals("b", list.matchToken("tb")?.id)
    }

    @Test
    fun `missing or empty tokens never match`() {
        val list = PairedComputerList().withAdded(pc("a", "ta"))
        assertNull(list.matchToken(null))
        assertNull(list.matchToken(""))
    }

    @Test
    fun `round-trips through storage and treats garbage as no pairings`() {
        val list = PairedComputerList().withAdded(pc("a", "ta")).withAdded(pc("b", "tb"))
        assertEquals(list.computers, PairedComputerList.decode(list.encode()).computers)
        assertEquals(emptyList<PairedComputer>(), PairedComputerList.decode("{not json").computers)
        assertEquals(emptyList<PairedComputer>(), PairedComputerList.decode(null).computers)
    }

    @Test
    fun `the Manage screen lists the newest first`() {
        val list = (1..5).fold(PairedComputerList()) { l, i -> l.withAdded(PairedComputer("$i", "PC $i", "t$i", i * 1000L)) }
        assertEquals(listOf("5", "4", "3", "2", "1"), list.newestFirst.map { it.id })
    }

    @Test
    fun `Remove all is offered from two computers on`() {
        assertFalse(PairedComputerList().offersRemoveAll)
        assertFalse(PairedComputerList().withAdded(pc("a", "ta")).offersRemoveAll)
        assertTrue(PairedComputerList().withAdded(pc("a", "ta")).withAdded(pc("b", "tb")).offersRemoveAll)
    }

    // What each release wrote into telescope_pairing.xml: an update that can't read it unpairs every computer
    @Test
    fun `pairings older releases saved are still there after an update`() {
        val saved = mapOf(
            "5.0.0" to """[{"id":"pc-1","name":"Studio","token":"fake-token-1","pairedAtMs":1793000000000},{"id":"pc-2","name":"Laptop","token":"fake-token-2","pairedAtMs":1793000001000}]""",
            "5.4.1" to """[{"id":"pc-1","name":"Studio","token":"fake-token-1","pairedAtMs":1793000000000,"addresses":[{"ip":"192.168.1.10","interface":"Wi-Fi","kind":"lan"}],"desktopVersion":"5.4.1","presence":true},""" +
                """{"id":"pc-2","name":"Laptop","token":"fake-token-2","pairedAtMs":1793000001000,"addresses":[],"desktopVersion":null,"presence":null}]""",
        )
        for ((release, text) in saved) {
            val list = PairedComputerList.decode(text)
            assertEquals(listOf("pc-1" to "Studio", "pc-2" to "Laptop"), list.computers.map { it.id to it.name }, release)
            assertEquals("pc-1", list.matchToken("fake-token-1")?.id, release)
            assertEquals("pc-2", PairedComputerList.decode(list.encode()).matchToken("fake-token-2")?.id, release)
        }
    }
}
