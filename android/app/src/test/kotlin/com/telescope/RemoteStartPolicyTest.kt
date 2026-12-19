package com.telescope

import androidx.core.app.NotificationManagerCompat
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertFalse
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test

class RemoteStartPolicyTest {
    @Test
    fun `remote start policy gates background notifications, channel importance, and refusal code`() {
        assertFalse(RemoteStartPolicy.allowed(foreground = false, notificationsShown = false), "background without notifications")
        assertTrue(RemoteStartPolicy.allowed(foreground = false, notificationsShown = true), "background with notifications")
        assertTrue(RemoteStartPolicy.allowed(foreground = true, notificationsShown = false), "foreground without notifications")
        assertTrue(RemoteStartPolicy.allowed(foreground = true, notificationsShown = true), "foreground with notifications")

        assertFalse(RemoteStartPolicy.channelShown(NotificationManagerCompat.IMPORTANCE_NONE), "disabled channel")
        assertTrue(RemoteStartPolicy.channelShown(NotificationManagerCompat.IMPORTANCE_LOW), "low importance channel")
        assertTrue(RemoteStartPolicy.channelShown(null), "missing channel defaults shown")
        assertFalse(RemoteStartPolicy.allowed(foreground = false, notificationsShown = RemoteStartPolicy.channelShown(0)), "disabled channel refuses background")
        assertEquals("start_refused", RemoteStartPolicy.REFUSED, "refusal code")
    }
}
