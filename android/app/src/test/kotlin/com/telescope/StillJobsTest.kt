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
        assertEquals("waiting", jobs.status(shooting, "pc")!!.state)
        writeFile(jobs, shooting, "jpg", 4)
        jobs.finish(shooting)
        wall += 3_600_000
        assertEquals(1, jobs.status(shooting, "pc")!!.files.size)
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
        assertEquals(listOf(null, 3.7f, 1f), jobs.status(id, "pc")!!.files.map { it.lens_ratio })
        assertEquals(listOf(10L, 2L, 2L), jobs.status(id, "pc")!!.files.map { it.size })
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
        assertEquals("waiting", jobs.status(id, "pc")!!.state)
        assertEquals(3_000L, jobs.status(id, "pc")!!.countdown_ms)

        jobs.capturing(id, paused = true)
        jobs.shotTaken(id)
        writeFile(jobs, id, "dng", 10)
        val status = jobs.status(id, "pc")!!
        assertEquals("capturing", status.state)
        assertTrue(status.paused)
        assertEquals(1, status.taken)
        assertEquals(listOf("image/x-adobe-dng"), status.files.map { it.type })
        assertEquals(10L, status.files.single().size)

        writeFile(jobs, id, "jpg", 20)
        jobs.finish(id)
        val done = jobs.status(id, "pc")!!
        assertEquals("done", done.state)
        assertFalse(done.paused)
        assertEquals(2, done.files.size)
    }

    @Test
    fun `the status says how long the sensor may be busy`() {
        val jobs = jobs()
        val id = jobs.newId()
        jobs.start(id, "pc", 2, 0, exposureMs = 20_000L)
        assertEquals(20_000L, jobs.status(id, "pc")!!.exposure_ms)
    }

    @Test
    fun `file numbers stay plain on a phone with digits of its own`() {
        val before = java.util.Locale.getDefault()
        java.util.Locale.setDefault(java.util.Locale.forLanguageTag("ar-EG"))
        try {
            val jobs = jobs()
            val id = jobs.start(1, 0)!!
            writeFile(jobs, id, "jpg", 1)
            val name = jobs.status(id, "pc")!!.files.single().name
            assertTrue(name.endsWith("_01.jpg"), name)
        } finally { java.util.Locale.setDefault(before) }
    }

    @Test
    fun `files are named after when the request started, without the id`() {
        val jobs = jobs()
        val id = jobs.start(2, 0)!!
        writeFile(jobs, id, "jpg", 1)
        writeFile(jobs, id, "dng", 1)
        val names = jobs.status(id, "pc")!!.files.map { it.name }
        assertEquals(2, names.size)
        assertTrue(names[0].matches(Regex("IMG_\\d{8}_\\d{6}_01\\.jpg")), names[0])
        assertTrue(names[1].endsWith("_02.dng"), names[1])
        assertEquals(names[0], jobs.publicName(jobs.file(id, "pc", 0)!!))
        assertNull(jobs.file(id, "pc", 2))
    }

    @Test
    fun `a file still being written isn't offered`() {
        val jobs = jobs()
        val id = jobs.start(1, 0)!!
        val part = jobs.newFile(id, "jpg")!!
        part.writeBytes(ByteArray(5))
        assertTrue(jobs.status(id, "pc")!!.files.isEmpty())
        assertNull(jobs.file(id, "pc", 0))
    }

    @Test
    fun `a photo cut short isn't over while a picture it took is still being written`() {
        val jobs = jobs()
        val id = jobs.start(2, 0)!!
        val part = jobs.newFile(id, "jpg")!!
        part.writeBytes(ByteArray(5))
        jobs.fail(id, "interrupted", "The camera was busy with something else")
        assertEquals("capturing", jobs.status(id, "pc")!!.state)
        jobs.fileDone(id, part)
        val status = jobs.status(id, "pc")!!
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
        assertEquals("failed", jobs.status(lost, "pc")!!.state)
        assertFalse(part.exists())
        val stuck = jobs.start(1, 0)!!
        jobs.newFile(stuck, "jpg")
        jobs.fail(stuck, "timeout", "The phone took too long")
        now += StillJobs.WRITE_MS
        assertEquals("failed", jobs.status(stuck, "pc")!!.state)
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
        assertEquals(8L, next.file(ids[7], "pc", 0)!!.length())
        assertTrue(next.waiting("pc").all { it.state == "done" && it.files.single().name.matches(Regex("IMG_\\d{8}_\\d{6}_01\\.jpg")) })
        next.forget(ids[0], "pc")
        assertEquals(7, jobs().waiting("pc").size)
    }

    @Test
    fun `photos nobody comes for go after a month, and requests that left nothing after ten minutes`() {
        val jobs = jobs()
        val kept = jobs.start(1, 0)!!.also { writeFile(jobs, it, "jpg", 1); jobs.finish(it) }
        val empty = jobs.start(1, 0)!!.also { jobs.fail(it, "failed", "") }
        now += StillJobs.EMPTY_MS + 1
        assertEquals(listOf(kept), jobs.waiting("pc").map { it.id })
        assertNull(jobs.status(empty, "pc"))
        now += StillJobs.KEEP_MS
        assertTrue(jobs.waiting("pc").isEmpty())
        assertNull(jobs.status(kept, "pc"))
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
        val rev = jobs.status(id, "pc")!!.rev
        val pool = java.util.concurrent.Executors.newFixedThreadPool(2)
        try {
            val status = pool.submit<StillStatus?> { jobs.status(id, "pc", rev, 20_000) }
            val file = pool.submit<File?> { jobs.file(id, "pc", 0, 20_000) }
            Thread.sleep(50)
            assertFalse(status.isDone || file.isDone)
            writeFile(jobs, id, "jpg", 7)
            assertEquals(1, status.get(5, java.util.concurrent.TimeUnit.SECONDS)!!.files.size)
            assertEquals(7L, file.get(5, java.util.concurrent.TimeUnit.SECONDS)!!.length())
            // An older revision is answered at once, and a photo that's over has no more files to wait for
            jobs.finish(id)
            assertEquals("done", jobs.status(id, "pc", rev, 20_000)!!.state)
            assertNull(jobs.file(id, "pc", 1, 20_000))
        } finally {
            pool.shutdownNow()
        }
    }

    @Test
    fun `nobody waits on for a computer that went away`() {
        val jobs = jobs()
        val id = jobs.start(1, 0)!!
        assertNull(jobs.file(id, "pc", 0, 20_000) { false })
        assertNotNull(jobs.status(id, "pc", jobs.status(id, "pc")!!.rev, 20_000) { false })
    }

    @Test
    fun `forgetting a request deletes its files`() {
        val jobs = jobs()
        val id = jobs.start(1, 0)!!
        val file = writeFile(jobs, id, "jpg", 3)
        jobs.finish(id)
        assertFalse(jobs.forget(id, "pc"), "it was over: nothing to cancel")
        assertFalse(file.exists())
        assertNull(jobs.status(id, "pc"))
        assertFalse(jobs.forget(id, "pc"), "an id that's gone is fine")
    }

    @Test
    fun `forgetting a request still shooting cancels it, its files and the ones that come late`() {
        val jobs = jobs()
        val id = jobs.start(3, 0)!!
        val first = writeFile(jobs, id, "jpg", 3)
        val writing = jobs.newFile(id, "jpg")!!
        writing.writeBytes(ByteArray(2))
        assertTrue(jobs.forget(id, "pc"), "it was still shooting")
        assertFalse(first.exists())
        assertNull(jobs.status(id, "pc"))
        assertNull(jobs.active())
        // A file being written when the computer forgot it never becomes one
        jobs.fileDone(id, writing)
        assertFalse(writing.exists())
        assertFalse(File(writing.path.removeSuffix(".part")).exists())
        // and the shots still queued have nowhere to go
        assertNull(jobs.newFile(id, "jpg"))
        jobs.shotTaken(id)
        jobs.finish(id)
        assertNull(jobs.status(id, "pc"))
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
        assertEquals("capturing", jobs.status(id, "pc")!!.state)
        now += 1
        val status = jobs.status(id, "pc")!!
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
        assertEquals("done", jobs.status(done, "pc")!!.state)
        val open = jobs.start(1, 0)!!
        now += 60 * 60_000L
        assertNull(jobs.expireOverdue())
        assertEquals(open, jobs.active())
    }

    @Test
    fun `a removed computer's photos go, and nobody else's`() {
        val jobs = jobs()
        fun paired(id: String) = PairedComputer(id, id, "token of $id", 0)
        val both = PairedComputerList(listOf(paired("a"), paired("b")))
        val taken = both.computers.map { computer ->
            jobs.start(1, 0, owner = KeptPhotos.owner(computer.id))!!.also { writeFile(jobs, it, "jpg", 4); jobs.finish(it) }
        }
        val shooting = jobs.start(3, 0, owner = KeptPhotos.owner("a"))!!
        val late = jobs.newFile(shooting, "jpg")!!.also { it.writeBytes(ByteArray(4)) }
        val stopped = mutableListOf<String>()
        KeptPhotos.onCancelled = { stopped += it }
        try {
            // Paired again under a new token it's still the same computer
            KeptPhotos.forget(jobs, both, both.withAdded(paired("a").copy(token = "new")))
            assertEquals(2, jobs.waiting(KeptPhotos.owner("a")).size)
            KeptPhotos.forget(jobs, both, both.without("a"))
        } finally { KeptPhotos.onCancelled = null }
        jobs.fileDone(shooting, late)
        assertEquals(listOf(shooting), stopped)
        assertEquals(emptyList<String>(), jobs.waiting(KeptPhotos.owner("a")).map { it.id })
        assertEquals(listOf(taken[1]), jobs.waiting(KeptPhotos.owner("b")).map { it.id })
        assertEquals(listOf(KeptPhotos.owner("b")), dir.list()!!.toList())
    }

    @Test
    fun `photos wait for the computer they were taken for`() {
        val jobs = jobs()
        val cert = "ab".repeat(32)
        var paired = PairedComputerList(listOf(PairedComputer("pc", "Desk", "t1", 0)))
        fun pair(token: String, old: String) {
            val before = paired
            val hash = PairCode.tokenHash(token)
            val claim = PairClaim("pc", hash, samePairingProof(old, "phone", cert, "pc", hash))
            paired = before.withPaired(PairedComputer("id of $token", "Desk", token, 0, sentId = "pc"), before.provenBy(claim, "phone", cert))
            KeptPhotos.forget(jobs, before, paired)
        }
        fun waitingFor(token: String) = jobs.waiting(KeptPhotos.owner(paired.matchToken(token)!!.id)).map { it.id }
        val photo = jobs.start(1, 0, owner = KeptPhotos.owner("pc"))!!.also { writeFile(jobs, it, "jpg", 4); jobs.finish(it) }
        pair("t2", old = "not its token")
        assertEquals(listOf(photo), waitingFor("t1"))
        assertEquals(emptyList<String>(), waitingFor("t2"))
        pair("t3", old = "t1")
        assertEquals(listOf(photo), waitingFor("t3"))
        assertNull(paired.matchToken("t1"))
    }

    @Test
    fun `photos nobody came for are gone from a phone that only starts the app`() {
        val id = jobs().let { jobs -> jobs.start(1, 0)!!.also { writeFile(jobs, it, "jpg", 4); jobs.finish(it) } }
        val file = dir.walk().first { it.isFile }.apply { setLastModified(now) }
        assertEquals(listOf(id), jobs().waiting("pc").map { it.id })
        now += StillJobs.KEEP_MS + 1
        jobs()
        assertFalse(file.exists() || File(dir, "pc").exists())
    }

    @Test
    fun `a computer only gets to its own photos`() {
        val jobs = jobs()
        val id = jobs.start(1, 0)!!
        writeFile(jobs, id, "jpg", 4)
        jobs.finish(id)
        assertNull(jobs.status(id, "other"))
        assertNull(jobs.file(id, "other", 0))
        assertFalse(jobs.forget(id, "other"))
        assertEquals(StillJobs.Start.CANCELLED, jobs.start(id, "other", 1, 0))
        assertNotNull(jobs.file(id, "pc", 0))
        assertTrue(KeptPhotos.owner("a.b") != KeptPhotos.owner("ab"))
    }

    @Test
    fun `a photo cancelled before it was asked for isn't taken`() {
        val jobs = jobs()
        val id = jobs.newId()
        jobs.forget(id, "pc")
        assertEquals(StillJobs.Start.CANCELLED, jobs.start(id, "pc", 1, 0))
    }

    @Test
    fun `a photo whose picture is still being written is on the list`() {
        val jobs = jobs()
        val id = jobs.start(1, 0)!!
        val part = jobs.newFile(id, "jpg")!!.also { it.writeBytes(ByteArray(4)) }
        jobs.fail(id, "interrupted", "x")
        assertEquals(listOf(id), jobs.waiting("pc").map { it.id })
        jobs.forget(id, "pc")
        jobs.fileDone(id, part)
        assertTrue(dir.walk().none { it.isFile })
    }
}
