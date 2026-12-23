package com.telescope

import java.io.File
import java.security.SecureRandom
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale

// Photo requests and their files, kept until the computer that asked says it has them; one shoots at a time.
// A file lies in a folder named after that computer, so what's left over from an earlier run still goes to the right one.
// Every wait and expiry runs on clock (a monotonic one), so a clock change can't fail a photo or drop its files; wall only names the files.
@Suppress("PLATFORM_CLASS_MAPPED_TO_KOTLIN")
class StillJobs(
    private val dir: File,
    private val wall: () -> Long = System::currentTimeMillis,
    private val clock: () -> Long = IntervalClock::nowMs,
    private val room: (File) -> Long = File::getUsableSpace,
) {
    companion object {
        const val KEEP_MS = 30 * 24 * 60 * 60_000L  // files a computer never came back for go after this
        const val EMPTY_MS = 10 * 60_000L  // how long a request without files says how it ended
        const val WRITE_MS = 10_000L       // and how long a picture of an ended request gets to be written
        const val SPARE_BYTES = 100_000_000L  // left free on the phone whatever a photo takes
        private val ID = Regex("[0-9a-f]{16}")
        private val KEPT = Regex("""IMG_.*_([0-9a-f]{16})\.[a-z]+""")
        fun isId(id: String): Boolean = ID.matches(id)
        fun type(name: String): String = when (name.substringAfterLast('.').lowercase()) {
            "dng" -> "image/x-adobe-dng"
            "heic" -> "image/heic"
            else -> "image/jpeg"
        }
    }

    enum class Start { OK, KNOWN, BUSY, FULL }

    private class Job(val id: String, val owner: String, val shots: Int, val startedAtWall: Long, var shootAt: Long, val deadline: Long) {
        var state = "waiting"
        var taken = 0
        var paused = false
        var error: String? = null
        var code: String? = null
        val files = mutableListOf<File>()
        val writing = HashSet<File>()  // handed out and not written yet
        val lensRatios = mutableMapOf<File, Float>()
        var endedAt = 0L
        var named = 0  // files handed out so far
        val numbers = HashMap<Long, Pair<Int, MutableSet<String>>>()  // the number and extensions each shot's files have taken
        var rev = 0    // bumped by every change, for a computer waiting for the next one
    }

    private val jobs = LinkedHashMap<String, Job>()
    private val random = SecureRandom()

    // Finished files a computer hasn't fetched outlive the app; what was still being written is no picture
    init {
        dir.listFiles()?.forEach { if (!it.isDirectory) it.delete() }
        for (owner in dir.listFiles().orEmpty()) {
            val files = owner.listFiles().orEmpty().sortedBy { it.name }
            files.filter { it.name.endsWith(".part") }.forEach { it.delete() }
            files.mapNotNull { f -> KEPT.matchEntire(f.name)?.let { it.groupValues[1] to f } }.groupBy({ it.first }, { it.second }).forEach { (id, kept) ->
                jobs[id] = Job(id, owner.name, kept.size, kept.first().lastModified(), 0L, 0L).apply {
                    state = "done"
                    taken = kept.size
                    this.files += kept
                    endedAt = clock()
                }
            }
        }
    }

    private fun changed(job: Job) {
        job.rev++
        (this as Object).notifyAll()
    }

    // Waits up to waitMs while the answer is still null, letting everything else go on; allowed says whether anyone still wants it
    private fun <T> await(waitMs: Long, allowed: () -> Boolean, answer: () -> T?): T? {
        val until = System.nanoTime() + waitMs * 1_000_000L
        while (true) {
            answer()?.let { return it }
            val left = (until - System.nanoTime()) / 1_000_000L
            if (left <= 0L || !allowed()) return null
            (this as Object).wait(minOf(left, 250L))
        }
    }

    fun newId(): String = ByteArray(8).also(random::nextBytes).joinToString("") { "%02x".format(it) }

    // A new request under the id the computer picked (or newId): BUSY while another one is still shooting, FULL when its files (about
    // bytes) don't fit on the phone, KNOWN when it was already asked for. limitMs after its timer it fails however the camera is doing (0 = never).
    @Synchronized
    fun start(id: String, owner: String, shots: Int, timerMs: Long, limitMs: Long = 0L, bytes: Long = 0L): Start {
        require(ID.matches(id)) { "not a photo id" }
        expireOverdue()
        if (id in jobs) return Start.KNOWN
        if (jobs.values.any { it.endedAt == 0L }) return Start.BUSY
        sweep()
        dir.mkdirs()
        if (room(dir) < bytes + SPARE_BYTES) return Start.FULL
        val now = clock()
        jobs[id] = Job(id, owner, shots, wall(), now + timerMs, if (limitMs > 0L) now + timerMs + limitMs else 0L)
        return Start.OK
    }

    // The request still shooting past its time limit fails with timeout (a camera thread stuck in the phone's camera
    // service can't end it); its id, or null when nothing was overdue
    @Synchronized
    fun expireOverdue(): String? {
        val job = jobs.values.firstOrNull { it.endedAt == 0L && it.deadline != 0L && clock() >= it.deadline } ?: return null
        fail(job.id, "timeout", "The phone's camera stopped answering")
        return job.id
    }

    @Synchronized
    fun capturing(id: String, paused: Boolean) {
        val job = jobs[id]?.takeIf { it.endedAt == 0L } ?: return
        job.state = "capturing"
        job.paused = paused
        changed(job)
    }

    @Synchronized
    fun shotTaken(id: String) { jobs[id]?.let { if (it.endedAt == 0L) { it.taken++; changed(it) } } }

    // Where the next file of this request goes: IMG_<when it started>_<n>.<ext>, n counting from 01. The files of one shot (its RAW and
    // its JPEG) share n, so the desktop pairs them by name; a shot with two files of one kind gives the second the next n.
    // place: which of the request's shots it is (from 0), so one taken again late still gets the number of its place.
    @Synchronized
    fun newFile(id: String, ext: String, shot: Long? = null, place: Int? = null): File? {
        val job = jobs[id]?.takeIf { it.endedAt == 0L } ?: return null
        val folder = File(dir, job.owner).apply { mkdirs() }
        val stamp = SimpleDateFormat("yyyyMMdd_HHmmss", Locale.ROOT).format(Date(job.startedAtWall))
        val key = place?.toLong() ?: shot
        val known = key?.let { job.numbers[it] }
        val shared = known?.takeIf { ext !in it.second }
        // Numbers past the shots' own are free for a second copy
        if (place != null) job.named = maxOf(job.named, job.shots)
        val n = shared?.first ?: if (place != null && known == null) place + 1 else ++job.named
        if (key != null) {
            if (shared != null) shared.second += ext else job.numbers[key] = n to mutableSetOf(ext)
        }
        return File(folder, "IMG_${stamp}_${"%02d".format(n)}_$id.$ext.part").also { job.writing += it }
    }

    // A file newFile handed out is written: it can be fetched from now on
    @Synchronized
    fun fileDone(id: String, part: File, lensRatio: Float? = null) {
        val job = jobs[id]
        job?.writing?.remove(part)
        val done = File(part.path.removeSuffix(".part"))
        if (job == null || !part.renameTo(done)) { part.delete(); return }
        job.files += done
        lensRatio?.takeIf { it.isFinite() && it > 0f }?.let { job.lensRatios[done] = it }
        changed(job)
    }

    // A file newFile handed out never got written
    @Synchronized
    fun fileLost(id: String, part: File) {
        part.delete()
        jobs[id]?.let { it.writing -= part; changed(it) }
    }

    @Synchronized
    fun finish(id: String) {
        val job = jobs[id]?.takeIf { it.endedAt == 0L } ?: return
        job.state = "done"
        job.taken = job.shots  // a picture can be saved before its capture result says it was taken
        job.paused = false
        job.endedAt = clock()
        changed(job)
    }

    @Synchronized
    fun fail(id: String, code: String, text: String) {
        val job = jobs[id]?.takeIf { it.endedAt == 0L } ?: return
        job.state = "failed"
        job.paused = false
        job.error = text
        job.code = code
        job.endedAt = clock()
        changed(job)
    }

    // The request still shooting, if any
    @Synchronized
    fun active(): String? {
        expireOverdue()
        return jobs.values.firstOrNull { it.endedAt == 0L }?.id
    }

    // rev: the one the computer has, to wait up to waitMs for a newer one
    @Synchronized
    fun status(id: String, rev: Int? = null, waitMs: Long = 0L, allowed: () -> Boolean = { true }): StillStatus? {
        if (rev != null) await(waitMs, allowed) {
            expireOverdue()
            jobs[id].let { it == null || it.rev != rev }.takeIf { it }
        }
        expireOverdue()
        return jobs[id]?.let(::statusOf)
    }

    // What a computer hasn't fetched yet and what's still being taken for it, oldest first
    @Synchronized
    fun waiting(owner: String): List<StillStatus> {
        sweep()
        return jobs.values.filter { it.owner == owner && (it.endedAt == 0L || it.files.isNotEmpty()) }.map(::statusOf)
    }

    private fun statusOf(job: Job): StillStatus {
        // A photo cut short isn't over while a picture it did take is still being written: the computer would leave without it
        val writing = job.state == "failed" && job.writing.isNotEmpty() && clock() - job.endedAt < WRITE_MS
        return StillStatus(
            id = job.id, state = if (writing) "capturing" else job.state, shots = job.shots, taken = job.taken,
            files = job.files.map { StillFile(publicName(it), it.length(), type(it.name), job.lensRatios[it]) },
            countdown_ms = if (job.state == "waiting") (job.shootAt - clock()).coerceAtLeast(0L) else 0L,
            paused = job.paused, error = job.error, code = job.code, rev = job.rev,
        )
    }

    // The n-th file (from 0) of a request, waiting up to waitMs for one that's still to come
    @Synchronized
    fun file(id: String, n: Int, waitMs: Long = 0L, allowed: () -> Boolean = { true }): File? {
        await(waitMs, allowed) { jobs[id].let { it == null || n < it.files.size || it.endedAt != 0L }.takeIf { it } }
        return jobs[id]?.files?.getOrNull(n)?.takeIf { it.isFile }
    }

    // The computer is done with the request: its files go. One still shooting is cancelled the same way, so its unwritten and late files
    // are refused and deleted too; true then, so the caller stops the camera taking the rest
    @Synchronized
    fun forget(id: String): Boolean {
        val job = jobs.remove(id) ?: return false
        job.files.forEach { it.delete() }
        changed(job)
        return job.endedAt == 0L
    }

    // The name a computer saves it under, without the request id kept to tell requests apart here
    fun publicName(file: File): String = file.name.replace(Regex("_[0-9a-f]{16}(\\.[a-z]+)$"), "$1")

    // Ended requests that left nothing go after EMPTY_MS, and files nobody came for after KEEP_MS
    private fun sweep() {
        val old = jobs.values.filter { it.endedAt != 0L && (if (it.files.isEmpty()) clock() - it.endedAt > EMPTY_MS else wall() - it.startedAtWall > KEEP_MS) }
        old.forEach { job -> job.files.forEach { it.delete() }; jobs.remove(job.id) }
    }
}
