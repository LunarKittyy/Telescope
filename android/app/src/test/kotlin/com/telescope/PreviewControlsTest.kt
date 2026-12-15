package com.telescope

import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertFalse
import org.junit.jupiter.api.Assertions.assertNotNull
import org.junit.jupiter.api.Assertions.assertNull
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test
import kotlin.math.cos
import kotlin.math.sin

class PreviewTapTest {
    // What the TextureView's matrix does to a point of the picture: scale about the centre, then turn about it
    private fun forward(u: Float, v: Float, w: Float, h: Float, r: PreviewTransform.Result): Pair<Float, Float> {
        val sx = (u - 0.5f) * r.scaleX * w
        val sy = (v - 0.5f) * r.scaleY * h
        val a = Math.toRadians(r.rotateDegrees.toDouble())
        val x = sx * cos(a).toFloat() - sy * sin(a).toFloat()
        val y = sx * sin(a).toFloat() + sy * cos(a).toFloat()
        return (x + w / 2f) to (y + h / 2f)
    }

    @Test
    fun `fit leaves bars that don't focus`() {
        // A 1080x1920 upright picture in a 1080x2400 view: 240 px of black above and below
        val r = PreviewTransform.compute(1080f, 2400f, 1920f, 1080f, 90, 0, cover = false)
        assertNull(PreviewTransform.toPicture(540f, 100f, 1080f, 2400f, r))
        assertNull(PreviewTransform.toPicture(540f, 2350f, 1080f, 2400f, r))
        val mid = PreviewTransform.toPicture(540f, 1200f, 1080f, 2400f, r)!!
        assertEquals(0.5f, mid.first, 1e-4f)
        assertEquals(0.5f, mid.second, 1e-4f)
        val corner = PreviewTransform.toPicture(0f, 240f, 1080f, 2400f, r)!!
        assertEquals(0f, corner.first, 1e-4f)
        assertEquals(0f, corner.second, 1e-4f)
    }

    @Test
    fun `fill crops so every tap lands on the picture`() {
        val r = PreviewTransform.compute(1080f, 2400f, 1920f, 1080f, 90, 0, cover = true)
        assertNotNull(PreviewTransform.toPicture(540f, 10f, 1080f, 2400f, r))
        // Scaled 1.25x to 1350 wide, the left edge of the view is 135 px into the picture
        val left = PreviewTransform.toPicture(0f, 1200f, 1080f, 2400f, r)!!
        assertEquals(135f / 1350f, left.first, 1e-4f)
    }

    @Test
    fun `taps undo the transform at every display turn and both fits`() {
        for (display in listOf(0, 90, 180, 270)) for (cover in listOf(false, true)) for (sensor in listOf(90, 270)) {
            val (w, h) = if (display % 180 == 0) 1080f to 2400f else 2400f to 1600f
            val r = PreviewTransform.compute(w, h, 1440f, 1080f, sensor, display, cover)
            for ((u, v) in listOf(0.5f to 0.5f, 0.2f to 0.7f, 0.9f to 0.1f)) {
                val (x, y) = forward(u, v, w, h, r)
                if (x !in 0f..w || y !in 0f..h) continue  // cropped away by Fill
                val back = PreviewTransform.toPicture(x, y, w, h, r)!!
                assertEquals(u, back.first, 1e-3f, "display $display cover $cover")
                assertEquals(v, back.second, 1e-3f, "display $display cover $cover")
            }
        }
    }

    @Test
    fun `a turned display still ignores its bars`() {
        // Fit in a sideways view: the picture is limited by height, bars left and right
        val r = PreviewTransform.compute(2400f, 1600f, 1440f, 1080f, 90, 90, false)
        assertNull(PreviewTransform.toPicture(20f, 800f, 2400f, 1600f, r))
        assertNotNull(PreviewTransform.toPicture(1200f, 800f, 2400f, 1600f, r))
    }
}

class HandLayoutTest {
    private val right = PreviewOptions.Hand.RIGHT
    private val left = PreviewOptions.Hand.LEFT

    @Test
    fun `portrait follows the hand`() {
        // Right hand: A on the left, the dial under the right thumb, the cog top right
        assertTrue(HandLayout.autoAtStart(right, 0))
        assertTrue(HandLayout.cogAtEnd(right, 0))
        assertTrue(HandLayout.panelFromEnd(right, 0))
        assertFalse(HandLayout.autoAtStart(left, 0))
        assertFalse(HandLayout.cogAtEnd(left, 0))
        assertFalse(HandLayout.panelFromEnd(left, 0))
        assertFalse(HandLayout.rulerReversed(0))
    }

    @Test
    fun `landscape follows the turn whatever the hand`() {
        for (hand in listOf(right, left)) {
            // Turned anticlockwise the screen's right edge is up: A there, cog top right, panel from its own left
            assertFalse(HandLayout.autoAtStart(hand, 90))
            assertTrue(HandLayout.cogAtEnd(hand, 90))
            assertFalse(HandLayout.panelFromEnd(hand, 90))
            assertTrue(HandLayout.autoAtStart(hand, -90))
            assertFalse(HandLayout.cogAtEnd(hand, -90))
            assertTrue(HandLayout.panelFromEnd(hand, -90))
        }
        assertFalse(HandLayout.rulerReversed(90))
        assertTrue(HandLayout.rulerReversed(-90))
    }
}

class UiRotationTest {
    private val g = 9.81f
    private fun tilted(current: Int, degrees: Double): Int {
        val a = Math.toRadians(degrees)
        return UiRotation.next(current, (sin(a) * g).toFloat(), (cos(a) * g).toFloat(), 0f)
    }

    @Test
    fun `the four ways of holding it`() {
        assertEquals(0, UiRotation.next(0, 0f, g, 0f))
        assertEquals(90, UiRotation.next(0, g, 0f, 0f))
        assertEquals(270, UiRotation.next(0, -g, 0f, 0f))
        assertEquals(180, UiRotation.next(90, 0f, -g, 0f))
    }

    @Test
    fun `lying flat keeps the last answer`() {
        assertEquals(90, UiRotation.next(90, 0.5f, 0.3f, g))
        assertEquals(0, UiRotation.next(0, -0.2f, 0.1f, -g))
    }

    @Test
    fun `a turn has to go well past halfway`() {
        assertEquals(0, tilted(0, 50.0))
        assertEquals(0, tilted(0, 64.0))
        assertEquals(90, tilted(0, 66.0))
        // Coming back it holds until well past halfway the other way
        assertEquals(90, tilted(90, 40.0))
        assertEquals(90, tilted(90, 26.0))
        assertEquals(0, tilted(90, 24.0))
        assertEquals(270, tilted(0, -70.0))
    }

    // Feeds readings along [path] (degrees anticlockwise from upright), [samples] per point, smoothed the way Preview does, then holds the last
    private fun swing(from: Int, path: List<Double>, samples: Int): Int {
        var held = from
        val gx = sin(Math.toRadians(path.first())).toFloat() * g
        val gy = cos(Math.toRadians(path.first())).toFloat() * g
        val gravity = floatArrayOf(gx, gy, 0f)
        (path + List(30) { path.last() }).forEach { deg ->
            val a = Math.toRadians(deg)
            repeat(samples) {
                gravity[0] = gravity[0] * 0.8f + sin(a).toFloat() * g * 0.2f
                gravity[1] = gravity[1] * 0.8f + cos(a).toFloat() * g * 0.2f
                held = UiRotation.next(held, gravity[0], gravity[1], gravity[2])
            }
        }
        return held
    }

    @Test
    fun `a swing from one side to the other lands there, over the top or under`() {
        for (step in listOf(5, 30, 90, 180)) {
            val overTop = (90 downTo -90 step step).map { it.toDouble() } + -90.0
            val underneath = (90..270 step step).map { it.toDouble() } + 270.0
            assertEquals(270, swing(90, overTop, 1), "over the top in steps of $step")
            assertEquals(270, swing(90, underneath, 1), "underneath in steps of $step")
            assertEquals(90, swing(270, overTop.reversed(), 1), "back over the top in steps of $step")
        }
        // A jump straight across with nothing between
        assertEquals(270, UiRotation.next(90, -g, 0f, 0f))
        assertEquals(90, UiRotation.next(270, g, 0f, 0f))
    }

    @Test
    fun `icons turn clockwise for anticlockwise phones and ignore upside down`() {
        assertEquals(0, UiRotation.uiAngle(0, 90))
        assertEquals(90, UiRotation.uiAngle(90, 0))
        assertEquals(-90, UiRotation.uiAngle(270, 0))
        assertEquals(90, UiRotation.uiAngle(180, 90))
        assertEquals(0, UiRotation.uiAngle(180, 0))
    }
}

class AutoFreezeTest {
    @Test
    fun `A off freezes exposure where auto had it`() {
        val c = FakeCameraControls()
        c.frameIso = 640.0
        c.frameShutter = 1.0 / 100
        c.setAuto(CameraControl.ISO, false)
        assertFalse(c.reading(CameraControl.ISO).auto)
        assertFalse(c.reading(CameraControl.SHUTTER).auto)
        // The scene changes: frozen values don't follow
        c.frameIso = 1600.0
        c.frameShutter = 1.0 / 30
        assertEquals(640.0, c.reading(CameraControl.ISO).value)
        assertEquals(1.0 / 100, c.reading(CameraControl.SHUTTER).value)
        // EV has nothing to do while exposure is set by hand
        assertFalse(c.reading(CameraControl.EV).enabled)
        c.setAuto(CameraControl.SHUTTER, true)
        assertTrue(c.reading(CameraControl.ISO).auto)
        assertEquals(1600.0, c.reading(CameraControl.ISO).value)
    }

    @Test
    fun `A off freezes white balance and focus too`() {
        val c = FakeCameraControls()
        c.frameKelvin = 4300.0
        c.lensFocus = 2.0
        c.setAuto(CameraControl.WB, false)
        c.setAuto(CameraControl.FOCUS, false)
        c.frameKelvin = 6500.0
        c.lensFocus = 0.5
        assertEquals(4300.0, c.reading(CameraControl.WB).value)
        assertEquals(2.0, c.reading(CameraControl.FOCUS).value)
    }

    @Test
    fun `moving the ruler on auto turns auto off at the new value`() {
        val c = FakeCameraControls()
        c.set(CameraControl.ISO, 200.0)
        val iso = c.reading(CameraControl.ISO)
        assertFalse(iso.auto)
        assertEquals(200.0, iso.value)
    }

    @Test
    fun `a lens without manual holds and the ruler can't move it`() {
        val c = FakeCameraControls(manualSensor = false, manualWb = false, manualFocus = false)
        c.frameIso = 800.0
        c.setAuto(CameraControl.ISO, false)
        assertFalse(c.reading(CameraControl.ISO).manual)
        c.set(CameraControl.ISO, 100.0)
        assertEquals(800.0, c.reading(CameraControl.ISO).value)
    }

    @Test
    fun `tap to focus is ignored while focus is off auto`() {
        val c = FakeCameraControls()
        assertTrue(c.focusAt(0.3f, 0.4f))
        c.setAuto(CameraControl.FOCUS, false)
        assertFalse(c.focusAt(0.6f, 0.6f))
        assertEquals(0.3f to 0.4f, c.lastFocusPoint)
    }

    @Test
    fun `the UI hears who made a change`() {
        val c = FakeCameraControls()
        val heard = mutableListOf<Pair<ControlGroup, ControlOrigin>>()
        c.addListener { g, o -> heard += g to o }
        c.setAuto(CameraControl.WB, false)
        c.computerSets(CameraControl.SHUTTER, 1.0 / 60)
        assertEquals(listOf(ControlGroup.WB to ControlOrigin.PHONE, ControlGroup.EXPOSURE to ControlOrigin.COMPUTER), heard)
    }
}

class ControlScalesTest {
    @Test
    fun `values read the way camera apps write them`() {
        assertEquals("+0.3", ControlScales.formatEv(1.0 / 3))
        assertEquals("-1", ControlScales.formatEv(-1.0))
        assertEquals("0", ControlScales.formatEv(0.01))
        assertEquals("1/50", ControlScales.formatShutter(1.0 / 50))
        assertEquals("1/3", ControlScales.formatShutter(1.0 / 3))
        assertEquals("0.5s", ControlScales.formatShutter(0.5))
        assertEquals("1s", ControlScales.formatShutter(1.0))
        assertEquals("5600K", ControlScales.formatKelvin(5604.0))
        assertEquals("∞", ControlScales.formatFocus(0.0))
        assertEquals("0.8 m", ControlScales.formatFocus(1.25))
        assertEquals("0.35 m", ControlScales.formatFocus(1 / 0.35))
        assertEquals("1.3", ControlScales.formatZoom(1.31f))
        assertEquals("0.6", ControlScales.formatZoom(0.6f))
        assertEquals("10", ControlScales.formatZoom(10f))
    }

    @Test
    fun `rulers keep to the lens's range in thirds`() {
        val iso = ControlScales.of(CameraControl.ISO, ControlReading(true, 400.0, 50.0, 3200.0))
        assertEquals(50.0, iso.stops.first())
        assertEquals(3200.0, iso.stops.last())
        assertEquals(19, iso.stops.size)
        val shutter = ControlScales.of(CameraControl.SHUTTER, ControlReading(true, 0.02, 1.0 / 8000, 1.0 / 15))
        assertTrue(shutter.stops.any { kotlin.math.abs(it - 1.0 / 50) < 1e-9 })
        assertEquals(1.0 / 15, shutter.stops.last(), 1e-9)
    }

    @Test
    fun `a value between stops sits between them`() {
        val iso = ControlScales.of(CameraControl.ISO, ControlReading(true, 400.0, 50.0, 3200.0))
        val at400 = iso.position(400.0)
        assertEquals(iso.stops.indexOf(400.0).toFloat(), at400, 1e-4f)
        val between = iso.position(450.0)
        assertTrue(between > at400 && between < at400 + 1)
        assertEquals(0f, iso.position(10.0))
        // Focus runs near to far: more diopters sit further left
        val focus = ControlScales.of(CameraControl.FOCUS, ControlReading(true, 1.0, 0.0, 10.0))
        assertTrue(focus.position(5.0) < focus.position(0.5))
        assertEquals(focus.last.toFloat(), focus.position(0.0))
    }
}

class PreviewOptionsTest {
    private class MapStore : PreviewOptions.Store {
        val map = mutableMapOf<String, Boolean>()
        override fun getBoolean(key: String, default: Boolean) = map[key] ?: default
        override fun putBoolean(key: String, value: Boolean) { map[key] = value }
    }

    @Test
    fun `defaults are right hand, fit and everything off`() {
        val o = PreviewOptions(MapStore())
        assertEquals(PreviewOptions.Hand.RIGHT, o.hand)
        assertFalse(o.fill)
        PreviewOptions.Toggle.entries.forEach { assertFalse(o.isOn(it)) }
    }

    @Test
    fun `a change is remembered and heard once`() {
        val store = MapStore()
        val o = PreviewOptions(store)
        var heard = 0
        o.addListener { heard++ }
        o.set(PreviewOptions.Toggle.PEAKING, true)
        o.set(PreviewOptions.Toggle.PEAKING, true)
        o.hand = PreviewOptions.Hand.LEFT
        assertEquals(2, heard)
        assertTrue(PreviewOptions(store).isOn(PreviewOptions.Toggle.PEAKING))
        assertEquals(PreviewOptions.Hand.LEFT, PreviewOptions(store).hand)
    }
}

class DialFlingTest {
    @Test
    fun `a fling carries on and settles on a stop inside the dial`() {
        assertEquals(4, DialFling.target(3.6f, 0f, 10))
        assertTrue(DialFling.target(3f, 20f, 40) > 6)
        assertEquals(0, DialFling.target(2f, -100f, 10))
        assertEquals(10, DialFling.target(8f, 100f, 10))
    }
}
