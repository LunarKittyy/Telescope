package com.telescope

import android.hardware.camera2.CaptureRequest
import kotlinx.serialization.json.Json
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertFalse
import org.junit.jupiter.api.Assertions.assertNotNull
import org.junit.jupiter.api.Assertions.assertNull
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicReference

class PhoneControlsTest {

    private val backFull = CameraEntry(
        id = "0", logicalId = null, label = "Back ~24mm OIS", hasOis = true,
        isoMin = 50, isoMax = 6400, shutterMinNs = 100_000L, shutterMaxNs = 1_000_000_000L,
        supportsManualSensor = true, supportsManualWB = true, supportsManualFocus = true,
        minFocusDistance = 10f, aeCompMin = -12, aeCompMax = 12, supportsFlash = true,
        afModes = setOf(CaptureRequest.CONTROL_AF_MODE_CONTINUOUS_VIDEO, CaptureRequest.CONTROL_AF_MODE_AUTO),
        maxAfRegions = 1, maxAeRegions = 1, activeArray = SensorBox(0, 0, 4000, 3000),
        zoomRatioMax = 10f, cropZoomMax = 8f, freeformCrop = true,
    )

    private val teleFull = backFull.copy(id = "2", label = "Back ~70mm OIS")

    private val frontFixed = CameraEntry(
        id = "1", logicalId = null, label = "Front ~25mm", hasOis = false,
        isoMin = 50, isoMax = 3200, shutterMinNs = 100_000L, shutterMaxNs = 500_000_000L,
        supportsManualSensor = false, supportsManualWB = false, supportsManualFocus = false,
        minFocusDistance = 0f, aeCompMin = -8, aeCompMax = 8, supportsFlash = false,
        afModes = setOf(CaptureRequest.CONTROL_AF_MODE_OFF),
        maxAfRegions = 0, maxAeRegions = 1, activeArray = SensorBox(0, 0, 3200, 2400),
    )

    private val noMeterLens = backFull.copy(id = "3", label = "Fixed no meter", maxAeRegions = 0)

    private class FakeTarget(private val list: List<CameraEntry>, initial: CameraEntry = list.first()) : ControlTarget {
        var camera: CameraEntry? = initial
            private set
        var iso: Int? = null
            private set
        var shutterNs: Long? = null
            private set
        var frameIso: Int? = 200
            private set
        var frameShutterNs: Long? = 8_333_333L
            private set
        var aeComp: Int = 0
            private set
        var wbMode: String = PhoneControls.WB_MODE_AUTO
            private set
        var wbKelvin: Int? = null
            private set
        var wbTint: Float? = null
            private set
        var wbGains: FloatArray? = null
            private set
        var hasMeasurement: Boolean = false
        var focusMode: String = "continuous"
            private set
        var focusDistance: Float = 0f
            private set
        var lensFocus: Float? = 1.2f
            private set
        var focusPoint: FloatArray? = null
            private set
        var meterPoint: FloatArray? = null
            private set
        var zoom: ZoomRequest = ZoomRequest()
            private set
        var torch: Boolean = false
            private set
        var ois: Boolean = true
            private set
        var lastFocusPointAlsoMeter: Boolean? = null
            private set

        override fun cameras(): List<CameraEntry> = list

        override fun snapshot() = TargetSnapshot(
            camera = camera,
            iso = iso,
            shutterNs = shutterNs,
            frameIso = frameIso,
            frameShutterNs = frameShutterNs,
            aeComp = aeComp,
            wbMode = wbMode,
            wbKelvin = wbKelvin,
            wbTint = wbTint,
            focusMode = focusMode,
            focusDistance = focusDistance,
            lensFocus = lensFocus,
            hasMeterPoint = meterPoint != null,
            zoom = zoom,
        )

        override fun switchCamera(entry: CameraEntry, clearMeterPoint: Boolean) {
            if (!entry.supportsFlash) torch = false
            if (!entry.supportsManualSensor) { iso = null; shutterNs = null }
            if (!entry.supportsManualWB) {
                wbMode = PhoneControls.WB_MODE_AUTO; wbKelvin = null; wbTint = null; wbGains = null
            }
            if (!entry.supportsManualFocus && focusMode == "manual") focusMode = "continuous"
            if (focusMode == "point") { focusMode = "continuous"; focusPoint = null }
            if (clearMeterPoint) meterPoint = null
            hasMeasurement = false
            camera = entry
        }

        override fun switchResolution(width: Int, height: Int) {}
        override fun setIso(iso: Int) { this.iso = iso }
        override fun setShutter(ns: Long) { this.shutterNs = ns }
        override fun setExposure(iso: Int, ns: Long) { this.iso = iso; this.shutterNs = ns }
        override fun setAuto() { iso = null; shutterNs = null }
        override fun setAeComp(steps: Int) { aeComp = steps }

        override fun setMeterPoint(x: Float, y: Float, size: Float): Boolean {
            val cam = camera ?: return false
            if (cam.activeArray == null || cam.maxAeRegions <= 0) return false
            meterPoint = floatArrayOf(x, y, size)
            return true
        }

        override fun setWbAuto() {
            wbMode = PhoneControls.WB_MODE_AUTO; wbKelvin = null; wbTint = null; wbGains = null
        }

        override fun setWbGains(r: Float, ge: Float, go: Float, b: Float) {
            wbMode = PhoneControls.WB_MODE_GAINS; wbKelvin = null; wbTint = null; wbGains = floatArrayOf(r, ge, go, b)
        }

        override fun setWbKelvin(kelvin: Int, tint: Float, gains: FloatArray) {
            wbMode = PhoneControls.WB_MODE_KELVIN; wbKelvin = kelvin; wbTint = tint; wbGains = gains
        }

        override fun holdWb(): Boolean {
            if (!hasMeasurement) return false
            wbMode = PhoneControls.WB_MODE_HOLD; wbKelvin = null; wbTint = null
            wbGains = floatArrayOf(1.9f, 1.0f, 1.0f, 1.7f)
            return true
        }

        override fun setFocusMode(mode: String, clearMeterPoint: Boolean) {
            focusMode = mode
            focusPoint = null
            if (clearMeterPoint) meterPoint = null
        }

        override fun setFocusDistance(diopters: Float) { focusDistance = diopters }

        override fun setFocusPoint(x: Float, y: Float, size: Float, alsoMeter: Boolean): Boolean {
            val cam = camera ?: return false
            if (cam.activeArray == null || cam.maxAfRegions <= 0 || CaptureRequest.CONTROL_AF_MODE_AUTO !in cam.afModes) return false
            lastFocusPointAlsoMeter = alsoMeter
            focusPoint = floatArrayOf(x, y, size)
            if (alsoMeter) {
                meterPoint = if (cam.maxAeRegions > 0 && iso == null) floatArrayOf(x, y, size) else null
            }
            focusMode = "point"
            return true
        }

        override fun setZoom(zoom: ZoomRequest) { this.zoom = zoom }
        override fun setLowLight(on: Boolean) {}
        override fun setOis(on: Boolean) { ois = on }
        override fun setJpegQuality(quality: Int) {}
        override fun setFpsTarget(fps: Int) {}
        override fun setBitrate(bps: Int) {}
        override fun setCleanVideo(on: Boolean) {}
        override fun setNrMode(mode: Int) {}
        override fun setEdgeMode(mode: Int) {}
        override fun setBlackLevelLock(on: Boolean) {}
        override fun setTorch(on: Boolean) { torch = on }
        override fun setCameraOn(on: Boolean) {}
        override fun requestKeyFrame() {}
    }

    private fun makeControls(initial: CameraEntry = backFull): Pair<FakeTarget, PhoneControls> {
        val target = FakeTarget(listOf(backFull, teleFull, frontFixed, noMeterLens), initial)
        return target to PhoneControls(target)
    }

    @Test
    fun `locked group refuses both computer and phone controls naming the group`() {
        val (target, controls) = makeControls()
        controls.setLocked(ControlGroup.WB, true)

        val computerRefused = controls.handleHttp(mapOf("action" to "wb_kelvin", "kelvin" to "4500", "tint" to "0"))
        assertEquals(ControlResult(ok = false, error = "locked", group = "wb"), computerRefused)
        assertEquals("""{"ok":false,"error":"locked","group":"wb"}""", Json.encodeToString(ControlResult.serializer(), computerRefused))

        val phoneRefused = controls.apply("wb_auto")
        assertEquals(ControlResult(ok = false, error = "locked", group = "wb"), phoneRefused)
        assertEquals(0, controls.state().revs[ControlGroup.WB])

        // Other unlocked groups and desktop-only settings still work.
        assertTrue(controls.handleHttp(mapOf("action" to "ae_comp", "value" to "2")).ok)
        assertTrue(controls.handleHttp(mapOf("action" to "torch", "value" to "1")).ok)
        assertEquals(2, target.aeComp)
        assertTrue(target.torch)

        // Unlocking allows the control again.
        controls.setLocked(ControlGroup.WB, false)
        assertTrue(controls.handleHttp(mapOf("action" to "wb_kelvin", "kelvin" to "4500", "tint" to "10")).ok)
        assertEquals(4500, target.wbKelvin)
    }

    @Test
    fun `stale check refuses computer edits behind phone edits but allows computer edits and unversioned calls`() {
        val (target, controls) = makeControls()

        // Phone edits wb -> rev 1, origin phone.
        assertTrue(controls.apply("wb_kelvin", mapOf("kelvin" to "4200", "tint" to "0")).ok)
        assertEquals(1, controls.state().revs[ControlGroup.WB])
        assertEquals(ControlOrigin.PHONE, controls.state().origin[ControlGroup.WB])

        // Computer sends stale rev 0 -> refused with stale, group, rev.
        val stale = controls.handleHttp(mapOf("action" to "wb_kelvin", "kelvin" to "6000", "tint" to "0", "rev" to "0"))
        assertEquals(ControlResult(ok = false, error = "stale", group = "wb", rev = 1), stale)
        assertEquals("""{"ok":false,"error":"stale","group":"wb","rev":1}""", Json.encodeToString(ControlResult.serializer(), stale))
        assertEquals(4200, target.wbKelvin)

        // Computer sends matching rev 1 -> accepted, rev becomes 2, origin becomes computer.
        assertTrue(controls.handleHttp(mapOf("action" to "wb_kelvin", "kelvin" to "6000", "tint" to "0", "rev" to "1")).ok)
        assertEquals(6000, target.wbKelvin)
        assertEquals(2, controls.state().revs[ControlGroup.WB])
        assertEquals(ControlOrigin.COMPUTER, controls.state().origin[ControlGroup.WB])

        // Computer sends another edit with older rev 1 while origin is computer -> accepted (rapid slider drags).
        assertTrue(controls.handleHttp(mapOf("action" to "wb_kelvin", "kelvin" to "6200", "tint" to "0", "rev" to "1")).ok)
        assertEquals(6200, target.wbKelvin)
        assertEquals(3, controls.state().revs[ControlGroup.WB])

        // Phone edits again -> rev 4, origin phone.
        assertTrue(controls.apply("wb_kelvin", mapOf("kelvin" to "5000", "tint" to "0")).ok)
        assertEquals(4, controls.state().revs[ControlGroup.WB])

        // Control without rev (scripts, MCP) is applied even when phone moved rev.
        assertTrue(controls.handleHttp(mapOf("action" to "wb_kelvin", "kelvin" to "5300", "tint" to "0")).ok)
        assertEquals(5300, target.wbKelvin)
        assertEquals(5, controls.state().revs[ControlGroup.WB])
        assertEquals(ControlOrigin.COMPUTER, controls.state().origin[ControlGroup.WB])
    }

    @Test
    fun `revs bump from both sides and desktop-only actions never bump revs`() {
        val (_, controls) = makeControls()

        assertTrue(controls.apply("exposure", mapOf("iso" to "400", "shutter" to "16666666")).ok)
        assertEquals(1, controls.state().revs[ControlGroup.EXPOSURE])
        assertEquals(ControlOrigin.PHONE, controls.state().origin[ControlGroup.EXPOSURE])

        assertTrue(controls.handleHttp(mapOf("action" to "auto", "rev" to "1")).ok)
        assertEquals(2, controls.state().revs[ControlGroup.EXPOSURE])
        assertEquals(ControlOrigin.COMPUTER, controls.state().origin[ControlGroup.EXPOSURE])

        assertTrue(controls.apply("zoom", mapOf("ratio" to "2.5", "crop" to "1", "x" to "0.5", "y" to "0.5")).ok)
        assertEquals(1, controls.state().revs[ControlGroup.ZOOM])
        assertEquals(2.5f, controls.state().zoom.ratio)

        val before = controls.state().revs
        for (action in listOf(
            mapOf("action" to "torch", "value" to "1"),
            mapOf("action" to "ois", "value" to "0"),
            mapOf("action" to "nr_mode", "value" to "2"),
            mapOf("action" to "edge_mode", "value" to "2"),
            mapOf("action" to "jpeg_quality", "value" to "90"),
            mapOf("action" to "fps_target", "value" to "60"),
            mapOf("action" to "bitrate", "value" to "-1"),
            mapOf("action" to "low_light", "value" to "1"),
            mapOf("action" to "clean_video", "value" to "1"),
            mapOf("action" to "black_level_lock", "value" to "1"),
            mapOf("action" to "resolution", "width" to "1920", "height" to "1080"),
            mapOf("action" to "camera_on", "value" to "1"),
            mapOf("action" to "keyframe"),
        )) {
            assertTrue(controls.handleHttp(action).ok, "expected ok for $action")
        }
        assertEquals(before, controls.state().revs)
    }

    @Test
    fun `focus_point respects exposure and focus locks`() {
        val (target, controls) = makeControls()

        // Seed a meter point first, then lock exposure.
        assertTrue(controls.apply("meter_point", mapOf("x" to "0.2", "y" to "0.3")).ok)
        val expRevBefore = controls.state().revs[ControlGroup.EXPOSURE]!!
        controls.setLocked(ControlGroup.EXPOSURE, true)

        // focus_point with exposure locked focuses without moving AE regions or bumping exposure rev.
        assertTrue(controls.apply("focus_point", mapOf("x" to "0.8", "y" to "0.7")).ok)
        assertEquals(false, target.lastFocusPointAlsoMeter)
        assertEquals("point", target.focusMode)
        assertEquals(0.8f, target.focusPoint!![0])
        assertEquals(0.2f, target.meterPoint!![0])
        assertEquals(1, controls.state().revs[ControlGroup.FOCUS])
        assertEquals(expRevBefore, controls.state().revs[ControlGroup.EXPOSURE])

        // focus_mode with exposure locked also keeps meterPoint untouched.
        assertTrue(controls.apply("focus_mode", mapOf("value" to "continuous")).ok)
        assertEquals(0.2f, target.meterPoint!![0])
        assertEquals(expRevBefore, controls.state().revs[ControlGroup.EXPOSURE])

        // Unlock exposure, lock focus: focus_point only meters when the lens can.
        controls.setLocked(ControlGroup.EXPOSURE, false)
        controls.setLocked(ControlGroup.FOCUS, true)
        val focusRevBefore = controls.state().revs[ControlGroup.FOCUS]!!
        assertTrue(controls.apply("focus_point", mapOf("x" to "0.6", "y" to "0.4")).ok)
        assertEquals("continuous", target.focusMode)
        assertNull(target.focusPoint)
        assertEquals(0.6f, target.meterPoint!![0])
        assertEquals(focusRevBefore, controls.state().revs[ControlGroup.FOCUS])
        assertEquals(expRevBefore + 1, controls.state().revs[ControlGroup.EXPOSURE])

        // Both focus and exposure locked -> refused with locked on focus.
        controls.setLocked(ControlGroup.EXPOSURE, true)
        assertEquals(
            ControlResult(ok = false, error = "locked", group = "focus"),
            controls.handleHttp(mapOf("action" to "focus_point", "x" to "0.5", "y" to "0.5")),
        )

        // On a lens that cannot meter, focus_point with focus locked is refused with locked on focus.
        val (_, noMeterControls) = makeControls(initial = noMeterLens)
        noMeterControls.setLocked(ControlGroup.FOCUS, true)
        assertEquals(
            ControlResult(ok = false, error = "locked", group = "focus"),
            noMeterControls.apply("focus_point", mapOf("x" to "0.5", "y" to "0.5")),
        )
    }

    @Test
    fun `lens switch is refused when the new lens cannot keep a locked manual value`() {
        val (target, controls) = makeControls()

        // Locked manual focus blocks switch to fixed-focus front lens, but allows tele lens with manual focus.
        assertTrue(controls.apply("focus_mode", mapOf("value" to "manual")).ok)
        controls.setLocked(ControlGroup.FOCUS, true)
        assertEquals(
            ControlResult(ok = false, error = "locked", group = "focus"),
            controls.handleHttp(mapOf("action" to "camera", "id" to "1")),
        )
        assertEquals("0", target.camera?.id)
        assertTrue(controls.handleHttp(mapOf("action" to "camera", "id" to "2")).ok)
        assertEquals("2", target.camera?.id)
        controls.setLocked(ControlGroup.FOCUS, false)

        // Locked manual exposure blocks switch to front lens without manual sensor.
        assertTrue(controls.apply("exposure", mapOf("iso" to "400", "shutter" to "10000000")).ok)
        controls.setLocked(ControlGroup.EXPOSURE, true)
        assertEquals(
            ControlResult(ok = false, error = "locked", group = "exposure"),
            controls.apply("camera", mapOf("id" to "1")),
        )
        controls.setLocked(ControlGroup.EXPOSURE, false)

        // Locked Kelvin WB blocks switch to front lens without manual WB.
        assertTrue(controls.apply("wb_kelvin", mapOf("kelvin" to "5000", "tint" to "0")).ok)
        controls.setLocked(ControlGroup.WB, true)
        assertEquals(
            ControlResult(ok = false, error = "locked", group = "wb"),
            controls.apply("camera", mapOf("id" to "1")),
        )
        controls.setLocked(ControlGroup.WB, false)

        // With locks cleared, switching to front drops manual focus, manual exposure and manual WB and bumps all their revs.
        val revsBefore = controls.state().revs
        assertTrue(controls.apply("camera", mapOf("id" to "1")).ok)
        assertEquals("1", target.camera?.id)
        assertNull(target.iso)
        assertNull(target.shutterNs)
        assertEquals(PhoneControls.WB_MODE_AUTO, target.wbMode)
        assertEquals("continuous", target.focusMode)
        val revsAfter = controls.state().revs
        assertEquals(revsBefore[ControlGroup.LENS]!! + 1, revsAfter[ControlGroup.LENS])
        assertEquals(revsBefore[ControlGroup.EXPOSURE]!! + 1, revsAfter[ControlGroup.EXPOSURE])
        assertEquals(revsBefore[ControlGroup.WB]!! + 1, revsAfter[ControlGroup.WB])
        assertEquals(revsBefore[ControlGroup.FOCUS]!! + 1, revsAfter[ControlGroup.FOCUS])
    }

    @Test
    fun `lens switch with locked point focus is refused because another sensor drops point focus`() {
        val (target, controls) = makeControls()
        assertTrue(controls.apply("focus_point", mapOf("x" to "0.5", "y" to "0.5")).ok)
        controls.setLocked(ControlGroup.FOCUS, true)
        assertEquals(
            ControlResult(ok = false, error = "locked", group = "focus"),
            controls.apply("camera", mapOf("id" to "2")),
        )
        assertEquals("0", target.camera?.id)
    }

    @Test
    fun `kelvin conversion matches Rust kelvin_to_rggb formula`() {
        // Expected values computed directly from rust/crates/shell/src/plugins/camera_control.rs kelvin_to_rggb.
        fun assertGains(kelvin: Double, tint: Double, r: Double, g: Double, b: Double) {
            val got = PhoneControls.kelvinToRggb(kelvin, tint)
            assertEquals(4, got.size)
            assertEquals(r.toFloat(), got[0], 1e-5f, "r for ($kelvin, $tint)")
            assertEquals(g.toFloat(), got[1], 1e-5f, "ge for ($kelvin, $tint)")
            assertEquals(g.toFloat(), got[2], 1e-5f, "go for ($kelvin, $tint)")
            assertEquals(b.toFloat(), got[3], 1e-5f, "b for ($kelvin, $tint)")
        }

        // Neutral 5500 K, tint 0 -> (2.0, 1.0, 1.0, 2.0)
        assertGains(5500.0, 0.0, 2.0, 1.0, 2.0)
        // Warm 2000 K, tint 0 -> t = -3500/5500 = -7/11
        assertGains(2000.0, 0.0, 1.2866648980094317, 1.0, 3.1088125635418384)
        // Cool 10000 K, tint 0 -> t = 4500/5500 = 9/11
        assertGains(10000.0, 0.0, 3.5263650199840848, 1.0, 1.1343125221954626)
        // 3200 K, tint -150 -> t = -2300/5500, g = 1.0 - (-150/500) = 1.3
        assertGains(3200.0, -150.0, 1.4967343463256670, 1.3, 2.6724849401763242)
        // 7500 K, tint +150 -> t = 2000/5500 = 4/11, g = 1.0 - (150/500) = 0.7
        assertGains(7500.0, 150.0, 2.5733297960188635, 0.7, 1.5544062817709192)

        // wb_kelvin clamps inputs and stores wb_mode, wb_kelvin and wb_tint.
        val (target, controls) = makeControls()
        assertTrue(controls.handleHttp(mapOf("action" to "wb_kelvin", "kelvin" to "15000", "tint" to "300")).ok)
        assertEquals(PhoneControls.WB_MODE_KELVIN, target.wbMode)
        assertEquals(10000, target.wbKelvin)
        assertEquals(150f, target.wbTint)
        assertNotNull(target.wbGains)
        assertEquals(PhoneControls.kelvinToRggb(10000.0, 150.0).toList(), target.wbGains!!.toList())
    }

    @Test
    fun `wb_hold is refused without a measurement and after a lens switch`() {
        val (target, controls) = makeControls()

        // No measurement yet -> refused with no_measurement and rev stays 0.
        val missing = controls.apply("wb_hold")
        assertEquals(ControlResult(ok = false, error = "no_measurement"), missing)
        assertEquals(0, controls.state().revs[ControlGroup.WB])

        // Once a frame has measured gains + CCM, wb_hold succeeds.
        target.hasMeasurement = true
        assertTrue(controls.apply("wb_hold").ok)
        assertEquals(PhoneControls.WB_MODE_HOLD, target.wbMode)
        assertNull(target.wbKelvin)
        assertNull(target.wbTint)
        assertEquals(1, controls.state().revs[ControlGroup.WB])

        // Switching lenses clears measurements so a fresh wb_hold is refused until a new frame arrives.
        assertTrue(controls.apply("camera", mapOf("id" to "2")).ok)
        assertEquals(ControlResult(ok = false, error = "no_measurement"), controls.apply("wb_hold"))
    }

    @Test
    fun `exposure action sets iso and shutter atomically and clamps to lens range`() {
        val (target, controls) = makeControls()

        // Bad shutter leaves iso untouched and does not bump rev.
        assertFalse(controls.handleHttp(mapOf("action" to "exposure", "iso" to "400", "shutter" to "0")).ok)
        assertNull(target.iso)
        assertEquals(0, controls.state().revs[ControlGroup.EXPOSURE])

        // Out-of-range positive values are clamped to the lens range.
        assertTrue(controls.handleHttp(mapOf("action" to "exposure", "iso" to "99999", "shutter" to "50000")).ok)
        assertEquals(6400, target.iso)
        assertEquals(100_000L, target.shutterNs)
        assertEquals(1, controls.state().revs[ControlGroup.EXPOSURE])
    }

    @Test
    fun `long poll answers immediately on mismatch, wakes on change, and answers at timeout`() {
        val (_, controls) = makeControls()

        // Missing or different revs answers immediately.
        val immediate = controls.waitForChanges("revs=1,0,0,0,0&locks=", timeoutMs = 5_000L)
        assertNotNull(immediate)
        assertEquals(0, immediate!!.revs["exposure"])

        // Matching query holds until a change arrives and wakes promptly.
        val resultRef = AtomicReference<ChangesResult?>()
        val done = CountDownLatch(1)
        val startedAt = System.nanoTime()
        Thread {
            resultRef.set(controls.waitForChanges("revs=0,0,0,0,0&locks=", timeoutMs = 5_000L))
            done.countDown()
        }.start()
        Thread.sleep(50)
        controls.setLocked(ControlGroup.ZOOM, true)
        assertTrue(done.await(2, TimeUnit.SECONDS))
        val elapsedMs = (System.nanoTime() - startedAt) / 1_000_000L
        assertTrue(elapsedMs < 2_000L, "expected prompt wakeup, took ${elapsedMs}ms")
        assertEquals(listOf("zoom"), resultRef.get()?.locked)

        // Matching query with no change holds until timeout and returns the same state.
        val timeoutStart = System.nanoTime()
        val timedOut = controls.waitForChanges("revs=0,0,0,0,0&locks=zoom", timeoutMs = 120L)
        val waitedMs = (System.nanoTime() - timeoutStart) / 1_000_000L
        assertNotNull(timedOut)
        assertTrue(waitedMs >= 100L, "expected wait near timeout, waited ${waitedMs}ms")
        assertEquals(listOf("zoom"), timedOut!!.locked)
    }

    @Test
    fun `UI listener hears control, lock and enabled updates until removed`() {
        val (_, controls) = makeControls()
        val seen = mutableListOf<PhoneControlState>()
        val listener: (PhoneControlState) -> Unit = { seen += it }
        controls.addListener(listener)

        controls.setEnabled(false)
        controls.setLocked(ControlGroup.LENS, true)
        controls.apply("ae_comp", mapOf("value" to "-2"))

        assertEquals(3, seen.size)
        assertFalse(seen[0].enabled)
        assertEquals(setOf(ControlGroup.LENS), seen[1].locked)
        assertEquals(-2, seen[2].aeComp)
        assertEquals(1, seen[2].revs[ControlGroup.EXPOSURE])

        controls.removeListener(listener)
        controls.setLocked(ControlGroup.LENS, false)
        assertEquals(3, seen.size)
    }
}
