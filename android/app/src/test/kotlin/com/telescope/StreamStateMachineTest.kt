package com.telescope

import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertFalse
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test

class StreamStateMachineTest {

    @Test
    fun `starts idle, reports isStreaming only in Streaming, and records transitions, errors, and timestamps`() {
        var now = 1_000L
        val m = StreamStateMachine(now = { now })
        assertEquals(StreamState.Idle, m.state, "initial state")
        assertFalse(m.isStreaming, "initially not streaming")
        assertTrue(m.recentTransitions().isEmpty(), "empty initial history")

        now = 42L
        val t = m.transition(StreamState.StartingServer, "onStartCommand")
        assertEquals(StreamState.Idle, t.from)
        assertEquals(StreamState.StartingServer, t.to)
        assertEquals("onStartCommand", t.op)
        assertEquals(42L, t.timestampMs, "injected clock")
        assertEquals(StreamState.StartingServer, m.state)

        val errMachine = StreamStateMachine()
        errMachine.transition(StreamState.Failed, "openCamera", RuntimeException("boom"))
        assertEquals("RuntimeException: boom", errMachine.recentTransitions().single().error, "formatted error")

        val states = StreamStateMachine()
        for (s in StreamState.entries) {
            states.transition(s, "op")
            assertEquals(s == StreamState.Streaming, states.isStreaming, "isStreaming for $s")
        }
    }

    @Test
    fun `startup failure and stop-during-startup sequences never report Streaming`() {
        val failed = StreamStateMachine()
        failed.transition(StreamState.StartingServer, "onStartCommand")
        failed.transition(StreamState.OpeningCamera, "onStartCommand")
        failed.transition(StreamState.ConfiguringSession, "openCamera.onOpened")
        failed.transition(StreamState.Failed, "createLegacySession.onConfigureFailed")
        assertEquals(StreamState.Failed, failed.state)
        assertFalse(failed.isStreaming)
        assertTrue(failed.recentTransitions().none { it.to == StreamState.Streaming }, "failed sequence never streamed")

        val stopped = StreamStateMachine()
        stopped.transition(StreamState.StartingServer, "onStartCommand")
        stopped.transition(StreamState.OpeningCamera, "onStartCommand")
        stopped.transition(StreamState.Stopping, "stopStreaming")
        stopped.transition(StreamState.Idle, "stopStreaming")
        assertEquals(StreamState.Idle, stopped.state)
        assertFalse(stopped.isStreaming)
    }

    @Test
    fun `recovering a lens switch returns to Streaming on success`() {
        val m = StreamStateMachine()
        m.transition(StreamState.Streaming, "startRepeating")
        m.transition(StreamState.Recovering, "switchCameraTo")
        assertFalse(m.isStreaming)
        m.transition(StreamState.Streaming, "startRepeating")
        assertTrue(m.isStreaming)
    }

    @Test
    fun `record logs non-fatal self-transitions with or without errors while preserving state`() {
        val m = StreamStateMachine()
        m.transition(StreamState.Streaming, "startRepeating")
        val r = m.record("applyExposure", IllegalStateException("session closed"))
        assertEquals(StreamState.Streaming, m.state)
        assertTrue(m.isStreaming)
        assertEquals(StreamState.Streaming, r.from)
        assertEquals(StreamState.Streaming, r.to)
        assertEquals("applyExposure", r.op)
        assertEquals("IllegalStateException: session closed", r.error)
        assertEquals(r, m.recentTransitions().last())

        m.record("applyExposure")
        val last = m.recentTransitions().last()
        assertEquals("applyExposure", last.op)
        assertEquals(null, last.error)
    }

    @Test
    fun `bounded history drops oldest entries for both transitions and recorded events`() {
        val rec = StreamStateMachine()
        repeat(StreamStateMachine.MAX_HISTORY + 5) { i -> rec.record("op$i") }
        val recRecent = rec.recentTransitions()
        assertEquals(StreamStateMachine.MAX_HISTORY, recRecent.size, "record history bound")
        assertEquals("op5", recRecent.first().op)
        assertEquals("op${StreamStateMachine.MAX_HISTORY + 4}", recRecent.last().op)

        val trans = StreamStateMachine()
        repeat(StreamStateMachine.MAX_HISTORY + 5) { i -> trans.transition(StreamState.Recovering, "op$i") }
        val transRecent = trans.recentTransitions()
        assertEquals(StreamStateMachine.MAX_HISTORY, transRecent.size, "transition history bound")
        assertEquals("op5", transRecent.first().op)
        assertEquals("op${StreamStateMachine.MAX_HISTORY + 4}", transRecent.last().op)
    }

    @Test
    fun `every state with a session to take down holds one`() {
        val holding = StreamState.values().filter { it.holdsSession }.toSet()
        assertEquals(setOf(StreamState.StartingServer, StreamState.OpeningCamera, StreamState.ConfiguringSession,
            StreamState.Streaming, StreamState.Recovering), holding)
    }

    @Test
    fun `preview stays attached while stream runs or recovers and closes on stop, failure, or new run`() {
        for (state in listOf(StreamState.OpeningCamera, StreamState.ConfiguringSession, StreamState.Streaming, StreamState.Recovering)) {
            assertFalse(previewLost(attachedRun = 3, run = 3, state = state), "kept in $state")
        }
        assertTrue(previewLost(attachedRun = 3, run = 3, state = StreamState.Idle), "lost on Idle")
        assertTrue(previewLost(attachedRun = 3, run = 3, state = StreamState.Failed), "lost on Failed")
        assertTrue(previewLost(attachedRun = 3, run = 4, state = StreamState.Streaming), "lost on new run")
    }
}
