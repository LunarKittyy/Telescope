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
import kotlin.math.cos
import kotlin.math.sin

class PhoneControlsTest {
    private val backFull = TestCameras.backFull
    private val limitedWithLocks = TestCameras.limitedWithLocks
    private val frontFixedNoLocks = TestCameras.frontFixedNoLocks

    private fun makeControls(initial: CameraEntry = backFull): Pair<FakeTarget, PhoneControls> {
        val target = FakeTarget(listOf(backFull, limitedWithLocks, frontFixedNoLocks), initial)
        return target to PhoneControls(target)
    }

    @Test
    fun `computer always wins over phone edits with no lock or stale refusals`() {
        val (target, controls) = makeControls()

        // Phone edits wb -> rev 1, origin phone.
        assertTrue(controls.apply("wb_kelvin", mapOf("kelvin" to "4200", "tint" to "0")).ok)
        assertEquals(1, controls.state().revs[ControlGroup.WB])
        assertEquals(ControlOrigin.PHONE, controls.state().origin[ControlGroup.WB])

        // Computer overwrites wb even without rev or with an older rev: never refused.
        assertTrue(controls.handleHttp(mapOf("action" to "wb_kelvin", "kelvin" to "6000", "tint" to "0", "rev" to "0")).ok)
        assertEquals(6000, target.wbKelvin)
        assertEquals(2, controls.state().revs[ControlGroup.WB])
        assertEquals(ControlOrigin.COMPUTER, controls.state().origin[ControlGroup.WB])

        // Camera2 auto-hold locks also never block computer controls.
        assertTrue(controls.apply("ae_lock", mapOf("value" to "1")).ok)
        assertTrue(controls.state().aeLock)
        assertTrue(controls.handleHttp(mapOf("action" to "auto")).ok)
        assertFalse(controls.state().aeLock)
    }

    @Test
    fun `revs bump from both sides and desktop-only actions never bump revs`() {
        val (_, controls) = makeControls()

        assertTrue(controls.apply("exposure", mapOf("iso" to "400", "shutter" to "16666666")).ok)
        assertEquals(1, controls.state().revs[ControlGroup.EXPOSURE])
        assertEquals(ControlOrigin.PHONE, controls.state().origin[ControlGroup.EXPOSURE])

        assertTrue(controls.handleHttp(mapOf("action" to "auto")).ok)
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
    fun `ae_lock, awb_lock and af_lock update state, bump group revs, and drop on a lens without them`() {
        val (target, controls) = makeControls(initial = limitedWithLocks)

        assertTrue(controls.apply("ae_lock", mapOf("value" to "1")).ok)
        assertTrue(controls.apply("awb_lock", mapOf("value" to "1")).ok)
        assertTrue(controls.apply("af_lock", mapOf("value" to "1")).ok)
        assertTrue(controls.state().aeLock)
        assertTrue(controls.state().awbLock)
        assertTrue(controls.state().afLock)
        assertEquals(1, controls.state().revs[ControlGroup.EXPOSURE])
        assertEquals(1, controls.state().revs[ControlGroup.WB])
        assertEquals(1, controls.state().revs[ControlGroup.FOCUS])

        // Switching to backFull (which supports all three locks) keeps them without bumping their group revs.
        assertTrue(controls.apply("camera", mapOf("id" to "0")).ok)
        assertEquals("0", target.camera?.id)
        assertTrue(controls.state().aeLock)
        assertTrue(controls.state().awbLock)
        assertTrue(controls.state().afLock)
        assertEquals(1, controls.state().revs[ControlGroup.LENS])
        assertEquals(1, controls.state().revs[ControlGroup.EXPOSURE])
        assertEquals(1, controls.state().revs[ControlGroup.WB])
        assertEquals(1, controls.state().revs[ControlGroup.FOCUS])

        // Switching to frontFixedNoLocks drops all three locks and bumps exposure, wb and focus revs.
        assertTrue(controls.apply("camera", mapOf("id" to "1")).ok)
        assertEquals("1", target.camera?.id)
        assertFalse(controls.state().aeLock)
        assertFalse(controls.state().awbLock)
        assertFalse(controls.state().afLock)
        assertEquals(2, controls.state().revs[ControlGroup.LENS])
        assertEquals(2, controls.state().revs[ControlGroup.EXPOSURE])
        assertEquals(2, controls.state().revs[ControlGroup.WB])
        assertEquals(2, controls.state().revs[ControlGroup.FOCUS])
    }

    @Test
    fun `the computer's lens and zoom numbers are echoed`() {
        val (_, controls) = makeControls()
        assertEquals("" to 0L, controls.applied())
        fun send(action: String, seq: String, vararg more: Pair<String, String>) =
            controls.handleHttp(mapOf("action" to action, "session" to "a", "seq" to seq, *more))
        // A switch to the lens it's on moves nothing and still counts
        assertTrue(send("camera", "7", "id" to "0").ok)
        assertEquals("a" to 7L, controls.applied())
        // So does one it turns down
        assertFalse(send("zoom", "9").ok)
        assertEquals("a" to 9L, controls.applied())
        // The phone's own say has no number to give
        assertTrue(controls.apply("zoom", mapOf("ratio" to "2", "crop" to "1", "x" to "0.5", "y" to "0.5", "session" to "a", "seq" to "11")).ok)
        assertEquals("a" to 9L, controls.applied())
    }

    @Test
    fun `a late copy of a zoom doesn't crop the next lens`() {
        val (target, controls) = makeControls()
        val zoom = mapOf("action" to "zoom", "ratio" to "1", "crop" to "2", "x" to "0.5", "y" to "0.5", "session" to "a", "seq" to "1")
        assertTrue(controls.handleHttp(zoom).ok)
        assertTrue(controls.handleHttp(mapOf("action" to "camera", "id" to "1", "reset_zoom" to "1", "session" to "a", "seq" to "2")).ok)
        assertTrue(controls.handleHttp(zoom).ok)
        assertEquals(ZoomRequest(), target.zoom)
        // Another computer counts for itself
        assertTrue(controls.handleHttp(zoom + ("session" to "b")).ok)
        assertEquals(2f, target.zoom.crop)
    }

    @Test
    fun `the echo goes on from where the last stream left it`() {
        val saved = mutableListOf<Pair<String, Long>>()
        val controls = PhoneControls(FakeTarget(listOf(backFull), backFull), appliedBefore = "a" to 20L, onApplied = { s, n -> saved += s to n })
        assertEquals("a" to 20L, controls.applied())
        controls.handleHttp(mapOf("action" to "camera", "id" to "0", "session" to "a", "seq" to "19"))
        controls.handleHttp(mapOf("action" to "camera", "id" to "0", "session" to "a", "seq" to "21"))
        assertEquals("a" to 21L, controls.applied())
        assertEquals(listOf("a" to 21L), saved)
    }

    @Test
    fun `a numbered camera control is echoed and noted, whether or not it switches`() {
        val (target, controls) = makeControls()
        val same = controls.handleHttp(mapOf("action" to "camera", "id" to backFull.id, "switch" to "41"))
        val other = controls.handleHttp(mapOf("action" to "camera", "id" to limitedWithLocks.id, "switch" to "42"))
        assertEquals(41L to 42L, same.switch to other.switch)
        assertEquals(listOf(41L, 42L), target.switches)
        assertNull(controls.handleHttp(mapOf("action" to "camera", "id" to backFull.id)).switch)
    }

    @Test
    fun `a lens switch from the computer starts the new lens unzoomed`() {
        val (target, controls) = makeControls()
        assertTrue(controls.apply("zoom", mapOf("ratio" to "2", "crop" to "1.5", "x" to "0.2", "y" to "0.5")).ok)

        assertTrue(controls.handleHttp(mapOf("action" to "camera", "id" to "1", "reset_zoom" to "1")).ok)
        assertEquals(ZoomRequest(), target.zoom)

        // A switch on the phone leaves the zoom alone
        assertTrue(controls.apply("zoom", mapOf("ratio" to "2", "crop" to "1", "x" to "0.5", "y" to "0.5")).ok)
        assertTrue(controls.apply("camera", mapOf("id" to "0")).ok)
        assertEquals(2f, target.zoom.ratio)
    }

    @Test
    fun `lens switch drops unsupported manual modes and bumps side-effect group revs`() {
        val (target, controls) = makeControls()

        assertTrue(controls.apply("exposure", mapOf("iso" to "400", "shutter" to "10000000")).ok)
        assertTrue(controls.apply("wb_kelvin", mapOf("kelvin" to "5000", "tint" to "0")).ok)
        assertTrue(controls.apply("focus_mode", mapOf("value" to "manual")).ok)
        val before = controls.state().revs

        assertTrue(controls.apply("camera", mapOf("id" to "1")).ok)
        assertNull(target.iso)
        assertNull(target.shutterNs)
        assertEquals(PhoneControls.WB_MODE_AUTO, target.wbMode)
        assertEquals("continuous", target.focusMode)
        val after = controls.state().revs
        assertEquals(before[ControlGroup.LENS]!! + 1, after[ControlGroup.LENS])
        assertEquals(before[ControlGroup.EXPOSURE]!! + 1, after[ControlGroup.EXPOSURE])
        assertEquals(before[ControlGroup.WB]!! + 1, after[ControlGroup.WB])
        assertEquals(before[ControlGroup.FOCUS]!! + 1, after[ControlGroup.FOCUS])
    }

    @Test
    fun `phone tap-to-focus switches to point from auto, manual and af_lock`() {
        val (target, controls) = makeControls()

        // Manual focus: phone focus_point leaves manual for point and bumps the focus rev.
        assertTrue(controls.apply("focus_mode", mapOf("value" to "manual")).ok)
        val manualRev = controls.state().revs[ControlGroup.FOCUS]!!
        assertTrue(controls.apply("focus_point", mapOf("x" to "0.3", "y" to "0.4")).ok)
        assertEquals("point", target.focusMode)
        assertEquals(0.3f to 0.4f, controls.state().focusPoint)
        assertEquals(manualRev + 1, controls.state().revs[ControlGroup.FOCUS])
        assertEquals(ControlOrigin.PHONE, controls.state().origin[ControlGroup.FOCUS])

        // AF lock clears point, and a phone tap leaves AF lock for point again.
        assertTrue(controls.apply("af_lock", mapOf("value" to "1")).ok)
        assertTrue(target.afLock)
        assertEquals("continuous", target.focusMode)
        assertNull(controls.state().focusPoint)
        val lockedRev = controls.state().revs[ControlGroup.FOCUS]!!
        assertTrue(controls.apply("focus_point", mapOf("x" to "0.7", "y" to "0.8")).ok)
        assertFalse(target.afLock)
        assertEquals("point", target.focusMode)
        assertEquals(0.7f to 0.8f, controls.state().focusPoint)
        assertEquals(lockedRev + 1, controls.state().revs[ControlGroup.FOCUS])
    }

    @Test
    fun `a temperature and tint become the channel gains`() {
        fun assertGains(kelvin: Double, tint: Double, r: Double, g: Double, b: Double) {
            val got = PhoneControls.kelvinToRggb(kelvin, tint)
            assertEquals(4, got.size)
            assertEquals(r.toFloat(), got[0], 1e-5f, "r for ($kelvin, $tint)")
            assertEquals(g.toFloat(), got[1], 1e-5f, "ge for ($kelvin, $tint)")
            assertEquals(g.toFloat(), got[2], 1e-5f, "go for ($kelvin, $tint)")
            assertEquals(b.toFloat(), got[3], 1e-5f, "b for ($kelvin, $tint)")
        }

        assertGains(5500.0, 0.0, 2.0, 1.0, 2.0)
        assertGains(2000.0, 0.0, 1.2866648980094317, 1.0, 3.1088125635418384)
        assertGains(10000.0, 0.0, 3.5263650199840848, 1.0, 1.1343125221954626)
        assertGains(3200.0, -150.0, 1.4967343463256670, 1.3, 2.6724849401763242)
        assertGains(7500.0, 150.0, 2.5733297960188635, 0.7, 1.5544062817709192)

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

        val missing = controls.apply("wb_hold")
        assertEquals(ControlResult(ok = false, error = "no_measurement"), missing)
        assertEquals(0, controls.state().revs[ControlGroup.WB])

        target.hasMeasurement = true
        assertTrue(controls.apply("wb_hold").ok)
        assertEquals(PhoneControls.WB_MODE_HOLD, target.wbMode)
        assertNull(target.wbKelvin)
        assertNull(target.wbTint)
        assertEquals(1, controls.state().revs[ControlGroup.WB])

        assertTrue(controls.apply("camera", mapOf("id" to "2")).ok)
        assertEquals(ControlResult(ok = false, error = "no_measurement"), controls.apply("wb_hold"))
    }

    @Test
    fun `exposure action sets iso and shutter atomically and clamps to lens range`() {
        val (target, controls) = makeControls()

        assertFalse(controls.handleHttp(mapOf("action" to "exposure", "iso" to "400", "shutter" to "0")).ok)
        assertNull(target.iso)
        assertEquals(0, controls.state().revs[ControlGroup.EXPOSURE])

        assertTrue(controls.handleHttp(mapOf("action" to "exposure", "iso" to "99999", "shutter" to "50000")).ok)
        assertEquals(6400, target.iso)
        assertEquals(100_000L, target.shutterNs)
        assertEquals(1, controls.state().revs[ControlGroup.EXPOSURE])
    }

    // A poll for [query] held inside waitForChanges (it reads the clock once for its deadline and once more as it starts to wait,
    // and holds the control lock until it waits), then [change] runs and the poll's answer comes back
    private fun pollAcross(query: String, change: (PhoneControls) -> Unit): ChangesResult? {
        val inside = CountDownLatch(2)
        val controls = PhoneControls(FakeTarget(listOf(backFull, limitedWithLocks, frontFixedNoLocks), backFull),
            clock = { inside.countDown(); System.nanoTime() / 1_000_000L })
        val answer = java.util.concurrent.CompletableFuture.supplyAsync { controls.waitForChanges(query, timeoutMs = 5_000L) }
        assertTrue(inside.await(2, TimeUnit.SECONDS))
        change(controls)
        return answer.get(2, TimeUnit.SECONDS)
    }

    @Test
    fun `long poll answers at once on a mismatch, wakes on a rev or orientation change, and answers at timeout`() {
        val (_, controls) = makeControls()

        // Different revs, or a stale orientation, answer immediately
        val immediate = controls.waitForChanges("revs=1,0,0,0,0", timeoutMs = 5_000L)
        assertNotNull(immediate)
        assertEquals(0, immediate!!.revs["exposure"])
        assertNull(immediate.orientation)
        assertFalse(Json.encodeToString(ChangesResult.serializer(), immediate).contains("orientation"))
        assertFalse(Json.encodeToString(ChangesResult.serializer(), immediate).contains("locked"))
        controls.setOrientation(90)
        assertEquals(90, controls.waitForChanges("revs=0,0,0,0,0&orientation=0", timeoutMs = 5_000L)?.orientation)
        // A poll with no orientation answers immediately once the phone has a reading
        assertEquals(90, controls.waitForChanges("revs=0,0,0,0,0", timeoutMs = 5_000L)?.orientation)

        // A matching query holds until a rev or the orientation moves
        val rev = pollAcross("revs=0,0,0,0,0&orientation=0") { it.apply("ae_comp", mapOf("value" to "1")) }
        assertEquals(1, rev?.revs?.get("exposure"))
        val turned = pollAcross("revs=0,0,0,0,0") { it.setOrientation(90) }
        assertEquals(90, turned?.orientation)
        assertEquals(true, pollAcross("revs=0,0,0,0,0") { it.setMicSilenced(true) }?.mic_silenced)
        assertEquals(false, controls.waitForChanges("revs=0,0,0,0,0&orientation=90&mic_silenced=1", timeoutMs = 5_000L)?.mic_silenced)

        // With nothing changing it holds to the timeout (a clock that jumps past it: the answer, not a real wait)
        var now = 0L
        val late = PhoneControls(FakeTarget(listOf(backFull), backFull), clock = { now.also { now += 500 } })
        assertNull(late.waitForChanges("revs=0,0,0,0,0&orientation=0", timeoutMs = 120L)?.orientation)
    }

    @Test
    fun `UI listener hears control and orientation updates until removed`() {
        val (_, controls) = makeControls()
        val seen = mutableListOf<PhoneControlState>()
        val listener: (PhoneControlState) -> Unit = { seen += it }
        controls.addListener(listener)

        controls.setOrientation(270)
        controls.handleHttp(mapOf("action" to "ae_comp", "value" to "-2"))

        assertEquals(2, seen.size)
        assertEquals(270, seen[0].orientation)
        assertEquals(-2, seen[1].aeComp)
        assertEquals(1, seen[1].revs[ControlGroup.EXPOSURE])

        controls.removeListener(listener)
        controls.setOrientation(180)
        assertEquals(2, seen.size)
    }

    @Test
    fun `iso alone leaves auto exposure on until the shutter is set too`() {
        val (target, controls) = makeControls()
        val cc = PhoneCameraControls(controls, { listOf(backFull) })

        assertTrue(controls.apply("iso", mapOf("value" to "800")).ok)
        assertTrue(controls.state().autoExposure)
        assertFalse(controls.state().manualExposure)
        assertTrue(cc.reading(CameraControl.ISO).auto)
        assertTrue(cc.reading(CameraControl.EV).enabled)
        // The ruler follows the frame, not the half that was typed in
        assertEquals(200.0, cc.reading(CameraControl.ISO).value)

        assertTrue(controls.apply("shutter", mapOf("value" to "10000000")).ok)
        assertFalse(controls.state().autoExposure)
        assertEquals(800.0, cc.reading(CameraControl.ISO).value)
        assertFalse(cc.reading(CameraControl.EV).enabled)

        // Auto clears a half that was left too
        controls.apply("auto")
        controls.apply("iso", mapOf("value" to "400"))
        cc.setAuto(CameraControl.ISO, true)
        assertNull(target.iso)
    }

    @Test
    fun `a lens without manual exposure never reports it manual`() {
        val (_, controls) = makeControls(limitedWithLocks)
        controls.apply("exposure", mapOf("iso" to "400", "shutter" to "10000000"))
        assertTrue(controls.state().autoExposure)
    }

    // The thread has reached the control lock and waits for it (nothing else it does before that parks)
    private fun awaitBlocked(thread: Thread) {
        val end = System.nanoTime() + 2_000_000_000L
        while (thread.state != Thread.State.WAITING && System.nanoTime() < end) Thread.onSpinWait()
        assertEquals(Thread.State.WAITING, thread.state)
    }

    @Test
    fun `state and revisions read inside consistent come from the same moment`() {
        val (_, controls) = makeControls()
        val racer = Thread { controls.handleHttp(mapOf("action" to "ae_comp", "value" to "5")) }
        val seen = controls.consistent {
            val before = controls.state().aeComp to controls.changesSnapshot().revs["exposure"]
            racer.start()
            awaitBlocked(racer)
            val after = controls.state().aeComp to controls.changesSnapshot().revs["exposure"]
            assertEquals(before, after)
            after
        }
        racer.join(2_000)
        assertEquals(0 to 0, seen)
        assertEquals(5, controls.state().aeComp)
        assertEquals(1, controls.state().revs[ControlGroup.EXPOSURE])
    }

    @Test
    fun `a transaction holds off the computer and tells listeners once`() {
        val (target, controls) = makeControls()
        val heard = mutableListOf<PhoneControlState>()
        controls.addListener { heard += it }
        val racer = Thread { controls.handleHttp(mapOf("action" to "camera", "id" to "1")) }

        controls.transaction {
            controls.apply("camera", mapOf("id" to "2"))
            racer.start()
            awaitBlocked(racer)
            // The computer's lens switch waits: this gesture's zoom lands on the lens it chose
            assertEquals("2", controls.state().camera?.id)
            controls.apply("zoom", mapOf("ratio" to "2", "crop" to "1", "x" to "0.5", "y" to "0.5"))
            assertEquals(0, heard.size)
        }
        racer.join(2_000)

        assertEquals(2f, target.zoom.ratio)
        assertEquals("1", target.camera?.id)
        assertEquals(2, heard.size)
        assertTrue(heard.any { it.revs[ControlGroup.ZOOM] == 1 && it.revs[ControlGroup.LENS] == 1 && it.camera?.id == "2" })
    }

    @Test
    fun `Overdrive takes its rate and size along, and half a size or a wild rate is kept out`() {
        val (target, controls) = makeControls()
        val before = controls.state().revs
        assertTrue(controls.handleHttp(mapOf("action" to "overdrive", "value" to "1", "fps" to "60", "width" to "1280", "height" to "720")).ok)
        assertEquals(60 to (1280 to 720), target.overdrive)
        controls.handleHttp(mapOf("action" to "overdrive", "value" to "1", "fps" to "999", "width" to "1280"))
        assertEquals(120 to null, target.overdrive)
        controls.handleHttp(mapOf("action" to "overdrive", "value" to "0"))
        assertNull(target.overdrive)
        assertEquals(before, controls.state().revs)
    }

    @Test
    fun `Overdrive taking over or letting go tells both sides that what can be set by hand changed`() {
        val (_, controls) = makeControls()
        val seen = mutableListOf<PhoneControlState>()
        controls.addListener { seen += it }
        val woken = pollAcross("revs=0,0,0,0,0&orientation=0") { it.lensChanged() }
        assertNotNull(woken)
        controls.lensChanged()
        for (group in listOf(ControlGroup.EXPOSURE, ControlGroup.WB, ControlGroup.FOCUS)) {
            assertEquals(1, controls.state().revs[group])
            assertEquals(ControlOrigin.PHONE, controls.state().origin[group])
        }
        assertEquals(0, controls.state().revs[ControlGroup.ZOOM] ?: 0)
        assertEquals(1, seen.size)
    }

    @Test
    fun `a phone that has not said how it is held is not taken for upright`() {
        val flat = DeviceOrientation()
        flat.update(0.2f, 0.1f, 9.8f)
        assertFalse(flat.known)
        flat.update(0f, 9.8f, 0f)
        assertTrue(flat.known)
        val (_, controls) = makeControls()
        assertNull(controls.orientation())
        controls.setOrientation(0)
        assertEquals(0, controls.orientation())
    }

    @Test
    fun `device orientation quantizes with hysteresis and keeps last value while flat`() {
        // Gravity vector for a phone turned `deg` clockwise from upright (looking at the screen).
        fun gravity(deg: Double, z: Float = 0f): Triple<Float, Float, Float> {
            val rad = Math.toRadians(deg)
            val g = 9.81
            return Triple((-g * sin(rad)).toFloat(), (g * cos(rad)).toFloat(), z)
        }

        val tracker = DeviceOrientation()
        // Initial upright reading -> 0.
        val (ux, uy, uz) = gravity(0.0)
        assertEquals(0, tracker.update(ux, uy, uz))

        // 50 degrees CW is past 45 but inside the 60 degree hysteresis band: stays 0.
        val (h1x, h1y, h1z) = gravity(50.0)
        assertEquals(0, tracker.update(h1x, h1y, h1z))

        // 65 degrees CW crosses hysteresis: switches to 90.
        val (h2x, h2y, h2z) = gravity(65.0)
        assertEquals(90, tracker.update(h2x, h2y, h2z))

        // Bouncing back to 40 degrees CW stays 90 (50 degrees away from 90 < 60).
        val (h3x, h3y, h3z) = gravity(40.0)
        assertEquals(90, tracker.update(h3x, h3y, h3z))

        // Lying flat on a table keeps the last held value (90).
        assertEquals(90, tracker.update(0.5f, 0.2f, 9.8f))
        assertEquals(90, tracker.update(-0.5f, -0.3f, -9.8f))

        // Upside down (180) and 90 CCW (270).
        val (d180x, d180y, d180z) = gravity(180.0)
        assertEquals(180, tracker.update(d180x, d180y, d180z))
        val (d270x, d270y, d270z) = gravity(270.0)
        assertEquals(270, tracker.update(d270x, d270y, d270z))

        // A swing from one side to the other across upright, in big jumps, lands on the other side
        val swung = DeviceOrientation()
        for (deg in listOf(90.0, 30.0, -30.0, -90.0)) {
            val (x, y, z) = gravity(deg)
            swung.update(x, y, z)
        }
        assertEquals(270, swung.degrees)
        val (bx, by, bz) = gravity(90.0)
        assertEquals(90, swung.update(bx, by, bz))

        // First non-flat reading snaps immediately to its quadrant without hysteresis lag.
        val fresh = DeviceOrientation()
        val (sx, sy, sz) = gravity(270.0)
        assertEquals(270, fresh.update(sx, sy, sz))
    }

    @Test
    fun `the accelerometer shows a turn after two readings and ignores a shake`() {
        val tracker = DeviceOrientation()
        var smoothed: FloatArray? = null
        fun feed(x: Float, y: Float): Int {
            smoothed = CoarseOrientation.smooth(smoothed, floatArrayOf(x, y, 0f))
            return tracker.update(smoothed!![0], smoothed!![1], smoothed!![2])
        }
        assertEquals(0, feed(0f, 9.8f))
        // Shaken sideways by about as much as gravity
        for (x in listOf(9f, -9f, 9f, -9f)) assertEquals(0, feed(x, 9.8f))
        repeat(5) { feed(0f, 9.8f) }
        feed(-9.8f, 0f)
        assertEquals(90, feed(-9.8f, 0f))
    }

    @Test
    fun `only Android's own gravity sensor counts as software`() {
        assertTrue(CoarseOrientation.isSoftware("AOSP"))
        assertFalse(CoarseOrientation.isSoftware("STMicro"))
        assertFalse(CoarseOrientation.isSoftware(null))
    }
}

// Three lenses to try controls against: one with every manual control and lock, one with locks only, a front one with neither
internal object TestCameras {
    val backFull = CameraEntry(
        id = "0", logicalId = null, label = "Back ~24mm OIS", hasOis = true,
        isoMin = 50, isoMax = 6400, shutterMinNs = 100_000L, shutterMaxNs = 1_000_000_000L,
        supportsManualSensor = true, supportsManualWB = true, supportsManualFocus = true,
        supportsAeLock = true, supportsAwbLock = true, supportsAfLock = true,
        minFocusDistance = 10f, aeCompMin = -12, aeCompMax = 12, supportsFlash = true,
        afModes = setOf(CaptureRequest.CONTROL_AF_MODE_CONTINUOUS_VIDEO, CaptureRequest.CONTROL_AF_MODE_AUTO),
        maxAfRegions = 1, maxAeRegions = 1, activeArray = SensorBox(0, 0, 4000, 3000),
        zoomRatioMax = 10f, cropZoomMax = 8f, freeformCrop = true,
    )

    val limitedWithLocks = CameraEntry(
        id = "2", logicalId = null, label = "Back ~13mm", hasOis = false,
        isoMin = 50, isoMax = 3200, shutterMinNs = 100_000L, shutterMaxNs = 500_000_000L,
        supportsManualSensor = false, supportsManualWB = false, supportsManualFocus = false,
        supportsAeLock = true, supportsAwbLock = true, supportsAfLock = true,
        minFocusDistance = 5f, aeCompMin = -8, aeCompMax = 8, supportsFlash = false,
        afModes = setOf(CaptureRequest.CONTROL_AF_MODE_CONTINUOUS_VIDEO, CaptureRequest.CONTROL_AF_MODE_AUTO),
        maxAfRegions = 1, maxAeRegions = 1, activeArray = SensorBox(0, 0, 3200, 2400),
    )

    val frontFixedNoLocks = CameraEntry(
        id = "1", logicalId = null, label = "Front ~25mm", hasOis = false,
        isoMin = 50, isoMax = 3200, shutterMinNs = 100_000L, shutterMaxNs = 500_000_000L,
        supportsManualSensor = false, supportsManualWB = false, supportsManualFocus = false,
        supportsAeLock = false, supportsAwbLock = false, supportsAfLock = false,
        minFocusDistance = 0f, aeCompMin = -8, aeCompMax = 8, supportsFlash = false,
        afModes = setOf(CaptureRequest.CONTROL_AF_MODE_OFF),
        maxAfRegions = 0, maxAeRegions = 1, activeArray = SensorBox(0, 0, 3200, 2400),
    )
}

// A camera for PhoneControls to drive; the frame values stand for what auto has the camera at and tests move them
internal class FakeTarget(private val list: List<CameraEntry>, initial: CameraEntry = list.first()) : ControlTarget {
    val switches = mutableListOf<Long>()
    override fun noteSwitch(number: Long) { switches += number }
    var camera: CameraEntry? = initial
        private set
    var iso: Int? = null
        private set
    var shutterNs: Long? = null
        private set
    var frameIso: Int? = 200
    var frameShutterNs: Long? = 8_333_333L
    var aeComp: Int = 0
        private set
    var aeLock: Boolean = false
        private set
    var wbMode: String = PhoneControls.WB_MODE_AUTO
        private set
    var wbKelvin: Int? = null
        private set
    var wbTint: Float? = null
        private set
    var wbGains: FloatArray? = null
        private set
    var awbLock: Boolean = false
        private set
    var hasMeasurement: Boolean = false
    var focusMode: String = "continuous"
        private set
    var focusDistance: Float = 0f
        private set
    var lensFocus: Float? = 1.2f
    var afLock: Boolean = false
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

    override fun cameras(): List<CameraEntry> = list

    override fun snapshot() = TargetSnapshot(
        camera = camera,
        iso = iso,
        shutterNs = shutterNs,
        frameIso = frameIso,
        frameShutterNs = frameShutterNs,
        aeComp = aeComp,
        aeLock = aeLock,
        wbMode = wbMode,
        wbKelvin = wbKelvin,
        wbTint = wbTint,
        awbLock = awbLock,
        focusMode = focusMode,
        focusDistance = focusDistance,
        lensFocus = lensFocus,
        afLock = afLock,
        hasMeterPoint = meterPoint != null,
        zoom = zoom,
        focusPoint = if (focusMode == "point") focusPoint?.let { it[0] to it[1] } else null,
        torch = torch,
        overdrive = overdrive != null,
    )

    // What the last "overdrive" asked for: the rate and size, null while it's off
    var overdrive: Pair<Int?, Pair<Int, Int>?>? = null
        private set
    override fun setOverdrive(on: Boolean, fps: Int?, size: Pair<Int, Int>?) { overdrive = if (on) fps to size else null }

    override fun switchCamera(entry: CameraEntry) {
        val reset = LensReset.of(entry, iso = iso, shutterNs = shutterNs, focusDistance = focusDistance, aeLock = aeLock,
            meterPoint = meterPoint != null, wbMode = wbMode, awbLock = awbLock, focusMode = focusMode, afLock = afLock)
        if (reset.manualExposure) { iso = null; shutterNs = null } else { iso = reset.iso; shutterNs = reset.shutterNs }
        focusDistance = reset.focusDistance
        if (reset.aeLock) aeLock = false
        if (reset.manualWb) { wbMode = PhoneControls.WB_MODE_AUTO; wbKelvin = null; wbTint = null; wbGains = null }
        if (reset.awbLock) awbLock = false
        if (reset.manualFocus || reset.focusPoint) focusMode = "continuous"
        if (reset.afLock) afLock = false
        if (reset.focusPoint) focusPoint = null
        if (reset.meterPoint) meterPoint = null
        hasMeasurement = false
        camera = entry
    }

    override fun switchResolution(width: Int, height: Int) {}
    override fun setIso(iso: Int) { aeLock = false; this.iso = iso }
    override fun setShutter(ns: Long) { aeLock = false; this.shutterNs = ns }
    override fun setExposure(iso: Int, ns: Long) { aeLock = false; this.iso = iso; this.shutterNs = ns }
    override fun setAuto() { aeLock = false; iso = null; shutterNs = null }
    override fun setAeComp(steps: Int) { aeComp = steps }

    override fun setAeLock(on: Boolean) {
        if (on && camera?.supportsAeLock == true) {
            iso = null; shutterNs = null; aeLock = true
        } else {
            aeLock = false
        }
    }

    override fun setMeterPoint(x: Float, y: Float, size: Float): Boolean {
        val cam = camera ?: return false
        if (cam.activeArray == null || cam.maxAeRegions <= 0) return false
        meterPoint = floatArrayOf(x, y, size)
        return true
    }

    override fun setWbAuto() {
        awbLock = false; wbMode = PhoneControls.WB_MODE_AUTO; wbKelvin = null; wbTint = null; wbGains = null
    }

    override fun setWbKelvin(kelvin: Int, tint: Float, gains: FloatArray) {
        awbLock = false; wbMode = PhoneControls.WB_MODE_KELVIN; wbKelvin = kelvin; wbTint = tint; wbGains = gains
    }

    // A camera that takes a few frames to hand off: the pair lands only when settleHold runs
    var holdPending = false
    var holds = 0
        private set

    override fun holdExposure(): ExposureHold {
        val i = frameIso ?: return ExposureHold.FAILED
        val ns = frameShutterNs ?: return ExposureHold.FAILED
        holds++
        if (holdPending) return ExposureHold.PENDING
        setExposure(i, ns)
        return ExposureHold.DONE
    }

    fun settleHold(iso: Int, ns: Long) { setExposure(iso, ns) }

    override fun holdWb(): Boolean {
        if (!hasMeasurement) return false
        awbLock = false; wbMode = PhoneControls.WB_MODE_HOLD; wbKelvin = null; wbTint = null
        wbGains = floatArrayOf(1.9f, 1.0f, 1.0f, 1.7f)
        return true
    }

    override fun setAwbLock(on: Boolean) {
        if (on && camera?.supportsAwbLock == true) {
            wbMode = PhoneControls.WB_MODE_AUTO; wbKelvin = null; wbTint = null; wbGains = null; awbLock = true
        } else {
            awbLock = false
        }
    }

    override fun setFocusMode(mode: String) {
        afLock = false
        focusMode = mode
        focusPoint = null
        meterPoint = null
    }

    override fun setFocusDistance(diopters: Float) { focusDistance = diopters }

    override fun setAfLock(on: Boolean) {
        if (on && camera?.supportsAfLock == true) {
            if (focusMode == "point") {
                focusMode = "continuous"
                focusPoint = null
                meterPoint = null
            } else if (focusMode == "manual") {
                focusMode = "continuous"
            }
            afLock = true
        } else {
            afLock = false
        }
    }

    override fun setFocusPoint(x: Float, y: Float, size: Float): Boolean {
        val cam = camera ?: return false
        if (cam.activeArray == null || cam.maxAfRegions <= 0 || CaptureRequest.CONTROL_AF_MODE_AUTO !in cam.afModes) return false
        afLock = false
        focusPoint = floatArrayOf(x, y, size)
        meterPoint = if (cam.maxAeRegions > 0 && iso == null) floatArrayOf(x, y, size) else null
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
    override fun takesH265(on: Boolean) {}
    override fun setNrMode(mode: Int) {}
    override fun setEdgeMode(mode: Int) {}
    override fun setBlackLevelLock(on: Boolean) {}
    override fun setTorch(on: Boolean) { torch = on }
    override fun setCameraOn(on: Boolean) {}
    override fun requestKeyFrame() {}
}
