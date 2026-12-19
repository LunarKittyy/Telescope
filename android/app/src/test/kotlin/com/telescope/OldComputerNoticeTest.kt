package com.telescope

import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertNull
import org.junit.jupiter.api.Test

class OldComputerNoticeTest {
    @Test
    fun `notice stays hidden until a knock, shows named or unnamed knocks, and expires after SHOW_MS`() {
        var now = 0L
        val notice = OldComputerNotice { now }
        assertNull(notice.current(), "hidden initially")
        notice.knocked("Desk")
        assertEquals("Desk", notice.current(), "named knock")
        now = OldComputerNotice.SHOW_MS
        assertEquals("Desk", notice.current(), "still visible at SHOW_MS")
        now += 1
        assertNull(notice.current(), "expired past SHOW_MS")
        notice.knocked(null)
        assertEquals("", notice.current(), "unnamed knock shows empty string")
    }
}
