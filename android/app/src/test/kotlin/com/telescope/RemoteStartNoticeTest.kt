package com.telescope

import org.junit.jupiter.api.Assertions.assertFalse
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test

class RemoteStartNoticeTest {

    @Test
    fun `announces each remote start once when streaming and stays silent for local or not-yet-streaming starts`() {
        val notice = RemoteStartNotice()
        notice.started(remotely = true)
        assertFalse(notice.take(streaming = false), "not yet streaming")
        assertTrue(notice.take(streaming = true), "first remote start announced")
        assertFalse(notice.take(streaming = true), "announced once only")
        assertFalse(notice.take(streaming = true), "still silent")

        notice.started(remotely = false)
        assertFalse(notice.take(streaming = true), "local start not announced")

        notice.started(remotely = true)
        assertTrue(notice.take(streaming = true), "subsequent remote start announced again")
    }
}
