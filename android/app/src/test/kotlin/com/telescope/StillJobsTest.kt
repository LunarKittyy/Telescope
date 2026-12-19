package com.telescope

import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertFalse
import org.junit.jupiter.api.Assertions.assertNotNull
import org.junit.jupiter.api.Assertions.assertNull
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test
import org.junit.jupiter.api.io.TempDir
import java.io.File

class StillJobsTest {
    @TempDir
    lateinit var dir: File

    private var now = 1_000_000L
    private fun jobs() = StillJobs(dir) { now }

    private fun writeFile(jobs: StillJobs, id: String, ext: String, bytes: Int): File {
        val part = jobs.newFile(id, ext)!!
        part.writeBytes(ByteArray(bytes))
        jobs.fileDone(id, part)
        return File(part.path.removeSuffix(".part"))
    }

    @Test
    fun `startup cleans leftover files and wall-clock steps do not break active or finished jobs`() {
        val left = File(dir, "IMG_20261123_101010_0123456789abcdef.dng").apply { writeBytes(ByteArray(10)) }
        val part = File(dir, "IMG_20261123_101011_0123456789abcdef.jpg.part").apply { writeBytes(ByteArray(10)) }
        var wall = 1_700_000_000_000L
        val jobs = StillJobs(dir, { wall }) { now }
        assertFalse(left.exists(), "leftover dng cleaned")
        assertFalse(part.exists(), "leftover part cleaned")

        val shooting = jobs.start(1, 0, limitMs = 60_000)!!
        wall += 3_600_000
        assertEquals(shooting, jobs.active(), "active survives wall clock jump")
        assertEquals("waiting", jobs.status(shooting)!!.state)
        writeFile(jobs, shooting, "jpg", 4)
        jobs.finish(shooting)
        wall += 3_600_000
        assertEquals(1, jobs.status(shooting)!!.files.size, "finished survives wall clock jump")
    }

    @Test
    fun `files are named by wall clock, public names hide id, and RAW plus JPEG share a shot number`() {
        now = 5_000L  // interval clock from boot
        val jobs = jobs()
        val id = jobs.start(2, 0)!!
        val name = jobs.newFile(id, "jpg")!!.name
        assertTrue(name.startsWith("IMG_${java.time.Year.now()}"), "wall clock prefix: $name")
        jobs.finish(id)

        val pairId = jobs.start(2, 0)!!
        val pairNames = listOf("dng" to 100L, "jpg" to 100L, "jpg" to 100L, "jpg" to 200L, "dng" to 200L).map { (ext, shot) ->
            jobs.newFile(pairId, ext, shot)!!.name.removeSuffix(".part").replace(Regex("^IMG_\\d{8}_\\d{6}_|_$pairId"), "")
        }
        assertEquals(listOf("01.dng", "01.jpg", "02.jpg", "03.jpg", "03.dng"), pairNames, "RAW+JPEG shot numbering")
        jobs.finish(pairId)

        val pubId = jobs.start(2, 0)!!
        writeFile(jobs, pubId, "jpg", 1)
        writeFile(jobs, pubId, "dng", 1)
        val publicNames = jobs.status(pubId)!!.files.map { it.name }
        assertEquals(2, publicNames.size)
        assertTrue(publicNames[0].matches(Regex("IMG_\\d{8}_\\d{6}_01\\.jpg")), publicNames[0])
        assertTrue(publicNames[1].endsWith("_02.dng"), publicNames[1])
        assertEquals(publicNames[0], jobs.publicName(jobs.file(pubId, 0)!!), "publicName matches status")
        assertNull(jobs.file(pubId, 2), "out-of-range file index")
    }

    @Test
    fun `one request shoots at a time and partial files stay hidden until done`() {
        val jobs = jobs()
        val id = jobs.start(1, 0)!!
        assertNull(jobs.start(1, 0), "second concurrent start refused")
        assertEquals(id, jobs.active())
        val part = jobs.newFile(id, "jpg")!!
        part.writeBytes(ByteArray(5))
        assertTrue(jobs.status(id)!!.files.isEmpty(), "part file hidden from status")
        assertNull(jobs.file(id, 0), "part file hidden from file()")
        jobs.finish(id)
        assertNotNull(jobs.start(1, 0), "next request allowed after finish")
    }

    @Test
    fun `files report their captured optical lens ratio without changing older files`() {
        val jobs = jobs()
        val id = jobs.start(3, 0)!!
        writeFile(jobs, id, "dng", 10)
        val tele = jobs.newFile(id, "jpg")!!.also { it.writeBytes(byteArrayOf(1, 2)) }
        jobs.fileDone(id, tele, 3.7f)
        val main = jobs.newFile(id, "jpg")!!.also { it.writeBytes(byteArrayOf(3, 4)) }
        jobs.fileDone(id, main, 1f)
        assertEquals(listOf(null, 3.7f, 1f), jobs.status(id)!!.files.map { it.lens_ratio })
        assertEquals(listOf(10L, 2L, 2L), jobs.status(id)!!.files.map { it.size })
    }

    @Test
    fun `the status counts down, then lists the files as they're written`() {
        val jobs = jobs()
        val id = jobs.start(2, 5_000)!!
        now += 2_000
        assertEquals("waiting", jobs.status(id)!!.state)
        assertEquals(3_000L, jobs.status(id)!!.countdown_ms)

        jobs.capturing(id, paused = true)
        jobs.shotTaken(id)
        writeFile(jobs, id, "dng", 10)
        val status = jobs.status(id)!!
        assertEquals("capturing", status.state)
        assertTrue(status.paused)
        assertEquals(1, status.taken)
        assertEquals(listOf("image/x-adobe-dng"), status.files.map { it.type })
        assertEquals(10L, status.files.single().size)

        writeFile(jobs, id, "jpg", 20)
        jobs.finish(id)
        val done = jobs.status(id)!!
        assertEquals("done", done.state)
        assertFalse(done.paused)
        assertEquals(2, done.files.size)
    }

    @Test
    fun `a failed request says why and drops files that arrive after`() {
        val jobs = jobs()
        val id = jobs.start(2, 0)!!
        val part = jobs.newFile(id, "jpg")!!
        part.writeBytes(ByteArray(5))
        jobs.fail(id, "interrupted", "The camera was busy with something else")
        jobs.fileDone(id, part)
        val status = jobs.status(id)!!
        assertEquals("failed", status.state)
        assertEquals("interrupted", status.code)
        assertTrue(status.files.isEmpty())
        assertFalse(part.exists())
        // and the next one can start
        assertNotNull(jobs.start(1, 0))
    }

    @Test
    fun `forgetting deletes finished files and cancels active jobs along with late files`() {
        val jobs = jobs()
        val done = jobs.start(1, 0)!!
        val doneFile = writeFile(jobs, done, "jpg", 3)
        jobs.finish(done)
        assertFalse(jobs.forget(done), "finished job has nothing to cancel")
        assertFalse(doneFile.exists(), "finished file deleted")
        assertNull(jobs.status(done), "finished status removed")
        assertFalse(jobs.forget(done), "forgetting missing id is safe")

        val active = jobs.start(3, 0)!!
        val first = writeFile(jobs, active, "jpg", 3)
        val writing = jobs.newFile(active, "jpg")!!
        writing.writeBytes(ByteArray(2))
        assertTrue(jobs.forget(active), "active job cancelled")
        assertFalse(first.exists(), "completed file of cancelled job deleted")
        assertNull(jobs.status(active))
        assertNull(jobs.active())
        jobs.fileDone(active, writing)
        assertFalse(writing.exists(), "late part deleted")
        assertFalse(File(writing.path.removeSuffix(".part")).exists(), "late final file not created")
        assertNull(jobs.newFile(active, "jpg"), "no new files for forgotten job")
        jobs.shotTaken(active)
        jobs.finish(active)
        assertNull(jobs.status(active))
        assertEquals(emptyList<String>(), dir.list()!!.toList(), "directory empty")
        assertNotNull(jobs.start(1, 0), "phone free for next photo")
    }

    @Test
    fun `old, surplus, and cleared requests remove files on start, status, or clear`() {
        val jobs = jobs()
        val ids = (1..StillJobs.MAX_KEPT + 1).map { jobs.start(1, 0)!!.also { id -> writeFile(jobs, id, "jpg", 1); jobs.finish(id) } }
        assertNull(jobs.status(ids.first()), "oldest surplus dropped on start")
        assertNotNull(jobs.status(ids.last()), "newest kept")
        now += StillJobs.KEEP_MS + 1
        jobs.start(1, 0)?.let { jobs.finish(it) }
        assertTrue(ids.all { jobs.status(it) == null }, "expired dropped on start")

        val oldId = jobs.start(1, 0)!!
        val oldFile = writeFile(jobs, oldId, "jpg", 1)
        jobs.finish(oldId)
        val other = jobs.start(1, 0)!!
        jobs.finish(other)
        now += StillJobs.KEEP_MS + 1
        assertNull(jobs.status(other), "expired on status query")
        assertNull(jobs.status(oldId), "older also pruned on status query")
        assertFalse(oldFile.exists(), "expired file deleted")

        val toClear = jobs.start(1, 0)!!
        writeFile(jobs, toClear, "jpg", 1)
        jobs.clear()
        assertNull(jobs.status(toClear), "clear removes status")
        assertTrue(dir.listFiles()!!.isEmpty(), "clear empties folder")
    }

    private fun bigRequest(jobs: StillJobs, bytes: Long): String {
        val id = jobs.start(1, 0)!!
        val part = jobs.newFile(id, "dng")!!
        java.io.RandomAccessFile(part, "rw").use { it.setLength(bytes) }
        jobs.fileDone(id, part)
        jobs.finish(id)
        return id
    }

    @Test
    fun `size limit evicts only fetched non-newest requests, oldest first`() {
        val unfetchedJobs = jobs()
        val uf1 = bigRequest(unfetchedJobs, StillJobs.MAX_BYTES + 1)
        val uf2 = bigRequest(unfetchedJobs, 1)
        assertNotNull(unfetchedJobs.status(uf1), "unfetched over limit kept")
        assertNotNull(unfetchedJobs.status(uf2), "second kept alongside unfetched")
        unfetchedJobs.clear()

        val newestJobs = jobs()
        val huge = bigRequest(newestJobs, StillJobs.MAX_BYTES + 1)
        assertNotNull(newestJobs.status(huge), "huge stays before fetch")
        assertNotNull(newestJobs.file(huge, 0), "huge can be fetched")
        assertNotNull(newestJobs.status(huge), "fetched huge stays while newest")
        val next = bigRequest(newestJobs, 1)
        assertNull(newestJobs.status(huge), "fetched huge evicted once another finishes")
        assertNotNull(newestJobs.status(next))
        newestJobs.clear()

        val orderJobs = jobs()
        val big = StillJobs.MAX_BYTES / 2 + 1
        val first = bigRequest(orderJobs, big)
        assertNotNull(orderJobs.file(first, 0))
        val second = bigRequest(orderJobs, big)
        assertNotNull(orderJobs.file(second, 0))
        val third = bigRequest(orderJobs, 1)
        assertNull(orderJobs.status(first), "oldest fetched evicted")
        assertNotNull(orderJobs.status(second), "newer fetched kept")
        assertNotNull(orderJobs.status(third), "newest kept")
    }

    @Test
    fun `overdue photos expire once with timeout while finished and unlimited jobs stay untouched`() {
        val jobs = jobs()
        val timed = jobs.start(1, 3_000, 20_000)!!
        jobs.capturing(timed, paused = true)
        now += 22_999
        assertNull(jobs.expireOverdue(), "not yet overdue")
        assertEquals("capturing", jobs.status(timed)!!.state)
        now += 1
        val status = jobs.status(timed)!!
        assertEquals("failed", status.state, "timed out state")
        assertEquals("timeout", status.code, "timeout code")
        assertFalse(status.paused, "paused cleared on timeout")
        assertNull(jobs.active(), "active cleared after timeout")

        val once = jobs.start(1, 0, 1_000)!!
        now += 1_000
        assertEquals(once, jobs.expireOverdue(), "expireOverdue names timed-out job once")
        assertNull(jobs.expireOverdue(), "second expireOverdue is null")

        val done = jobs.start(1, 0, 1_000)!!
        jobs.finish(done)
        now += 5_000
        assertEquals("done", jobs.status(done)!!.state, "finished job unaffected by limit")
        val open = jobs.start(1, 0)!!
        now += 60 * 60_000L
        assertNull(jobs.expireOverdue(), "unlimited job does not expire")
        assertEquals(open, jobs.active(), "unlimited job stays active")
    }
}
