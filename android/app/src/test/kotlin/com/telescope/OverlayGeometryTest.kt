package com.telescope

import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertNotNull
import org.junit.jupiter.api.Assertions.assertNull
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test

class GuideGeometryTest {
    private val box = GuideGeometry.Box(0f, 300f, 1080f, 1500f)

    @Test
    fun `the picture's box follows PreviewTransform`() {
        // A 1080x1920 picture in a 1080x2400 view: 1920 tall, centred
        val t = PreviewTransform.compute(1080f, 2400f, 1920f, 1080f, 90, 0, false)
        val b = GuideGeometry.pictureBox(1080f, 2400f, t)
        assertEquals(0f, b.left, 0.01f)
        assertEquals(1080f, b.right, 0.01f)
        assertEquals(240f, b.top, 0.01f)
        assertEquals(2160f, b.bottom, 0.01f)
    }

    @Test
    fun `a sideways display swaps the box's sides`() {
        val t = PreviewTransform.Result(1f, 0.5f, 90f)
        val b = GuideGeometry.pictureBox(1000f, 2000f, t)
        assertEquals(1000f, b.width, 0.01f)  // scaleY * viewH
        assertEquals(1000f, b.height, 0.01f)  // scaleX * viewW
        assertEquals(500f, b.centreX, 0.01f)
        assertEquals(1000f, b.centreY, 0.01f)
    }

    @Test
    fun `each guide draws its own lines inside the picture's box`() {
        // (guides, the number of coordinates, and spot checks: index to value)
        val cases = listOf(
            Triple(setOf(Guide.THIRDS), 16, mapOf(0 to 360.5f, 1 to 300f, 2 to 360.5f, 3 to 1500f, 5 to 700.5f)),  // two lines each way
            Triple(setOf(Guide.CENTRE), 8, mapOf(0 to 540.5f, 5 to 900.5f)),  // one line each way through the middle
            Triple(setOf(Guide.SAFE_AREA), 16, mapOf(0 to 54f, 1 to 360f, 2 to 1026f)),  // a rectangle at 90 percent
            Triple(emptySet<Guide>(), 0, emptyMap()),
        )
        for ((guides, count, spots) in cases) {
            val s = GuideGeometry.segments(guides, box)
            assertEquals(count, s.size, "$guides")
            for ((at, value) in spots) assertEquals(value, s[at], 0.01f, "$guides at $at")
        }
    }
}

class LevelFilterTest {
    @Test
    fun `a first reading shows as it is`() {
        val f = LevelFilter()
        val shown = f.update(12.0, 0.0)!!
        assertEquals(12.0, shown.roll, 1e-9)
        assertEquals(12.0, shown.deviation, 1e-9)
        assertTrue(!shown.level)
    }

    @Test
    fun `near level snaps to level and stays level a little longer`() {
        val f = LevelFilter()
        assertTrue(f.update(0.3, 0.0)!!.level)
        assertEquals(0.0, f.update(0.3, 1.0)!!.roll, 1e-9)
        // 0.8 is past the way in but inside the way out
        assertTrue(f.update(0.8, 2.0)!!.level)
        assertTrue(!f.update(1.2, 3.0)!!.level)
        // and on the way back it has to be inside 0.5 again
        assertTrue(!f.update(0.8, 4.0)!!.level)
    }

    @Test
    fun `held across the horizon is level at a quarter turn`() {
        val f = LevelFilter()
        val shown = f.update(90.3, 0.0)!!
        assertTrue(shown.level)
        assertEquals(90.0, shown.roll, 1e-9)
        val tilted = LevelFilter().update(-84.0, 0.0)!!
        assertEquals(-84.0, tilted.roll, 1e-9)
        assertEquals(6.0, tilted.deviation, 1e-9)
        assertEquals(180.0, LevelFilter().update(179.8, 0.0)!!.roll, 1e-9)  // upside down is a quarter turn too
    }

    @Test
    fun `it follows slowly and the same whatever the reading rate`() {
        val slow = LevelFilter()
        slow.update(0.0, 0.0)
        val one = slow.update(20.0, 0.3)!!.deviation  // one time constant: about 63% of the way
        assertEquals(20.0 * (1 - Math.exp(-1.0)), one, 1e-6)
        val fast = LevelFilter()
        fast.update(0.0, 0.0)
        var v = 0.0
        for (i in 1..10) v = fast.update(20.0, 0.03 * i)!!.deviation
        assertEquals(one, v, 1e-6)
    }

    @Test
    fun `smoothing goes the short way round the circle`() {
        val f = LevelFilter()
        f.update(179.0, 0.0)
        val next = f.update(-179.0, 0.05)!!
        // 2 degrees apart across the seam, so it stays near 180 and doesn't swing through 0
        assertTrue(Math.abs(LevelMath.wrap(next.roll - 180.0)) < 3.0, "${next.roll}")
    }

    @Test
    fun `a camera pointing up or down has no horizon`() {
        val f = LevelFilter()
        f.update(5.0, 0.0)
        assertNull(f.update(null, 0.1))
        assertNull(f.update(Double.NaN, 0.2))
        // and it starts over after
        assertEquals(10.0, f.update(10.0, 0.3)!!.roll, 1e-9)
    }

    @Test
    fun `wrap keeps angles in range`() {
        assertEquals(-170.0, LevelMath.wrap(190.0), 1e-9)
        assertEquals(170.0, LevelMath.wrap(-190.0), 1e-9)
        assertEquals(0.0, LevelMath.wrap(720.0), 1e-9)
    }
}

class LevelTrackerTest {
    @Test
    fun `readings show once, go quiet, hide without a roll or a feed, and start again`() {
        val t = LevelTracker()
        assertNull(t.poll(null, null, 0.0))  // no feed means nothing
        val first = t.poll(1, 10.0, 0.0)
        assertNotNull(first)
        assertEquals(first, t.poll(1, 50.0, 0.1))  // the same reading again changes nothing
        assertNotNull(t.poll(1, 10.0, 1.4))
        assertNull(t.poll(1, 10.0, 1.6))  // gone quiet
        assertEquals(20.0, t.poll(2, 20.0, 2.0)!!.roll, 1e-9)  // a new reading starts again
        assertNull(t.poll(3, null, 2.1))  // a reading with no roll hides the line
    }
}

class LevelOnScreenTest {
    @Test
    fun `a level portrait phone with a sideways sensor draws a flat line`() {
        // The camera's frame has the horizon upright at roll -90 here; the picture is turned 90 clockwise to stand upright
        assertEquals(0.0, LevelMath.onScreen(-90.0, 90.0), 1e-9)
        assertEquals(0.0, LevelMath.onScreen(90.0, 270.0), 1e-9)
        assertEquals(-170.0, LevelMath.onScreen(170.0, 20.0), 1e-9)
        assertEquals(-12.0, LevelMath.onScreen(-12.0, 0.0), 1e-9)
    }

    @Test
    fun `the gauge turns with how the phone is held`() {
        // Held across either way, the horizon sits at a quarter turn on screen and the gauge turns to it; a small tilt stays a tilt
        assertEquals(listOf(0, 90, 180, 270), listOf(3.0, 88.0, -178.0, -92.0).map(LevelMath::quarter))
        // Across, the line's length follows the picture's height, which is then the person's width
        val box = GuideGeometry.Box(0f, 0f, 1000f, 600f)
        assertEquals(LevelMath.halfLine(box), LevelMath.halfLine(box, 180), 1e-3f)
        assertEquals(180f, LevelMath.halfLine(box, 90), 1e-3f)
    }

    @Test
    fun `a front camera mirrors the horizon roll so landscape turns and tilts match the screen`() {
        // Front camera (sensor 270) held upright, tilted 10 CW, landscape left, landscape right, and on a turned display
        val portrait = PictureOrientation.of(floatArrayOf(0f, 9.8f, 0f), LensLabel.FRONT, 270)!!.roll!!.toDouble()
        val tiltCw = PictureOrientation.of(floatArrayOf(-1.7f, 9.65f, 0f), LensLabel.FRONT, 270)!!.roll!!.toDouble()
        val left = PictureOrientation.of(floatArrayOf(9.8f, 0f, 0f), LensLabel.FRONT, 270)!!.roll!!.toDouble()
        val right = PictureOrientation.of(floatArrayOf(-9.8f, 0f, 0f), LensLabel.FRONT, 270)!!.roll!!.toDouble()
        assertEquals(0.0, LevelMath.onScreen(portrait, 270.0, front = true), 1e-6)
        assertTrue(LevelMath.onScreen(tiltCw, 270.0, front = true) < -5.0)
        assertEquals(90.0, LevelMath.onScreen(left, 270.0, front = true), 1e-6)
        assertEquals(90, LevelMath.quarter(LevelMath.onScreen(left, 270.0, front = true)))
        assertEquals(-90.0, LevelMath.onScreen(right, 270.0, front = true), 1e-6)
        assertEquals(270, LevelMath.quarter(LevelMath.onScreen(right, 270.0, front = true)))
        assertEquals(0.0, LevelMath.onScreen(left, 270.0, front = true, displayTurn = -90.0), 1e-6)
    }
}
