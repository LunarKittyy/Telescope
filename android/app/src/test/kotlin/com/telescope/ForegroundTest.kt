package com.telescope

import android.content.pm.ServiceInfo
import android.os.Build
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertFalse
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test

class ForegroundTest {
    @Test
    fun `foreground service types and Android 11+ microphone permission rules`() {
        assertEquals(ServiceInfo.FOREGROUND_SERVICE_TYPE_CAMERA, Foreground.types(false), "camera alone without mic")
        assertEquals(
            ServiceInfo.FOREGROUND_SERVICE_TYPE_CAMERA or ServiceInfo.FOREGROUND_SERVICE_TYPE_MICROPHONE,
            Foreground.types(true),
            "mic added when allowed",
        )
        assertTrue(Foreground.micInForce(Build.VERSION_CODES.Q, false), "pre-Android 11 needs no mic permission")
        assertFalse(Foreground.micInForce(Build.VERSION_CODES.R, false), "Android 11+ refuses without mic permission")
        assertTrue(Foreground.micInForce(Build.VERSION_CODES.R, true), "Android 11+ allows with mic permission")
    }
}
