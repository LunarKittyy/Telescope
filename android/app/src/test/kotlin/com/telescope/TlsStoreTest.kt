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
        val file = File(dir, "identity")
        var made = 0
        repeat(2) { TlsStore(file, made = { made++ }).identity() }
        assertEquals(1, made)
        file.writeText("damaged")
        TlsStore(file, made = { made++ }).apply { identity() }.identity()
        assertEquals(2, made)
    }

    @Test
    fun `the file of an older version is taken over with the certificate the computers know`(@TempDir dir: File) {
        val known = TlsIdentity.generate()
        val password = "telescope".toCharArray()
        val old = File(dir, "identity.p12").apply {
            val keys = java.security.KeyStore.getInstance("PKCS12").apply { load(null, null); setKeyEntry("telescope", known.privateKey, password, arrayOf(known.certificate)) }
            outputStream().use { keys.store(it, password) }
        }
        val file = File(dir, "identity")
        assertEquals(known.fingerprint, TlsStore(file, old) { error("made a new one") }.identity().fingerprint)
        assertFalse(old.exists())
        assertEquals(known.fingerprint, TlsStore(file, old) { error("made a new one") }.identity().fingerprint)
    }

    @Test
    fun `an identity that couldn't be saved works from memory and is saved later`(@TempDir dir: File) {
        val folder = File(dir, "no_backup").apply { writeText("") }  // a file in its place: no folder, as with the storage full
        val file = File(folder, "identity")
        val store = TlsStore(file)
        val made = store.identity().fingerprint
        assertFalse(store.save())
        assertEquals(made, store.identity().fingerprint)
        folder.delete()
        assertTrue(store.save())
        assertEquals(made, TlsStore(file).identity().fingerprint)
        assertEquals(listOf("identity"), folder.list()!!.toList())
    }
}
