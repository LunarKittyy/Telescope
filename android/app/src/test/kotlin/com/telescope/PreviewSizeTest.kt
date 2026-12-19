package com.telescope

import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Test

class PreviewSizeTest {
    private val offered = listOf(
        (4032 to 3024), (3840 to 2160), (2560 to 1440), (1920 to 1080), (1280 to 720), (960 to 540), (640 to 480),
    )
    private val uhd = (3840 to 2160)

    @Test
    fun `picks nearest matching-aspect preview size without upscaling across screen sizes and rotations`() {
        assertEquals(1920 to 1080, PreviewSize.pick(uhd, offered, 1080, 2400), "4K on FHD")
        assertEquals(2560 to 1440, PreviewSize.pick(uhd, offered, 1440, 3200), "4K on QHD")
        assertEquals(1920 to 1080, PreviewSize.pick(uhd, offered - (2560 to 1440), 1440, 3040), "quarter short when closest")
        assertEquals(1920 to 1080, PreviewSize.pick(1920 to 1080, offered, 1080, 2400), "FHD on FHD")
        assertEquals(1920 to 1080, PreviewSize.pick(1920 to 1080, offered, 1440, 3040), "FHD on QHD")
        assertEquals(PreviewSize.pick(uhd, offered, 1080, 2400), PreviewSize.pick(uhd, offered, 2400, 1080), "screen rotation invariant")
        assertEquals(1080 to 1920, PreviewSize.pick(2160 to 3840, listOf(1080 to 1920, 2160 to 3840), 1080, 2400), "portrait stream")
        assertEquals(960 to 540, PreviewSize.pick(uhd, offered, 360, 640), "small screen downscales")
        assertEquals(1920 to 1080, PreviewSize.pick(1920 to 1080, listOf(3840 to 2160, 1920 to 1080), 360, 640), "never picks larger than stream")
    }

    @Test
    fun `keeps stream size when no matching aspect, screen is zero, or offered list is empty`() {
        assertEquals(uhd, PreviewSize.pick(uhd, listOf(4032 to 3024, 1600 to 1200, 640 to 480), 1080, 2400), "no matching aspect")
        assertEquals(uhd, PreviewSize.pick(uhd, offered, 0, 0), "zero screen")
        assertEquals(uhd, PreviewSize.pick(uhd, emptyList(), 1080, 2400), "empty list")
    }
}
