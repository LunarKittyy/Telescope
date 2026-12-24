package com.telescope

import java.io.File
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertFalse
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test
import org.junit.jupiter.api.io.TempDir

class TlsStoreTest {
    @Test
    fun `only an identity that had to be made is told`(@TempDir dir: File) {
        val file = File(dir, "identity.p12")
        var made = 0
        repeat(2) { TlsStore(file) { made++ }.identity() }
        assertEquals(1, made)
        file.writeText("damaged")
        TlsStore(file) { made++ }.apply { identity() }.identity()
        assertEquals(2, made)
    }

    @Test
    fun `an identity that couldn't be saved works from memory and is saved later`(@TempDir dir: File) {
        val folder = File(dir, "no_backup").apply { writeText("") }  // a file in its place: no folder, as with the storage full
        val file = File(folder, "identity.p12")
        val store = TlsStore(file)
        val made = store.identity().fingerprint
        assertFalse(store.save())
        assertEquals(made, store.identity().fingerprint)
        folder.delete()
        assertTrue(store.save())
        assertEquals(made, TlsStore(file).identity().fingerprint)
        assertEquals(listOf("identity.p12"), folder.list()!!.toList())
    }
}
