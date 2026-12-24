package com.telescope

import android.content.Context
import java.io.File
import java.security.MessageDigest

// The photos this phone still has for its computers. One StillJobs for the whole app: a stopped stream may still be writing a photo when
// the next one starts, and a computer can be removed with no stream at all.
object KeptPhotos {
    private var made: StillJobs? = null

    // Told the photo being taken when its computer is removed, for the running stream's camera to stop taking it
    @Volatile var onCancelled: ((String) -> Unit)? = null

    @Synchronized
    fun jobs(context: Context): StillJobs =
        made ?: StillJobs(File(context.applicationContext.noBackupFilesDir, "stills")).also { made = it }

    // The folder a pairing's photos wait in, by this phone's own id for it. Hashed, as older pairings have the id the computer sent
    fun owner(pairingId: String): String =
        MessageDigest.getInstance("SHA-256").digest(pairingId.toByteArray()).take(16).joinToString("") { "%02x".format(it) }

    // The owner a request's token stands for, null once that computer is removed
    fun owner(context: Context, token: String?): String? = PairedComputers.list(context).matchToken(token)?.let { owner(it.id) }

    // At every start of the app: photos no computer came for go when their time is up, also on a phone that never streams again
    fun tidy(context: Context) {
        val app = context.applicationContext
        kotlin.concurrent.thread(name = "kept-photos") {
            jobs(app).sweep()
            // LEGACY MIGRATION PATH: where photos were before 5.5.0. Remove once the next stable release has been out a while
            File(app.cacheDir, "stills").deleteRecursively()
        }
    }

    // The photos of computers that are no longer paired go with them
    fun removed(context: Context, before: PairedComputerList, after: PairedComputerList) = forget(jobs(context), before, after)

    internal fun forget(jobs: StillJobs, before: PairedComputerList, after: PairedComputerList) {
        val left = after.computers.map { it.id }.toSet()
        before.computers.filter { it.id !in left }.forEach { computer -> jobs.forgetOwner(owner(computer.id))?.let { onCancelled?.invoke(it) } }
    }
}
