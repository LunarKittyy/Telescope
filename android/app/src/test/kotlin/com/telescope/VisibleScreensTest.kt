package com.telescope

import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertFalse
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test

class VisibleScreensTest {
    private var ups = 0
    private var downs = 0
    private val screens = VisibleScreens({ ups++ }, { downs++ })

    @Test
    fun `tracks overlapping screens, releases on last stop, and ignores stray stops`() {
        screens.stopped()
        assertEquals(0, downs, "stray stop does nothing")

        screens.started()  // main
        screens.started()  // settings starts before main stops
        screens.stopped()
        assertEquals(1, ups, "single up callback")
        assertEquals(0, downs, "still held while one screen visible")
        assertTrue(screens.any())

        screens.stopped()
        assertEquals(1, downs, "releases when last screen stops")
        assertFalse(screens.any())
    }
}
