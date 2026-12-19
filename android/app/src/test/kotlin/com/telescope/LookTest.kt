package com.telescope

import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Test

// The desktop writes no look until one is picked and reads a missing or unknown one as Dark; the phone follows that rule
class LookTest {
    @Test
    fun `saved looks round-trip and missing or unknown values default to Dark`() {
        assertEquals(Look.DARK, Look.of(null), "null defaults to Dark")
        assertEquals(Look.DARK, Look.DEFAULT, "default is Dark")
        assertEquals(Look.DARK, Look.of("blue"), "unknown defaults to Dark")
        Look.entries.forEach { assertEquals(it, Look.of(it.key), "round-trip ${it.key}") }
    }

    @Test
    fun `waitingNotificationNeedsRefresh refreshes unless covered by a shared stream notification`() {
        assertEquals(true, Look.waitingNotificationNeedsRefresh(streaming = true, streamCovered = false), "separate stream notification")
        assertEquals(false, Look.waitingNotificationNeedsRefresh(streaming = true, streamCovered = true), "shared notification")
        assertEquals(true, Look.waitingNotificationNeedsRefresh(streaming = false, streamCovered = false), "waiting alone")
    }
}
