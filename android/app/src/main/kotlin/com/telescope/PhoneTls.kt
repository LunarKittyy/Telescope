package com.telescope

import android.content.Context
import java.io.File
import java.io.IOException

// This install's TLS identity, made on first use and kept in no-backup storage: a restored phone gets a new one and pairs again.
object PhoneTls {
    private const val FILE = "tls_identity"
    private const val OLD_FILE = "tls_identity.p12"

    @Volatile private var store: TlsStore? = null

    fun identity(context: Context): TlsIdentity = store(context).identity()

    fun save(context: Context): Boolean = store(context).save()

    @Synchronized
    private fun store(context: Context): TlsStore =
        store ?: context.applicationContext.noBackupFilesDir.let { folder ->
            TlsStore(File(folder, FILE), File(folder, OLD_FILE)) { PairedComputers.newIdentity(context) }
        }.also { store = it }
}

// The identity in its file, or a new one, which made() hears about. With the storage full it's used from memory until save() finds room
class TlsStore(private val file: File, private val oldFile: File? = null, private val made: () -> Unit = {}) {
    private var cached: TlsIdentity? = null
    private var saved = false

    @Synchronized
    fun identity(): TlsIdentity {
        cached?.let { return it }
        val loaded = if (file.exists()) TlsIdentity.fromBytes(file.readBytes()) else null
        saved = loaded != null
        val before = if (loaded == null && oldFile?.exists() == true) TlsIdentity.fromPkcs12(oldFile.readBytes()) else null
        return (loaded ?: before ?: TlsIdentity.generate().also { made() }).also { cached = it; save() }
    }

    // Whether it's in the file by now
    @Synchronized
    fun save(): Boolean {
        val identity = cached
        if (saved || identity == null) return true
        val partial = File(file.path + ".part")
        saved = try {
            file.parentFile?.mkdirs()  // Android couldn't make it either with the storage full
            // On the disk before the old file goes: a phone that dies in between must still have one of them
            partial.outputStream().use { it.write(identity.toBytes()); it.fd.sync() }
            partial.renameTo(file).also { if (it) oldFile?.delete() }
        } catch (_: IOException) {
            false
        }
        if (!saved) partial.delete()
        return saved
    }
}
