package com.telescope

import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertFalse
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test

class PreviewRecoveryTest {
    @Test
    fun `preview results between still frames cannot release the hold`() {
        val recovery = PreviewRecovery()
        recovery.start()
        assertFalse(recovery.result(10, ready = true, tag = recovery.requestTag()))
        assertFalse(recovery.timeout(100_000))
        assertFalse(recovery.keep(10, key = true))
        recovery.resume(100_000)
        assertFalse(recovery.result(20, ready = false, tag = recovery.requestTag()))
        assertFalse(recovery.keep(20))
        assertTrue(recovery.result(30, ready = true, tag = recovery.requestTag()))
        assertFalse(recovery.keep(20))
        assertTrue(recovery.keep(30))
    }

    @Test
    fun `searching, missing AE metadata, or an absent capture callback releases at the cap`() {
        val recovery = PreviewRecovery()
        recovery.start()
        recovery.resume(5_000)
        assertFalse(recovery.result(40, ready = false, tag = recovery.requestTag()), "searching does not release")
        assertFalse(recovery.timeout(5_000 + PreviewRecovery.MAX_MS - 1), "before cap")
        assertTrue(recovery.timeout(5_000 + PreviewRecovery.MAX_MS), "at cap")
        assertFalse(recovery.keep(39), "frame before cap timestamp")
        assertTrue(recovery.keep(40), "frame at cap timestamp")
        assertFalse(recovery.timeout(10_000), "timeout fires once")

        val absent = PreviewRecovery()
        absent.start()
        absent.resume(0)
        assertTrue(absent.timeout(PreviewRecovery.MAX_MS), "absent callback releases at cap")
        assertTrue(absent.keep(1), "keeps frame after absent-callback release")
    }

    @Test
    fun `H264 resumes at a fresh keyframe and keeps dependent frames afterwards`() {
        val recovery = PreviewRecovery()
        recovery.start()
        recovery.resume(0)
        assertTrue(recovery.result(100, ready = true, tag = recovery.requestTag()))
        assertTrue(recovery.requestKeyframe(0))
        assertFalse(recovery.keep(99, key = true))
        assertFalse(recovery.requestKeyframe(249))
        assertTrue(recovery.requestKeyframe(250))
        assertFalse(recovery.keep(100, key = false))
        assertTrue(recovery.keep(101, key = true))
        assertTrue(recovery.keep(102, key = false))
        assertFalse(recovery.requestKeyframe(500))
        recovery.start()
        recovery.resume(0)
        recovery.timeout(PreviewRecovery.MAX_MS)
        assertFalse(recovery.keep(null, key = false))
        assertTrue(recovery.keep(null, key = true))
    }

    @Test
    fun `earlier timeouts and stale preview tags cannot release or converge the current shot`() {
        val timeoutCase = PreviewRecovery()
        timeoutCase.start()
        timeoutCase.resume(0)
        timeoutCase.start()
        assertFalse(timeoutCase.timeout(PreviewRecovery.MAX_MS), "earlier timeout ignored before resume")
        timeoutCase.resume(2_000)
        assertFalse(timeoutCase.timeout(PreviewRecovery.MAX_MS), "earlier timeout ignored after new resume")
        assertTrue(timeoutCase.timeout(2_000 + PreviewRecovery.MAX_MS), "current shot timeout fires")

        val tagCase = PreviewRecovery()
        tagCase.start()
        val beforeRestore = tagCase.requestTag()
        tagCase.resume(0)
        assertFalse(tagCase.result(10, ready = true, tag = beforeRestore), "pre-restore tag rejected")
        val previousShot = tagCase.requestTag()
        tagCase.start()
        tagCase.resume(10)
        assertFalse(tagCase.result(20, ready = true, tag = previousShot), "previous shot tag rejected")
        assertTrue(tagCase.result(30, ready = true, tag = tagCase.requestTag()), "current restored tag converges")
    }

    @Test
    fun `reset clears hold and restore requirement, and ordinary photos only restore after abort or hold`() {
        val recovery = PreviewRecovery()
        assertFalse(recovery.restoreRequired(aborted = false), "idle no abort")
        assertTrue(recovery.restoreRequired(aborted = true), "idle aborted")
        recovery.start()
        assertTrue(recovery.restoreRequired(aborted = false), "holding requires restore")
        recovery.reset()
        assertFalse(recovery.holding, "reset clears hold")
        assertTrue(recovery.keep(1, key = false), "reset clears keyframe requirement")
        assertFalse(recovery.timeout(100_000), "reset clears timeout")
        assertFalse(recovery.restoreRequired(aborted = false), "reset clears restore requirement")
    }

    @Test
    fun `recovery keeps one uptime deadline until a rebuilt session restarts it`() {
        val recovery = PreviewRecovery()
        recovery.start()
        val uptime = 5_000L
        val deadline = recovery.resume(uptime)!!
        assertEquals(uptime + PreviewRecovery.MAX_MS, deadline, "initial deadline")
        assertEquals(deadline, recovery.resume(uptime + 300), "resume does not extend deadline")
        assertFalse(recovery.timeout(deadline - 1), "before deadline")
        assertTrue(recovery.timeout(deadline), "at deadline")
        assertTrue(recovery.keep(1), "keeps after deadline")

        val rebuilt = PreviewRecovery()
        rebuilt.start()
        rebuilt.resume(0)
        rebuilt.restartDeadline()
        assertEquals(10_000 + PreviewRecovery.MAX_MS, rebuilt.resume(10_000), "rebuilt session gets fresh deadline")
    }

    @Test
    fun `missing keyframes hit a fixed rebuild deadline unless cancelled by a keyframe or new photo`() {
        val recovery = PreviewRecovery()
        recovery.start()
        recovery.resume(0)
        recovery.timeout(PreviewRecovery.MAX_MS)
        assertTrue(recovery.requestKeyframe(1_500), "first sync request")
        val deadline = recovery.keyframeDeadline()!!
        assertTrue(recovery.requestKeyframe(2_000), "repeated sync request")
        assertEquals(deadline, recovery.keyframeDeadline(), "deadline fixed across repeated requests")
        assertFalse(recovery.keep(null, key = false), "non-keyframe rejected while waiting")
        assertFalse(recovery.keyframeTimeout(deadline - 1), "before keyframe deadline")
        assertTrue(recovery.keyframeTimeout(deadline), "at keyframe deadline")
        recovery.reset()
        assertTrue(recovery.keep(null, key = false), "reset clears keyframe wait")

        val cancelled = PreviewRecovery()
        cancelled.start()
        cancelled.resume(0)
        cancelled.timeout(PreviewRecovery.MAX_MS)
        cancelled.requestKeyframe(1_500)
        assertTrue(cancelled.keep(null, key = true), "keyframe arrives")
        assertFalse(cancelled.keyframeTimeout(3_000), "keyframe cancels timeout")
        cancelled.start()
        cancelled.resume(3_000)
        cancelled.timeout(4_500)
        cancelled.requestKeyframe(4_500)
        cancelled.start()
        assertFalse(cancelled.keyframeTimeout(6_000), "new photo cancels older keyframe timeout")
    }

    @Test
    fun `focus settle targets exclude the phone preview throughout a manual burst`() {
        val recovery = PreviewRecovery()
        assertEquals(listOf("stream", "phone"), recovery.targets(listOf("stream", "phone"), "phone"))
        recovery.start()
        repeat(3) { assertEquals(listOf("stream"), recovery.targets(listOf("stream", "phone"), "phone")) }
        recovery.resume(0)
        assertEquals(listOf("stream"), recovery.targets(listOf("stream", "phone"), "phone"))
        recovery.timeout(PreviewRecovery.MAX_MS)
        assertEquals(listOf("stream", "phone"), recovery.targets(listOf("stream", "phone"), "phone"))
    }
}
