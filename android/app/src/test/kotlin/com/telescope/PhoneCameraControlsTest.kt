package com.telescope

import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertFalse
import org.junit.jupiter.api.Assertions.assertNull
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test

class PhoneCameraControlsTest {
    private val cameras = listOf(TestCameras.backFull, TestCameras.limitedWithLocks, TestCameras.frontFixedNoLocks)

    private fun make(initial: CameraEntry = TestCameras.backFull): Triple<FakeTarget, PhoneControls, PhoneCameraControls> {
        val target = FakeTarget(cameras, initial)
        val controls = PhoneControls(target)
        return Triple(target, controls, PhoneCameraControls(controls, { cameras }))
    }

    private class Heard : CameraControls.Listener {
        val calls = mutableListOf<Pair<ControlGroup, ControlOrigin>>()
        override fun changed(group: ControlGroup, origin: ControlOrigin) { calls += group to origin }
        var torchChanges = 0
        override fun torchChanged() { torchChanges++ }
    }

    @Test
    fun `auto off seeds manual exposure from the last frame in one step`() {
        val (target, controls, cc) = make()
        target.frameIso = 640
        target.frameShutterNs = 12_500_000L

        cc.setAuto(CameraControl.ISO, false)

        assertEquals(640, target.iso)
        assertEquals(12_500_000L, target.shutterNs)
        assertEquals(1, controls.state().revs[ControlGroup.EXPOSURE])
        assertEquals(ControlOrigin.PHONE, controls.state().origin[ControlGroup.EXPOSURE])
        assertFalse(cc.reading(CameraControl.ISO).auto)
        assertEquals(640.0, cc.reading(CameraControl.ISO).value)
        assertEquals(0.0125, cc.reading(CameraControl.SHUTTER).value, 1e-9)
        // EV can't move while exposure is by hand
        assertFalse(cc.reading(CameraControl.EV).enabled)

        cc.setAuto(CameraControl.SHUTTER, true)
        assertNull(target.iso)
        assertNull(target.shutterNs)
        assertTrue(cc.reading(CameraControl.ISO).auto)
    }

    @Test
    fun `auto off waits for the camera's locked pair and then tells the listeners`() {
        val (target, controls, cc) = make()
        target.holdPending = true
        target.frameIso = 640
        target.frameShutterNs = 12_500_000L
        val heard = Heard()
        cc.addListener(heard)

        cc.setAuto(CameraControl.ISO, false)

        // Nothing changed yet: no half-way state, no change heard
        assertNull(target.iso)
        assertEquals(0, controls.state().revs[ControlGroup.EXPOSURE])
        assertTrue(heard.calls.isEmpty())

        // The locked frame's pair differs from the frame the tap saw
        target.settleHold(660, 12_000_000L)
        controls.settleExposure { AeEnd.SETTLED }

        assertEquals(660, target.iso)
        assertEquals(12_000_000L, target.shutterNs)
        assertEquals(1, controls.state().revs[ControlGroup.EXPOSURE])
        assertEquals(ControlOrigin.PHONE, controls.state().origin[ControlGroup.EXPOSURE])
        assertEquals(listOf(ControlGroup.EXPOSURE to ControlOrigin.PHONE), heard.calls)
        assertFalse(cc.reading(CameraControl.ISO).auto)
    }

    @Test
    fun `the computer can start an exposure hold and meter_point does not toast`() {
        val (target, controls, cc) = make()
        val r = controls.handleHttp(mapOf("action" to "exposure_hold"))
        assertTrue(r.ok)
        assertEquals(1, target.holds)
        val revBefore = controls.state().revs[ControlGroup.EXPOSURE]
        assertTrue(controls.handleHttp(mapOf("action" to "meter_point", "x" to "0.5", "y" to "0.5")).ok)
        assertEquals(revBefore, controls.state().revs[ControlGroup.EXPOSURE])
        // Phone zoom repackaged by the computer doesn't flip origin to COMPUTER
        cc.setZoom(2f)
        assertEquals(ControlOrigin.PHONE, controls.state().origin[ControlGroup.ZOOM])
        assertTrue(controls.handleHttp(mapOf("action" to "zoom", "ratio" to "2.0", "crop" to "1.0", "x" to "0.5", "y" to "0.5")).ok)
        assertEquals(ControlOrigin.PHONE, controls.state().origin[ControlGroup.ZOOM])
        // Focus row shows Hold (not MF) for AF-locked lenses, and EV shows Reset when non-zero
        val afHeld = ControlReading(auto = false, value = Double.NaN, min = 0.0, max = 0.0, manual = false)
        assertEquals("Hold", EnglishStrings.get(PreviewControlsView.focusRowString(afHeld)))
        val evNonZero = ControlReading(auto = false, value = 1.0, min = -2.0, max = 2.0)
        assertEquals("Reset", EnglishStrings.get(PreviewControlsView.autoLabelString(evNonZero, CameraControl.EV)))
    }

    @Test
    fun `a ruler value keeps the other half of exposure from the frame`() {
        val (target, _, cc) = make()
        target.frameIso = 400
        target.frameShutterNs = 10_000_000L

        cc.set(CameraControl.ISO, 800.0)
        assertEquals(800, target.iso)
        assertEquals(10_000_000L, target.shutterNs)

        cc.set(CameraControl.SHUTTER, 1.0 / 50)
        assertEquals(800, target.iso)
        assertEquals(20_000_000L, target.shutterNs)
        assertFalse(cc.reading(CameraControl.ISO).auto)
    }

    @Test
    fun `auto off holds focus at the lens and white balance at the measured gains`() {
        val (target, _, cc) = make()
        target.lensFocus = 2.5f

        cc.setAuto(CameraControl.FOCUS, false)
        assertEquals("manual", target.focusMode)
        assertEquals(2.5f, target.focusDistance)
        assertFalse(cc.reading(CameraControl.FOCUS).auto)
        assertEquals(2.5, cc.reading(CameraControl.FOCUS).value, 1e-6)

        // Nothing measured yet: the hold is refused and white balance stays auto
        cc.setAuto(CameraControl.WB, false)
        assertEquals(PhoneControls.WB_MODE_AUTO, target.wbMode)
        target.hasMeasurement = true
        cc.setAuto(CameraControl.WB, false)
        assertEquals(PhoneControls.WB_MODE_HOLD, target.wbMode)
        assertFalse(cc.reading(CameraControl.WB).auto)

        cc.setAuto(CameraControl.FOCUS, true)
        cc.setAuto(CameraControl.WB, true)
        assertEquals("continuous", target.focusMode)
        assertEquals(PhoneControls.WB_MODE_AUTO, target.wbMode)
    }

    @Test
    fun `a lens without manual holds with Camera2 locks where it has them and leaves auto alone where it has none`() {
        // (lens, whether it has the locks): the manual lens is covered by the seeding tests above
        for ((lens, locks) in listOf(TestCameras.limitedWithLocks to true, TestCameras.frontFixedNoLocks to false)) {
            val (target, controls, cc) = make(lens)

            cc.setAuto(CameraControl.ISO, false)
            cc.setAuto(CameraControl.WB, false)
            cc.setAuto(CameraControl.FOCUS, false)

            assertEquals(locks, target.aeLock, lens.id)
            assertEquals(locks, target.awbLock, lens.id)
            assertEquals(locks, target.afLock, lens.id)
            assertNull(target.iso)
            assertEquals(PhoneControls.WB_MODE_AUTO, target.wbMode)
            assertEquals(locks, !cc.reading(CameraControl.ISO).auto, lens.id)
            if (!locks) {
                assertEquals(ControlGroup.entries.associateWith { 0 }, controls.state().revs)
                continue
            }
            assertEquals(1, controls.state().revs[ControlGroup.EXPOSURE])
            assertFalse(cc.reading(CameraControl.ISO).manual)
            assertFalse(cc.reading(CameraControl.WB).auto)
            assertFalse(cc.reading(CameraControl.FOCUS).auto)
            assertFalse(cc.reading(CameraControl.EV).enabled)
            // The ruler can't move what is only held
            cc.set(CameraControl.ISO, 1600.0)
            assertNull(target.iso)

            // Tapping on a Hold lens leaves AF lock for point, and A returns to auto.
            assertTrue(cc.focusAt(0.3f, 0.4f))
            assertFalse(target.afLock)
            assertTrue(cc.reading(CameraControl.FOCUS).point)
            assertEquals(0.3f to 0.4f, cc.focusPoint())
            touchFocusRuler(cc)
            assertEquals(0.3f to 0.4f, cc.focusPoint(), "a hold-only ruler must consume the tap")
            cc.setAuto(CameraControl.FOCUS, true)
            assertTrue(cc.reading(CameraControl.FOCUS).auto)
            assertNull(cc.focusPoint())
            cc.setAuto(CameraControl.FOCUS, false)
            assertTrue(target.afLock)

            cc.setAuto(CameraControl.ISO, true)
            cc.setAuto(CameraControl.WB, true)
            cc.setAuto(CameraControl.FOCUS, true)
            assertFalse(target.aeLock)
            assertFalse(target.awbLock)
            assertFalse(target.afLock)
        }
    }

    private fun touchFocusRuler(cc: CameraControls) {
        val r = cc.reading(CameraControl.FOCUS)
        val scale = ControlScales.of(CameraControl.FOCUS, r, DialFormat(EnglishStrings, java.util.Locale.ROOT))
        val handled = RulerView.routeTouch(open = true, movable = r.manual, scale = scale) {
            PreviewControlsView.applyDialPick(cc, CameraControl.FOCUS, PreviewControlsView.WbDial.KELVIN, it.valueAt(30))
        }
        if (!handled) cc.focusAt(0.5f, 0.9f)
    }

    @Test
    fun `touching the open focus ruler picks manual without a picture tap and a picture tap restores point focus`() {
        val (target, controls, cc) = make()

        // Starts in Auto.
        val autoReading = cc.reading(CameraControl.FOCUS)
        assertTrue(autoReading.auto && !autoReading.point)
        assertNull(cc.focusPoint())
        assertEquals("AF", EnglishStrings.get(PreviewControlsView.focusRowString(autoReading)))
        assertEquals("Auto", EnglishStrings.get(PreviewControlsView.autoLabelString(autoReading)))

        // Tap from Auto enters point focus with "Tap" and holds the point.
        assertTrue(cc.focusAt(0.25f, 0.75f))
        val pointReading = cc.reading(CameraControl.FOCUS)
        assertEquals("point", target.focusMode)
        assertFalse(pointReading.auto)
        assertTrue(pointReading.point)
        assertEquals(0.25f to 0.75f, cc.focusPoint())
        assertEquals("Tap", EnglishStrings.get(PreviewControlsView.focusRowString(pointReading)))
        assertEquals("Tap", EnglishStrings.get(PreviewControlsView.autoLabelString(pointReading)))

        // Pressing A from point returns to Auto and clears the point.
        cc.setAuto(CameraControl.FOCUS, true)
        assertEquals("continuous", target.focusMode)
        assertTrue(cc.reading(CameraControl.FOCUS).auto)
        assertFalse(cc.reading(CameraControl.FOCUS).point)
        assertNull(cc.focusPoint())

        // Dragging the focus dial from point switches to Manual and clears the point.
        assertTrue(cc.focusAt(0.4f, 0.6f))
        touchFocusRuler(cc)
        val manualReading = cc.reading(CameraControl.FOCUS)
        assertEquals("manual", target.focusMode)
        assertEquals(2.5f, target.focusDistance)
        assertFalse(manualReading.auto || manualReading.point)
        assertNull(cc.focusPoint())
        assertEquals("MF", EnglishStrings.get(PreviewControlsView.focusRowString(manualReading)))
        assertEquals("Manual", EnglishStrings.get(PreviewControlsView.autoLabelString(manualReading)))

        // Tapping from Manual leaves Manual for point focus.
        assertTrue(cc.focusAt(0.8f, 0.2f))
        assertEquals("point", target.focusMode)
        assertTrue(cc.reading(CameraControl.FOCUS).point)
        assertEquals(0.8f to 0.2f, cc.focusPoint())

        // Switching camera clears point focus back to Auto.
        assertTrue(controls.apply("camera", mapOf("id" to "2")).ok)
        assertEquals("continuous", target.focusMode)
        assertTrue(cc.reading(CameraControl.FOCUS).auto)
        assertFalse(cc.reading(CameraControl.FOCUS).point)
        assertNull(cc.focusPoint())
    }

    @Test
    fun `listeners hear every group change with who made it`() {
        val (_, controls, cc) = make()
        val heard = Heard()
        cc.addListener(heard)

        cc.set(CameraControl.EV, 0.5)
        controls.handleHttp(mapOf("action" to "wb_kelvin", "kelvin" to "6000", "tint" to "0"))
        controls.handleHttp(mapOf("action" to "zoom", "ratio" to "2", "crop" to "1", "x" to "0.5", "y" to "0.5"))
        // A lens switch from the computer that drops what the new lens can't do bumps those groups as well
        controls.handleHttp(mapOf("action" to "camera", "id" to "2"))

        assertEquals(
            listOf(
                ControlGroup.EXPOSURE to ControlOrigin.PHONE,
                ControlGroup.WB to ControlOrigin.COMPUTER,
                ControlGroup.ZOOM to ControlOrigin.COMPUTER,
                ControlGroup.WB to ControlOrigin.COMPUTER,
                ControlGroup.LENS to ControlOrigin.COMPUTER,
            ),
            heard.calls,
        )

        cc.removeListener(heard)
        heard.calls.clear()
        controls.handleHttp(mapOf("action" to "auto"))
        assertTrue(heard.calls.isEmpty())
    }

    @Test
    fun `controls grey out when the computer can't follow and come back`() {
        val (_, controls, cc) = make()
        val heard = Heard()
        cc.addListener(heard)

        // Every row hears it, so each can grey out or come back
        controls.setEnabled(false)
        assertFalse(cc.available)
        assertEquals(ControlGroup.entries.toSet(), heard.calls.map { it.first }.toSet())

        heard.calls.clear()
        controls.setEnabled(true)
        assertTrue(cc.available)
        assertEquals(ControlGroup.entries.toSet(), heard.calls.map { it.first }.toSet())
    }

    @Test
    fun `white balance reads kelvin from the ruler's own value and the measured one on auto`() {
        val target = FakeTarget(cameras, TestCameras.backFull)
        val controls = PhoneControls(target)
        val cc = PhoneCameraControls(controls, { cameras }, { 4300.0 })

        assertEquals(4300.0, cc.reading(CameraControl.WB).value)
        cc.set(CameraControl.WB, 6100.0)
        assertEquals(6100, target.wbKelvin)
        assertEquals(6100.0, cc.reading(CameraControl.WB).value)
        assertFalse(cc.reading(CameraControl.WB).auto)
    }

    @Test
    fun `white balance tint sends the right kelvin from auto, hold and kelvin mode and follows computer updates`() {
        val target = FakeTarget(cameras, TestCameras.backFull)
        target.hasMeasurement = true
        val controls = PhoneControls(target)
        var live: Double? = 4300.0
        val cc = PhoneCameraControls(controls, { cameras }, { live })
        val heard = Heard()
        cc.addListener(heard)

        // From auto, moving tint leaves auto with the live measured kelvin.
        assertTrue(cc.wbTint().auto)
        assertEquals(0.0, cc.wbTint().value)
        cc.setWbTint(12.0)
        assertEquals(PhoneControls.WB_MODE_KELVIN, target.wbMode)
        assertEquals(4300, target.wbKelvin)
        assertEquals(12f, target.wbTint)
        assertFalse(cc.wbTint().auto)
        assertEquals(12.0, cc.wbTint().value)

        // From kelvin mode, moving kelvin keeps tint and moving tint keeps the set kelvin rather than liveKelvin.
        cc.set(CameraControl.WB, 6100.0)
        assertEquals(6100, target.wbKelvin)
        assertEquals(12f, target.wbTint)
        live = 3200.0
        cc.setWbTint(-40.0)
        assertEquals(6100, target.wbKelvin)
        assertEquals(-40f, target.wbTint)
        assertEquals(-40.0, cc.wbTint().value)

        // Resetting tint to 0 in kelvin mode keeps the set kelvin.
        cc.setWbTint(0.0)
        assertEquals(6100, target.wbKelvin)
        assertEquals(0f, target.wbTint)

        // Returning to auto clears tint, and moving tint from hold leaves hold with liveKelvin.
        cc.setAuto(CameraControl.WB, true)
        assertTrue(cc.wbTint().auto)
        assertEquals(0.0, cc.wbTint().value)
        assertNull(target.wbTint)
        cc.setAuto(CameraControl.WB, false)
        assertEquals(PhoneControls.WB_MODE_HOLD, target.wbMode)
        cc.setWbTint(-1.0)
        assertEquals(PhoneControls.WB_MODE_KELVIN, target.wbMode)
        assertEquals(3200, target.wbKelvin)
        assertEquals(-1f, target.wbTint)

        // Without a live measurement yet, leaving auto via tint falls back to neutral kelvin.
        cc.setAuto(CameraControl.WB, true)
        live = null
        cc.setWbTint(7.0)
        assertEquals(PhoneControls.WB_NEUTRAL_K, target.wbKelvin)
        assertEquals(7f, target.wbTint)

        // A tint change from the computer updates the reading and notifies listeners as COMPUTER.
        heard.calls.clear()
        controls.handleHttp(mapOf("action" to "wb_kelvin", "kelvin" to "5800", "tint" to "-25"))
        assertEquals(5800.0, cc.reading(CameraControl.WB).value)
        assertEquals(-25.0, cc.wbTint().value)
        assertEquals(listOf(ControlGroup.WB to ControlOrigin.COMPUTER), heard.calls)

        // A lens without manual WB ignores tint changes.
        val (limited, _, limitedCc) = make(TestCameras.limitedWithLocks)
        limitedCc.setWbTint(15.0)
        assertEquals(PhoneControls.WB_MODE_AUTO, limited.wbMode)
        assertNull(limited.wbTint)
    }

    @Test
    fun `exposure compensation moves in the lens's own steps`() {
        val (target, _, cc) = make()

        cc.set(CameraControl.EV, 0.5)
        assertEquals(3, target.aeComp)
        assertEquals(3 * 0.167, cc.reading(CameraControl.EV).value, 1e-6)
        assertFalse(cc.reading(CameraControl.EV).auto)

        cc.setAuto(CameraControl.EV, true)
        assertEquals(0, target.aeComp)
    }

    @Test
    fun `the zoom pill includes the desktop crop and turning it on the phone clears that crop`() {
        val (target, controls, cc) = make()

        controls.handleHttp(mapOf("action" to "zoom", "ratio" to "2", "crop" to "1", "x" to "0.5", "y" to "0.5",
            "preview_crop" to "2", "preview_x" to "0.625", "preview_y" to "0.375"))
        assertEquals(4f, cc.zoom().ratio)
        assertEquals(PreviewCrop(2f, 0.625f, 0.375f), cc.previewZoom().preview)
        cc.setZoom(2f)

        assertEquals(ZoomRequest(ratio = 2f), target.zoom)
        assertEquals(ControlOrigin.PHONE, controls.state().origin[ControlGroup.ZOOM])
        assertEquals(2f, cc.zoom().ratio)
    }

    @Test
    fun `tapping ultrawide from neutral zoom reports both revisions`() {
        val main = TestCameras.backFull.copy(facing = LensLabel.BACK, focalMm = 24)
        val ultra = TestCameras.limitedWithLocks.copy(facing = LensLabel.BACK, focalMm = 16)
        val list = listOf(main, ultra)
        val target = FakeTarget(list, main)
        val controls = PhoneControls(target)
        val cc = PhoneCameraControls(controls, { list })
        val snapshots = mutableListOf<PhoneControlState>()
        controls.addListener { snapshots += it }

        cc.setZoom(16f / 24f)

        assertEquals(ultra.id, target.camera?.id)
        assertEquals(ZoomRequest(), target.zoom)
        val state = snapshots.single()
        for (group in listOf(ControlGroup.LENS, ControlGroup.ZOOM)) {
            assertEquals(1, state.revs[group])
            assertEquals(ControlOrigin.PHONE, state.origin[group])
        }
    }

    @Test
    fun `the torch is offered on a lens with a flash and turns on and off there`() {
        val (target, _, cc) = make()
        assertTrue(cc.canTorch)
        assertFalse(cc.torch())
        cc.setTorch(true)
        assertTrue(target.torch)
        assertTrue(cc.torch())
        cc.setTorch(false)
        assertFalse(target.torch)
        assertFalse(cc.torch())
    }

    @Test
    fun `the phone's torch button follows the computer and a tap switches the light once`() {
        val (target, controls, cc) = make()
        val heard = Heard()
        cc.addListener(heard)
        // As Preview's button: it shows what the torch is whenever it hears of a change, and a tap asks for the opposite
        val fromComputer = { on: Boolean -> controls.handleHttp(mapOf("action" to "torch", "value" to if (on) "1" else "0")) }

        fromComputer(true)
        assertEquals(1, heard.torchChanges)
        assertTrue(cc.torch())
        fromComputer(true) // sent again
        assertEquals(1, heard.torchChanges)

        cc.setTorch(!cc.torch())
        assertEquals(2, heard.torchChanges)
        assertFalse(target.torch)
        fromComputer(true)
        assertEquals(3, heard.torchChanges)
        // The torch has no revision, so the computer isn't told to read the controls again
        assertTrue(heard.calls.isEmpty())
        assertTrue(controls.state().revs.values.all { it == 0 })
    }

    @Test
    fun `a lens without a flash has no torch to offer and ignores one`() {
        val (target, _, cc) = make(TestCameras.frontFixedNoLocks)
        assertFalse(cc.canTorch)
        cc.setTorch(true)
        assertFalse(target.torch)
    }

    @Test
    fun `flip camera switches between back and front through the control handler and resets zoom`() {
        val back = TestCameras.backFull.copy(facing = LensLabel.BACK, focalMm = 24)
        val ultra = TestCameras.limitedWithLocks.copy(facing = LensLabel.BACK, focalMm = 13)
        val front = TestCameras.frontFixedNoLocks.copy(facing = LensLabel.FRONT, focalMm = 25, zoomRatioMax = 4f)
        val list = listOf(back, ultra, front)
        val target = FakeTarget(list, back)
        val controls = PhoneControls(target)
        val cc = PhoneCameraControls(controls, { list })
        assertTrue(cc.canFlip)
        assertEquals(2, cc.zoom().stops.size)

        cc.setZoom(2f)
        cc.flipCamera()

        assertEquals(front.id, target.camera?.id)
        assertEquals(ZoomRequest(), target.zoom)
        assertEquals(ControlOrigin.PHONE, controls.state().origin[ControlGroup.LENS])
        assertEquals(listOf(1f), cc.zoom().stops.map { it.zoom })

        cc.flipCamera()
        assertEquals(back.id, target.camera?.id)
        assertEquals(2, cc.zoom().stops.size)
    }

    @Test
    fun `white balance estimate runs the desktop's kelvin formula backwards`() {
        for (k in listOf(2500.0, 4000.0, 5500.0, 7000.0, 9000.0)) {
            val gains = PhoneControls.kelvinToRggb(k, 0.0)
            assertEquals(k, WbEstimate.kelvin(gains[0], gains[3])!!, 1.0)
        }
        assertNull(WbEstimate.kelvin(0f, 1f))
        assertNull(WbEstimate.kelvin(1f, Float.NaN))
    }
}
