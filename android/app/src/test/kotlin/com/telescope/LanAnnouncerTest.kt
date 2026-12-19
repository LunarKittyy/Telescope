package com.telescope

import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test

class LanAnnouncerTest {
    private fun bytes(s: String) = s.toByteArray(Charsets.UTF_8).size

    @Test
    fun `serviceName preserves short names and truncates long UTF-8 names to 63 bytes without splitting characters`() {
        assertEquals("Telescope Pixel 8 Pro", LanAnnouncer.serviceName("Pixel 8 Pro"), "short name")

        val longName = LanAnnouncer.serviceName("Marie-Christine's work phone for the Thursday evening classes")
        assertEquals(63, bytes(longName), "ASCII truncated to 63 bytes")
        assertTrue(longName.startsWith("Telescope Marie-Christine"))

        for (phone in listOf("小明的华为手机".repeat(4), "📷".repeat(30), "ab" + "é".repeat(40))) {
            val name = LanAnnouncer.serviceName(phone)
            assertTrue(bytes(name) <= 63, name)
            assertEquals(name, String(name.toByteArray(Charsets.UTF_8), Charsets.UTF_8), "no broken character in $name")
            assertTrue(phone.startsWith(name.removePrefix("Telescope ")), name)
        }
    }
}
