package com.telescope

import org.junit.jupiter.api.Assertions.assertFalse
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test

class PendingUpdateTest {
    @Test
    fun `pending update resumes only when allowed and idle, and streamBusy tracks pending or active starts`() {
        assertTrue(shouldResumePendingUpdate(true, true, false), "allowed and idle")
        assertFalse(shouldResumePendingUpdate(true, true, true), "waits while streaming")
        assertFalse(shouldResumePendingUpdate(true, false, false), "waits for permission")
        assertFalse(shouldResumePendingUpdate(false, true, false), "nothing pending")

        assertTrue(streamBusy(StreamState.Idle, true), "busy while accepted start pending")
        assertTrue(streamBusy(StreamState.StartingServer, false), "busy while starting")
        assertFalse(streamBusy(StreamState.Idle, false), "idle not busy")
        assertFalse(streamBusy(StreamState.Failed, false), "failed not busy")
    }
}
