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
    fun `thirds are two lines each way`() {
        val s = GuideGeometry.segments(setOf(Guide.THIRDS), box)
        assertEquals(16, s.size)  // 4 lines of 4 numbers each way
        // the first pair: down at a third of the width, along at a third of the height
        assertEquals(360.5f, s[0], 0.01f)
        assertEquals(300f, s[1], 0.01f)
        assertEquals(360.5f, s[2], 0.01f)
        assertEquals(1500f, s[3], 0.01f)
        assertEquals(700.5f, s[5], 0.01f)  // 300 + 400
    }

    @Test
    fun `centre is one line each way through the middle`() {
        val s = GuideGeometry.segments(setOf(Guide.CENTRE), box)
        assertEquals(8, s.size)
        assertEquals(540.5f, s[0], 0.01f)
        assertEquals(900.5f, s[5], 0.01f)
    }

    @Test
    fun `safe area is a rectangle at 90 percent`() {
        val s = GuideGeometry.segments(setOf(Guide.SAFE_AREA), box)
        assertEquals(16, s.size)
        assertEquals(54f, s[0], 0.01f)  // left
        assertEquals(360f, s[1], 0.01f)  // top
        assertEquals(1026f, s[2], 0.01f)  // right
    }

    @Test
    fun `no guides draw nothing`() {
        assertEquals(0, GuideGeometry.segments(emptySet(), box).size)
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
    fun `a new reading shows, the same one again changes nothing`() {
        val t = LevelTracker()
        val first = t.poll(1, 10.0, 0.0)
        assertNotNull(first)
        assertEquals(first, t.poll(1, 50.0, 0.1))
    }

    @Test
    fun `readings gone quiet stop showing and a new one starts again`() {
        val t = LevelTracker()
        t.poll(1, 10.0, 0.0)
        assertNotNull(t.poll(1, 10.0, 1.4))
        assertNull(t.poll(1, 10.0, 1.6))
        assertEquals(20.0, t.poll(2, 20.0, 2.0)!!.roll, 1e-9)
    }

    @Test
    fun `no feed means nothing`() {
        assertNull(LevelTracker().poll(null, null, 5.0))
    }

    @Test
    fun `a reading with no roll hides the line`() {
        val t = LevelTracker()
        t.poll(1, 10.0, 0.0)
        assertNull(t.poll(2, null, 0.1))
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
}
