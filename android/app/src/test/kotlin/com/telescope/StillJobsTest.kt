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
    private var room = 1L shl 40
    private fun jobs() = StillJobs(dir, { now }, { now }) { room }

    // The id of a request that started, null while another one is still shooting
    private fun StillJobs.start(shots: Int, timerMs: Long, limitMs: Long = 0L, owner: String = "pc"): String? =
        newId().takeIf { start(it, owner, shots, timerMs, limitMs) == StillJobs.Start.OK }

    private fun writeFile(jobs: StillJobs, id: String, ext: String, bytes: Int): File {
        val part = jobs.newFile(id, ext)!!
        part.writeBytes(ByteArray(bytes))
        jobs.fileDone(id, part)
        return File(part.path.removeSuffix(".part"))
    }

    @Test
    fun `a wall clock step doesn't fail a photo or drop finished ones`() {
        var wall = 1_700_000_000_000L
        val jobs = StillJobs(dir, { wall }, { now })
        val shooting = jobs.start(1, 0, limitMs = 60_000)!!
        wall += 3_600_000  // network time moved the clock an hour on
        assertEquals(shooting, jobs.active())
        assertEquals("waiting", jobs.status(shooting)!!.state)
        writeFile(jobs, shooting, "jpg", 4)
        jobs.finish(shooting)
        wall += 3_600_000
        assertEquals(1, jobs.status(shooting)!!.files.size)
    }

    @Test
    fun `one request shoots at a time`() {
        val jobs = jobs()
        val id = jobs.start(1, 0)!!
        assertNull(jobs.start(1, 0))
        assertEquals(id, jobs.active())
        jobs.finish(id)
        assertNotNull(jobs.start(1, 0))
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
    fun `a shots RAW and JPEG share a number and a second file of one kind gets the next`() {
        val jobs = jobs()
        val id = jobs.start(2, 0)!!
        val names = listOf("dng" to 100L, "jpg" to 100L, "jpg" to 100L, "jpg" to 200L, "dng" to 200L).map { (ext, shot) ->
            jobs.newFile(id, ext, shot)!!.name.removeSuffix(".part").replace(Regex("^IMG_\\d{8}_\\d{6}_|_$id"), "")
        }
        assertEquals(listOf("01.dng", "01.jpg", "02.jpg", "03.jpg", "03.dng"), names)
    }

    @Test
    fun `a shot taken again after the rest of the series keeps its place in the numbers`() {
        val jobs = jobs()
        val id = jobs.start(3, 0)!!
        // The second shot comes last, with a RAW and a JPEG of its own time each; one more copy of it goes after the series
        val names = listOf("jpg" to 0, "jpg" to 2, "dng" to 1, "jpg" to 1, "jpg" to 1).mapIndexed { i, (ext, place) ->
            jobs.newFile(id, ext, 100L + i, place)!!.name.removeSuffix(".part").replace(Regex("^IMG_\\d{8}_\\d{6}_|_$id"), "")
        }
        assertEquals(listOf("01.jpg", "03.jpg", "02.dng", "02.jpg", "04.jpg"), names)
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
    fun `files are named after when the request started, without the id`() {
        val jobs = jobs()
        val id = jobs.start(2, 0)!!
        writeFile(jobs, id, "jpg", 1)
        writeFile(jobs, id, "dng", 1)
        val names = jobs.status(id)!!.files.map { it.name }
        assertEquals(2, names.size)
        assertTrue(names[0].matches(Regex("IMG_\\d{8}_\\d{6}_01\\.jpg")), names[0])
        assertTrue(names[1].endsWith("_02.dng"), names[1])
        assertEquals(names[0], jobs.publicName(jobs.file(id, 0)!!))
        assertNull(jobs.file(id, 2))
    }

    @Test
    fun `a file still being written isn't offered`() {
        val jobs = jobs()
        val id = jobs.start(1, 0)!!
        val part = jobs.newFile(id, "jpg")!!
        part.writeBytes(ByteArray(5))
        assertTrue(jobs.status(id)!!.files.isEmpty())
        assertNull(jobs.file(id, 0))
    }

    @Test
    fun `a photo cut short isn't over while a picture it took is still being written`() {
        val jobs = jobs()
        val id = jobs.start(2, 0)!!
        val part = jobs.newFile(id, "jpg")!!
        part.writeBytes(ByteArray(5))
        jobs.fail(id, "interrupted", "The camera was busy with something else")
        assertEquals("capturing", jobs.status(id)!!.state)
        jobs.fileDone(id, part)
        val status = jobs.status(id)!!
        assertEquals("failed", status.state)
        assertEquals("interrupted", status.code)
        assertEquals(1, status.files.size)
        // and the next one can start
        assertNotNull(jobs.start(1, 0))
    }

    @Test
    fun `a photo cut short is over once its last picture couldn't be written, or takes too long`() {
        val jobs = jobs()
        val lost = jobs.start(1, 0)!!
        val part = jobs.newFile(lost, "jpg")!!.also { it.writeBytes(ByteArray(5)) }
        jobs.fail(lost, "failed", "The phone couldn't save the photo")
        jobs.fileLost(lost, part)
        assertEquals("failed", jobs.status(lost)!!.state)
        assertFalse(part.exists())
        val stuck = jobs.start(1, 0)!!
        jobs.newFile(stuck, "jpg")
        jobs.fail(stuck, "timeout", "The phone took too long")
        now += StillJobs.WRITE_MS
        assertEquals("failed", jobs.status(stuck)!!.state)
    }

    @Test
    fun `files are named by the wall clock, whatever count the interval clock is at`() {
        val jobs = StillJobs(dir, clock = { 5_000L })  // an interval clock counts from boot
        val name = jobs.newFile(jobs.start(1, 0)!!, "jpg")!!.name
        assertTrue(name.startsWith("IMG_${java.time.Year.now()}"), name)
    }

    @Test
    fun `photos nobody fetched are still there however many follow, and after the app ended`() {
        val first = jobs()
        val ids = (1..8).map { n -> first.start(1, 0)!!.also { writeFile(first, it, "jpg", n); first.finish(it) } }
        val other = first.start(1, 0, owner = "laptop")!!
        writeFile(first, other, "dng", 99)
        val half = first.newFile(other, "jpg")!!.also { it.writeBytes(ByteArray(3)) }

        val next = jobs()
        assertFalse(half.exists(), "what was still being written is no picture")
        assertEquals(ids.toSet(), next.waiting("pc").map { it.id }.toSet())
        assertEquals(listOf(other), next.waiting("laptop").map { it.id }, "each computer gets its own")
        assertEquals(8L, next.file(ids[7], 0)!!.length())
        assertTrue(next.waiting("pc").all { it.state == "done" && it.files.single().name.matches(Regex("IMG_\\d{8}_\\d{6}_01\\.jpg")) })
        next.forget(ids[0])
        assertEquals(7, jobs().waiting("pc").size)
    }

    @Test
    fun `photos nobody comes for go after a month, and requests that left nothing after ten minutes`() {
        val jobs = jobs()
        val kept = jobs.start(1, 0)!!.also { writeFile(jobs, it, "jpg", 1); jobs.finish(it) }
        val empty = jobs.start(1, 0)!!.also { jobs.fail(it, "failed", "") }
        now += StillJobs.EMPTY_MS + 1
        assertEquals(listOf(kept), jobs.waiting("pc").map { it.id })
        assertNull(jobs.status(empty))
        now += StillJobs.KEEP_MS
        assertTrue(jobs.waiting("pc").isEmpty())
        assertNull(jobs.status(kept))
    }

    @Test
    fun `a photo the phone has no room for isn't taken`() {
        val jobs = jobs()
        room = StillJobs.SPARE_BYTES + 999
        assertEquals(StillJobs.Start.FULL, jobs.start(jobs.newId(), "pc", 1, 0, bytes = 1_000))
        assertNull(jobs.active())
        assertEquals(StillJobs.Start.OK, jobs.start(jobs.newId(), "pc", 1, 0, bytes = 999))
    }

    @Test
    fun `asking for the same photo twice takes it once`() {
        val jobs = jobs()
        val id = jobs.newId()
        assertEquals(StillJobs.Start.OK, jobs.start(id, "pc", 1, 0))
        assertEquals(StillJobs.Start.KNOWN, jobs.start(id, "pc", 1, 0))
        assertEquals(StillJobs.Start.BUSY, jobs.start(jobs.newId(), "pc", 1, 0))
    }

    @Test
    fun `a computer waiting for news hears of a picture as it's written`() {
        val jobs = jobs()
        val id = jobs.start(1, 0)!!
        val rev = jobs.status(id)!!.rev
        val pool = java.util.concurrent.Executors.newFixedThreadPool(2)
        try {
            val status = pool.submit<StillStatus?> { jobs.status(id, rev, 20_000) }
            val file = pool.submit<File?> { jobs.file(id, 0, 20_000) }
            Thread.sleep(50)
            assertFalse(status.isDone || file.isDone)
            writeFile(jobs, id, "jpg", 7)
            assertEquals(1, status.get(5, java.util.concurrent.TimeUnit.SECONDS)!!.files.size)
            assertEquals(7L, file.get(5, java.util.concurrent.TimeUnit.SECONDS)!!.length())
            // An older revision is answered at once, and a photo that's over has no more files to wait for
            jobs.finish(id)
            assertEquals("done", jobs.status(id, rev, 20_000)!!.state)
            assertNull(jobs.file(id, 1, 20_000))
        } finally {
            pool.shutdownNow()
        }
    }

    @Test
    fun `nobody waits on for a computer that went away`() {
        val jobs = jobs()
        val id = jobs.start(1, 0)!!
        assertNull(jobs.file(id, 0, 20_000) { false })
        assertNotNull(jobs.status(id, jobs.status(id)!!.rev, 20_000) { false })
    }

    @Test
    fun `forgetting a request deletes its files`() {
        val jobs = jobs()
        val id = jobs.start(1, 0)!!
        val file = writeFile(jobs, id, "jpg", 3)
        jobs.finish(id)
        assertFalse(jobs.forget(id), "it was over: nothing to cancel")
        assertFalse(file.exists())
        assertNull(jobs.status(id))
        assertFalse(jobs.forget(id), "an id that's gone is fine")
    }

    @Test
    fun `forgetting a request still shooting cancels it, its files and the ones that come late`() {
        val jobs = jobs()
        val id = jobs.start(3, 0)!!
        val first = writeFile(jobs, id, "jpg", 3)
        val writing = jobs.newFile(id, "jpg")!!
        writing.writeBytes(ByteArray(2))
        assertTrue(jobs.forget(id), "it was still shooting")
        assertFalse(first.exists())
        assertNull(jobs.status(id))
        assertNull(jobs.active())
        // A file being written when the computer forgot it never becomes one
        jobs.fileDone(id, writing)
        assertFalse(writing.exists())
        assertFalse(File(writing.path.removeSuffix(".part")).exists())
        // and the shots still queued have nowhere to go
        assertNull(jobs.newFile(id, "jpg"))
        jobs.shotTaken(id)
        jobs.finish(id)
        assertNull(jobs.status(id))
        assertTrue(dir.walk().none { it.isFile })
        // The phone is free for the next photo
        assertNotNull(jobs.start(1, 0))
    }

    @Test
    fun `a photo nobody ends fails with timeout once its time limit after the timer is up`() {
        val jobs = jobs()
        val id = jobs.start(1, 3_000, 20_000)!!
        jobs.capturing(id, paused = true)
        now += 22_999
        assertNull(jobs.expireOverdue())
        assertEquals("capturing", jobs.status(id)!!.state)
        now += 1
        val status = jobs.status(id)!!
        assertEquals("failed", status.state)
        assertEquals("timeout", status.code)
        assertFalse(status.paused)
        // Another photo can start straight away
        assertNull(jobs.active())
        assertNotNull(jobs.start(1, 0, 20_000))
    }

    @Test
    fun `expiring says which photo ran out, once`() {
        val jobs = jobs()
        val id = jobs.start(1, 0, 1_000)!!
        now += 1_000
        assertEquals(id, jobs.expireOverdue())
        assertNull(jobs.expireOverdue())
    }

    @Test
    fun `a photo that ended in time isn't touched by its limit, and no limit means none`() {
        val jobs = jobs()
        val done = jobs.start(1, 0, 1_000)!!
        jobs.finish(done)
        now += 5_000
        assertEquals("done", jobs.status(done)!!.state)
        val open = jobs.start(1, 0)!!
        now += 60 * 60_000L
        assertNull(jobs.expireOverdue())
        assertEquals(open, jobs.active())
    }
}
