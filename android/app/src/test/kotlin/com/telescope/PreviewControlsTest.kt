package com.telescope

import java.util.Locale
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertFalse
import org.junit.jupiter.api.Assertions.assertNotNull
import org.junit.jupiter.api.Assertions.assertNull
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test
import kotlin.math.cos
import kotlin.math.sin

class PreviewTapTest {
    @Test
    fun `taps undo the transform at every display turn and both fits, and bars never focus`() {
        for (display in listOf(0, 90, 180, 270)) for (cover in listOf(false, true)) for (sensor in listOf(90, 270)) {
            val (w, h) = if (display % 180 == 0) 1080f to 2400f else 2400f to 1600f
            val r = PreviewTransform.compute(w, h, 1440f, 1080f, sensor, display, cover)
            val where = "display $display cover $cover sensor $sensor"
            for ((u, v) in listOf(0.5f to 0.5f, 0.2f to 0.7f, 0.9f to 0.1f)) {
                val (x, y) = PreviewTransform.toView(u, v, w, h, r)
                if (x !in 0f..w || y !in 0f..h) continue  // cropped away by Fill
                val back = PreviewTransform.toPicture(x, y, w, h, r)!!
                assertEquals(u, back.first, 1e-3f, where)
                assertEquals(v, back.second, 1e-3f, where)
            }
            // The picture's box on the view: Fit leaves bars outside it that don't focus, Fill has none so every tap lands
            val corners = listOf(0f to 0f, 1f to 1f).map { (u, v) -> PreviewTransform.toView(u, v, w, h, r) }
            val box = listOf(minOf(corners[0].first, corners[1].first), minOf(corners[0].second, corners[1].second),
                maxOf(corners[0].first, corners[1].first), maxOf(corners[0].second, corners[1].second))
            for ((x, y) in listOf(2f to 2f, w - 2f to h - 2f, w / 2f to 2f, 2f to h / 2f, w / 2f to h / 2f)) {
                val onPicture = x in box[0]..box[2] && y in box[1]..box[3]
                assertEquals(onPicture, PreviewTransform.toPicture(x, y, w, h, r) != null, "$where at $x,$y")
                if (cover) assertTrue(onPicture, "$where: Fill left a bar at $x,$y")
            }
        }
        // Worked examples: 1080x1920 upright in a 1080x2400 view leaves 240 px bars; Fill at 1.25x puts the view's left edge 135 px in
        val fit = PreviewTransform.compute(1080f, 2400f, 1920f, 1080f, 90, 0, cover = false)
        assertNull(PreviewTransform.toPicture(540f, 100f, 1080f, 2400f, fit))
        assertEquals(0f, PreviewTransform.toPicture(0f, 240f, 1080f, 2400f, fit)!!.second, 1e-4f)
        val fill = PreviewTransform.compute(1080f, 2400f, 1920f, 1080f, 90, 0, cover = true)
        assertEquals(135f / 1350f, PreviewTransform.toPicture(0f, 1200f, 1080f, 2400f, fill)!!.first, 1e-4f)
    }
}

class HandLayoutTest {
    private val right = PreviewOptions.Hand.RIGHT
    private val left = PreviewOptions.Hand.LEFT

    @Test
    fun `portrait follows the hand`() {
        // Right hand: A on the left, the dial under the right thumb, the cog top right
        assertTrue(HandLayout.autoAtStart(right, 0))
        assertTrue(HandLayout.flipAtStart(right, 0))
        assertTrue(HandLayout.cogAtEnd(right, 0))
        assertTrue(HandLayout.panelFromEnd(right, 0))
        assertFalse(HandLayout.autoAtStart(left, 0))
        assertFalse(HandLayout.flipAtStart(left, 0))
        assertFalse(HandLayout.cogAtEnd(left, 0))
        assertFalse(HandLayout.panelFromEnd(left, 0))
        assertFalse(HandLayout.rulerReversed(0))
    }

    @Test
    fun `landscape follows the turn whatever the hand`() {
        for (hand in listOf(right, left)) {
            // Turned anticlockwise the screen's right edge is up: A there, cog top right, panel from its own left
            assertFalse(HandLayout.autoAtStart(hand, 90))
            assertFalse(HandLayout.flipAtStart(hand, 90))
            assertTrue(HandLayout.cogAtEnd(hand, 90))
            assertFalse(HandLayout.panelFromEnd(hand, 90))
            assertTrue(HandLayout.autoAtStart(hand, -90))
            assertTrue(HandLayout.flipAtStart(hand, -90))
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

class ControlScalesTest {
    private val dial = DialFormat(EnglishStrings, Locale.ROOT)

    @Test
    fun `values read the way camera apps write them`() {
        assertEquals("+0.3", dial.ev(1.0 / 3))
        assertEquals("-1", dial.ev(-1.0))
        assertEquals("0", dial.ev(0.01))
        assertEquals("1/50", dial.shutter(1.0 / 50))
        assertEquals("1/3", dial.shutter(1.0 / 3))
        assertEquals("0.5s", dial.shutter(0.5))
        assertEquals("1s", dial.shutter(1.0))
        assertEquals("5600K", dial.kelvin(5604.0))
        assertEquals("+0", dial.tint(0.0))
        assertEquals("+0", dial.tint(-0.0))
        assertEquals("+12", dial.tint(12.0))
        assertEquals("-40", dial.tint(-40.0))
        assertEquals("+150", dial.tint(150.0))
        assertEquals("-150", dial.tint(-150.0))
        assertEquals("∞", dial.focus(0.0))
        assertEquals("1.25", dial.focus(1.25))
        assertEquals("2.86", dial.focus(1 / 0.35))
        assertEquals("1.3", dial.zoom(1.31f))
        assertEquals("0.6", dial.zoom(0.6f))
        assertEquals("10", dial.zoom(10f))
        assertEquals("1.3×", dial.zoomTimes(1.31f))
    }

    @Test
    fun `decimals and digits follow the language`() {
        val german = DialFormat(EnglishStrings, Locale.GERMANY)
        assertEquals("+0,3", german.ev(1.0 / 3))
        assertEquals("1,5s", german.shutter(1.5))
        assertEquals("2,86", german.focus(1 / 0.35))
        assertEquals("1,3×", german.zoomTimes(1.31f))
        // Arabic digits: the unit text stays, the number is the language's own
        assertEquals("3,4°", german.degrees(34))
        assertEquals("0,0°", german.degrees(0))
        assertEquals("12.0°", dial.degrees(120))
        assertEquals("٤٠٠", DialFormat(EnglishStrings, Locale.forLanguageTag("ar-EG")).iso(400.0))
        assertEquals("+١٢", DialFormat(EnglishStrings, Locale.forLanguageTag("ar-EG")).tint(12.0))
    }

    @Test
    fun `rulers keep to the lens's range in thirds`() {
        val iso = ControlScales.of(CameraControl.ISO, ControlReading(true, 400.0, 50.0, 3200.0), dial)
        assertEquals(50.0, iso.stops.first())
        assertEquals(3200.0, iso.stops.last())
        assertEquals(19, iso.stops.size)
        val shutter = ControlScales.of(CameraControl.SHUTTER, ControlReading(true, 0.02, 1.0 / 8000, 1.0 / 15), dial)
        assertTrue(shutter.stops.any { kotlin.math.abs(it - 1.0 / 50) < 1e-9 })
        assertEquals(1.0 / 15, shutter.stops.first(), 1e-9)
        assertEquals(1.0 / 8000, shutter.stops.last(), 1e-9)
    }

    @Test
    fun `a value between stops sits between them`() {
        val iso = ControlScales.of(CameraControl.ISO, ControlReading(true, 400.0, 50.0, 3200.0), dial)
        val at400 = iso.position(400.0)
        assertEquals(iso.stops.indexOf(400.0).toFloat(), at400, 1e-4f)
        val between = iso.position(450.0)
        assertTrue(between > at400 && between < at400 + 1)
        assertEquals(0f, iso.position(10.0))
        // Focus runs infinity to near: more diopters sit further right
        val focus = ControlScales.of(CameraControl.FOCUS, ControlReading(true, 1.0, 0.0, 10.0), dial)
        assertTrue(focus.position(5.0) > focus.position(0.5))
        assertEquals(0f, focus.position(0.0))
        // Tint runs -150 to +150 in single-unit steps with 0 in the middle as a major tick.
        val tint = ControlScales.tint(ControlReading(true, 0.0, -150.0, 150.0), dial)
        assertEquals(-150.0, tint.stops.first())
        assertEquals(150.0, tint.stops.last())
        assertEquals(301, tint.stops.size)
        assertEquals(150f, tint.position(0.0), 1e-4f)
        assertTrue(150 in tint.majors)
        assertEquals(151f, tint.position(1.0), 1e-4f)
        assertEquals(149f, tint.position(-1.0), 1e-4f)
        assertEquals(1.0, tint.valueAt(151))
    }
}

class PreviewOptionsTest {
    private class MapStore : PreviewOptions.Store {
        val map = mutableMapOf<String, Boolean>()
        override fun getBoolean(key: String, default: Boolean) = map[key] ?: default
        override fun putBoolean(key: String, value: Boolean) { map[key] = value }
        val ints = mutableMapOf<String, Int>()
        override fun getInt(key: String, default: Int) = ints[key] ?: default
        override fun putInt(key: String, value: Int) { ints[key] = value }
    }

    @Test
    fun `defaults are right hand and fit with hold to flip and the GPU pass on`() {
        val o = PreviewOptions(MapStore())
        assertEquals(PreviewOptions.Hand.RIGHT, o.hand)
        assertFalse(o.fill)
        assertTrue(o.holdToFlip)
        assertTrue(o.gpuPass)
        assertEquals(PreviewOptions.Turn.AUTO, o.turn)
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
        o.turn = PreviewOptions.Turn.LANDSCAPE_RIGHT
        o.turn = PreviewOptions.Turn.LANDSCAPE_RIGHT
        assertEquals(3, heard)
        assertEquals(270, PreviewOptions(store).turn.held)
        o.holdToFlip = true
        o.holdToFlip = false
        o.holdToFlip = false
        assertEquals(4, heard)
        assertFalse(PreviewOptions(store).holdToFlip)
    }

    @Test
    fun `guides draw all three until one is turned off, and none while Guides is off`() {
        val o = PreviewOptions(MapStore())
        assertTrue(o.guides().isEmpty())
        o.set(PreviewOptions.Toggle.GUIDES, true)
        assertEquals(setOf(Guide.THIRDS, Guide.CENTRE, Guide.SAFE_AREA), o.guides())
        o.setGuide(Guide.CENTRE, false)
        assertEquals(setOf(Guide.THIRDS, Guide.SAFE_AREA), o.guides())
        o.set(PreviewOptions.Toggle.GUIDES, false)
        assertTrue(o.guides().isEmpty())
        assertFalse(o.isGuideOn(Guide.CENTRE))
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

    @Test
    fun `a fling arrives on its stop, or stops where it is when something else takes the dial`() {
        val flung = DialGlide()
        flung.start(2f, 8f, 20f)
        var at = 2f
        repeat(500) { if (flung.active) at = flung.step(0.02f) }
        assertEquals(8f, at)
        assertFalse(flung.active)

        // A finger or another scale takes over mid-flight: nothing is left carrying the strip on
        val taken = DialGlide()
        taken.start(2f, 8f, 20f)
        val mid = taken.step(0.05f)
        assertTrue(taken.active && mid > 2f && mid < 8f)
        taken.cancel()
        assertFalse(taken.active)
    }
}

class DialDoubleTapTest {
    private val dial = DialFormat(EnglishStrings, Locale.ROOT)

    @Test
    fun `double tap resets EV and tint to zero with glide and does nothing on other dials`() {
        val cameras = listOf(TestCameras.backFull)
        val target = FakeTarget(cameras, TestCameras.backFull)
        val cc = PhoneCameraControls(PhoneControls(target), { cameras }, { 4300.0 })
        val detector = DialDoubleTap(timeoutMs = 300L, maxDistancePx = 40f)

        // EV double tap glides back to 0 and resets aeComp.
        cc.set(CameraControl.EV, 1.0)
        assertEquals(6, target.aeComp)
        val evScale = ControlScales.of(CameraControl.EV, cc.reading(CameraControl.EV), dial)
        val evResetVal = PreviewControlsView.dialResetValue(CameraControl.EV)
        assertEquals(0.0, evResetVal)
        assertNull(detector.resetStop(100f, 20f, 1000L, evScale, evResetVal))
        val evStop = detector.resetStop(105f, 22f, 1180L, evScale, evResetVal)
        assertNotNull(evStop)
        val evGlide = DialGlide()
        evGlide.start(evScale.position(cc.reading(CameraControl.EV).value), evStop!!.toFloat(), 0f)
        var pos = 0f
        repeat(500) { if (evGlide.active) pos = evGlide.step(0.02f) }
        assertFalse(evGlide.active)
        PreviewControlsView.applyDialPick(cc, CameraControl.EV, PreviewControlsView.WbDial.KELVIN, evScale.valueAt(pos.toInt()))
        assertEquals(0, target.aeComp)

        // Tint double tap glides back to 0 and sends wb_kelvin with the current kelvin.
        cc.set(CameraControl.WB, 6100.0)
        cc.setWbTint(40.0)
        val tintScale = ControlScales.tint(cc.wbTint(), dial)
        val tintResetVal = PreviewControlsView.dialResetValue(CameraControl.WB, PreviewControlsView.WbDial.TINT)
        assertEquals(0.0, tintResetVal)
        assertNull(detector.resetStop(100f, 20f, 2000L, tintScale, tintResetVal))
        val tintStop = detector.resetStop(102f, 20f, 2150L, tintScale, tintResetVal)
        assertEquals(150, tintStop)
        val tintGlide = DialGlide()
        tintGlide.start(tintScale.position(40.0), tintStop!!.toFloat(), 0f)
        repeat(500) { if (tintGlide.active) pos = tintGlide.step(0.02f) }
        assertFalse(tintGlide.active)
        PreviewControlsView.applyDialPick(cc, CameraControl.WB, PreviewControlsView.WbDial.TINT, tintScale.valueAt(pos.toInt()))
        assertEquals(6100, target.wbKelvin)
        assertEquals(0f, target.wbTint)

        // ISO, shutter, WB kelvin and focus have no neutral stop, so double tap does nothing.
        val noReset = listOf(
            CameraControl.ISO to PreviewControlsView.WbDial.KELVIN,
            CameraControl.SHUTTER to PreviewControlsView.WbDial.KELVIN,
            CameraControl.WB to PreviewControlsView.WbDial.KELVIN,
            CameraControl.FOCUS to PreviewControlsView.WbDial.KELVIN,
        )
        for ((control, wbDial) in noReset) {
            val reset = PreviewControlsView.dialResetValue(control, wbDial)
            assertNull(reset, "$control $wbDial")
            val scale = ControlScales.of(control, cc.reading(control), dial)
            assertNull(detector.resetStop(100f, 20f, 3000L, scale, reset))
            assertNull(detector.resetStop(100f, 20f, 3100L, scale, reset))
        }

        // Slow, far apart, or interrupted taps do not count as a double tap.
        assertNull(detector.resetStop(100f, 20f, 4000L, tintScale, 0.0))
        assertNull(detector.resetStop(100f, 20f, 4400L, tintScale, 0.0))
        assertNull(detector.resetStop(200f, 20f, 4500L, tintScale, 0.0))
        detector.clear()
        assertNull(detector.resetStop(200f, 20f, 4600L, tintScale, 0.0))
    }

    @Test
    fun `control and white balance dial hint labels resolve to their full names`() {
        assertEquals("Brightness", EnglishStrings.get(PreviewControlsView.controlName(CameraControl.EV)))
        assertEquals("ISO", EnglishStrings.get(PreviewControlsView.controlName(CameraControl.ISO)))
        assertEquals("Shutter speed", EnglishStrings.get(PreviewControlsView.controlName(CameraControl.SHUTTER)))
        assertEquals("White balance", EnglishStrings.get(PreviewControlsView.controlName(CameraControl.WB)))
        assertEquals("Focus", EnglishStrings.get(PreviewControlsView.controlName(CameraControl.FOCUS)))
        assertEquals("Temperature", EnglishStrings.get(PreviewControlsView.wbDialName(PreviewControlsView.WbDial.KELVIN)))
        assertEquals("Tint", EnglishStrings.get(PreviewControlsView.wbDialName(PreviewControlsView.WbDial.TINT)))
    }
}

class ZoomStepTest {
    private val lenses = listOf(LensStop(0.6f, 14), LensStop(1f, 24), LensStop(3f, 70))

    @Test
    fun `a step without a finger goes a tenth, stops at a lens and stays in range`() {
        fun step(ratio: Float, by: Int) = ZoomPill.zoomStep(ZoomReading(ratio, 0.6f, 8f, lenses), by)
        assertEquals(1.1f, step(1f, 1), 1e-4f)
        assertEquals(3f, step(2.9f, 1), 1e-4f)
        assertEquals(1f, step(1.05f, -1), 1e-4f)
        assertEquals(8f, step(7.9f, 1), 1e-4f)
        assertEquals(0.6f, step(0.61f, -1), 1e-4f)
    }
}
