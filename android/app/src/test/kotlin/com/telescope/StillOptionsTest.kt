package com.telescope

import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertFalse
import org.junit.jupiter.api.Assertions.assertNull
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test

class StillOptionsTest {
    // An emulator's camera: JPEG and nothing else
    private val plain = StillCaps(jpeg = 1920 to 1080)

    // A flagship's main camera
    private val full = StillCaps(
        jpeg = 4080 to 3072, heic = 4080 to 3072, ultraHdr = 4080 to 3072, raw = 4080 to 3072,
        maxResJpeg = 8160 to 6144, maxResRaw = 8160 to 6144, extensions = listOf("night", "hdr", "bokeh"),
        extensionSizes = mapOf("night" to (3840 to 2160), "hdr" to (4080 to 3072), "bokeh" to (4080 to 3072)),
        manualSensor = true, manualFocus = true, exposureMinNs = 10_000L, exposureMaxNs = 30_000_000_000L,
        isoMin = 50, isoMax = 6400, minFocusDistance = 10f, nrHq = true, edgeHq = true, hotPixelHq = true,
        distortion = true,
    )
    private val base = StillExposure(10_000_000L, 200)

    private fun ok(params: Map<String, String>, caps: StillCaps = full, exposure: StillExposure? = base): StillRequest {
        val parsed = StillOptions.parse(params, caps, exposure)
        assertTrue(parsed is StillOptions.Parsed.Ok, "refused: $parsed")
        return (parsed as StillOptions.Parsed.Ok).request
    }

    private fun refused(params: Map<String, String>, caps: StillCaps = full, exposure: StillExposure? = base): String {
        val parsed = StillOptions.parse(params, caps, exposure)
        assertTrue(parsed is StillOptions.Parsed.Refused, "taken: $parsed")
        return (parsed as StillOptions.Parsed.Refused).code
    }

    @Test
    fun `plain JPEG defaults, quality clamping, and RAW file counts work as expected`() {
        val req = ok(mapOf("format" to "jpeg", "quality" to "90"), plain, null)
        assertEquals("jpeg", req.format, "format")
        assertFalse(req.raw, "not raw")
        assertEquals(90, req.quality, "explicit quality")
        assertEquals(1, req.shots.size, "single shot")
        assertFalse(req.ownSession, "shared session")
        assertEquals(StillShot(), req.shots.single(), "default shot")
        assertEquals(100, ok(mapOf("format" to "jpeg", "quality" to "500"), plain).quality, "clamped quality")
        assertEquals(95, ok(mapOf("format" to "jpeg"), plain).quality, "default quality")

        val rawOnly = ok(mapOf("raw" to "1"))
        assertNull(rawOnly.format, "raw-only format null")
        assertEquals(1, rawOnly.filesPerShot, "raw-only 1 file")
        assertEquals(2, ok(mapOf("format" to "jpeg", "raw" to "1")).filesPerShot, "jpeg+raw 2 files")
    }

    @Test
    fun `desktop transforms request whole processed photos and preserve lens ratio without digital crop`() {
        assertFalse(ok(mapOf("format" to "jpeg")).wholePhoto, "default wholePhoto false")
        assertTrue(ok(mapOf("format" to "jpeg", "desktop_transforms" to "true")).wholePhoto, "true")
        assertTrue(ok(mapOf("format" to "jpeg", "desktop_transforms" to "1")).wholePhoto, "1")
        assertFalse(ok(mapOf("format" to "jpeg", "desktop_transforms" to "false")).wholePhoto, "false")
        assertTrue(ok(mapOf("format" to "jpeg", "raw" to "1", "desktop_transforms" to "true")).wholePhoto, "jpeg+raw")
        assertFalse(ok(mapOf("raw" to "1", "desktop_transforms" to "true")).wholePhoto, "raw-only")

        val preview = ZoomRequest(ratio = 3.7f, crop = 2f, x = 0.8f, y = 0.2f)
        val jpeg = ok(mapOf("format" to "jpeg", "desktop_transforms" to "true"))
        assertEquals(ZoomRequest(ratio = 3.7f), preview.forStill(jpeg.wholePhoto), "whole jpeg strips crop")
        val raw = ok(mapOf("raw" to "1", "desktop_transforms" to "true"))
        assertEquals(preview, preview.forStill(raw.wholePhoto), "raw keeps preview")
        assertEquals(preview, preview.forStill(ok(mapOf("format" to "jpeg")).wholePhoto), "legacy keeps preview")
    }

    @Test
    fun `unsupported formats, max_res, and maker extensions are validated against lens capabilities`() {
        val refusals = listOf(
            Triple("heic on plain", "unsupported", refused(mapOf("format" to "heic"), plain)),
            Triple("ultrahdr on plain", "unsupported", refused(mapOf("format" to "ultrahdr"), plain)),
            Triple("raw on plain", "unsupported", refused(mapOf("format" to "jpeg", "raw" to "1"), plain)),
            Triple("max_res on plain", "unsupported", refused(mapOf("format" to "jpeg", "max_res" to "1"), plain)),
            Triple("extension on plain", "unsupported", refused(mapOf("format" to "jpeg", "extension" to "night"), plain)),
            Triple("unknown format png", "bad_option", refused(mapOf("format" to "png"), full)),
            Triple("empty options", "bad_option", refused(emptyMap(), full)),
            Triple("heic max_res", "unsupported", refused(mapOf("format" to "heic", "max_res" to "1"))),
            Triple("raw max_res unavailable", "unsupported", refused(mapOf("raw" to "1", "max_res" to "1"), full.copy(maxResRaw = null))),
            Triple("unknown extension auto", "unsupported", refused(mapOf("format" to "jpeg", "extension" to "auto"))),
            Triple("extension with raw", "unsupported", refused(mapOf("format" to "jpeg", "raw" to "1", "extension" to "hdr"))),
            Triple("extension with bracket", "unsupported", refused(mapOf("format" to "jpeg", "extension" to "hdr", "bracket_ev" to "-1,1"))),
            Triple("extension with manual exposure", "unsupported", refused(mapOf("format" to "jpeg", "extension" to "hdr", "exposure_ns" to "1000000"))),
        )
        for ((label, expected, actual) in refusals) assertEquals(expected, actual, label)

        assertTrue(ok(mapOf("format" to "jpeg", "raw" to "1", "max_res" to "1")).maxRes, "full res jpeg+raw")
        val ext = ok(mapOf("format" to "jpeg", "extension" to "night", "count" to "2"))
        assertEquals("night", ext.extension, "extension name")
        assertTrue(ext.ownSession, "extension needs own session")
        assertEquals(2, ext.shots.size, "extension burst count")
    }

    @Test
    fun `manual exposure clamps to sensor range, keeps stream ISO, and requires sensor support and reading`() {
        val shot = ok(mapOf("format" to "jpeg", "exposure_ns" to "60000000000")).shots.single()
        assertEquals(30_000_000_000L, shot.exposureNs, "clamped exposure")
        assertEquals(200, shot.iso, "inherited stream ISO")
        assertEquals(800, ok(mapOf("format" to "jpeg", "exposure_ns" to "1000000000", "iso" to "800")).shots.single().iso, "explicit ISO")
        assertEquals(1_000L, ok(mapOf("format" to "jpeg", "exposure_ns" to "1000000000")).exposureMs, "exposureMs")

        assertEquals("unsupported", refused(mapOf("format" to "jpeg", "exposure_ns" to "1000"), full.copy(manualSensor = false)), "manual exposure unsupported")
        assertEquals("unsupported", refused(mapOf("format" to "jpeg", "bracket_ev" to "-1,1"), full.copy(manualSensor = false)), "bracket unsupported")
        assertEquals("not_ready", refused(mapOf("format" to "jpeg", "bracket_ev" to "-1,1"), full, null), "bracket without light reading")
    }

    @Test
    fun `exposure bracketing steps exposure then ISO and validates EV and shot count bounds`() {
        val shots = ok(mapOf("format" to "jpeg", "bracket_ev" to "-2, 0, 2")).shots
        assertEquals(listOf(2_500_000L, 10_000_000L, 40_000_000L), shots.map { it.exposureNs }, "bracket exposure times")
        assertEquals(listOf(200, 200, 200), shots.map { it.iso }, "bracket constant ISO")

        val caps = full.copy(exposureMaxNs = 20_000_000L, exposureMinNs = 5_000_000L)
        val (longTime, highIso) = StillOptions.bracketed(10_000_000L, 200, 2.0, caps)
        assertEquals(20_000_000L, longTime, "capped max time")
        assertEquals(400, highIso, "overflow to higher ISO")
        val (shortTime, lowIso) = StillOptions.bracketed(10_000_000L, 200, -2.0, caps)
        assertEquals(5_000_000L, shortTime, "capped min time")
        assertEquals(100, lowIso, "underflow to lower ISO")
        assertEquals(50, StillOptions.bracketed(10_000_000L, 100, -4.0, caps).second, "ISO floor")

        assertEquals("bad_option", refused(mapOf("format" to "jpeg", "bracket_ev" to "-13,0")), "outside 12 EV")
        assertEquals("bad_option", refused(mapOf("format" to "jpeg", "bracket_ev" to "a,b")), "non-numeric EV")
        assertEquals("bad_option", refused(mapOf("format" to "jpeg", "bracket_ev" to (1..16).joinToString(","))), "past 15 pictures")
        assertEquals(15, ok(mapOf("format" to "jpeg", "bracket_ev" to (-7..7).joinToString(","))).shots.size, "15 pictures allowed")
        assertEquals(2, ok(mapOf("format" to "jpeg", "bracket_ev" to "-12,12")).shots.size, "+/-12 EV allowed")
    }

    @Test
    fun `focus distance and focus bracketing clamp to lens range and validate step limits`() {
        assertEquals(listOf(0f), ok(mapOf("format" to "jpeg", "focus_diopters" to "0")).shots.map { it.focus }, "infinity focus")
        assertEquals(listOf(10f), ok(mapOf("format" to "jpeg", "focus_diopters" to "40")).shots.map { it.focus }, "clamped focus")
        val long = ok(mapOf("format" to "jpeg", "focus_diopters" to "2.5", "exposure_ns" to "10000000000", "iso" to "800")).shots.single()
        assertEquals(StillShot(10_000_000_000L, 800, 2.5f), long, "focus with manual exposure")
        assertEquals("unsupported", refused(mapOf("format" to "jpeg", "focus_diopters" to "1"), full.copy(manualFocus = false)), "focus unsupported")
        assertEquals("bad_option", refused(mapOf("format" to "jpeg", "focus_diopters" to "-1")), "negative diopters")
        assertEquals("bad_option", refused(mapOf("format" to "jpeg", "focus_diopters" to "1", "focus_steps" to "3")), "diopters + focus_steps")
        assertEquals("unsupported", refused(mapOf("format" to "jpeg", "focus_diopters" to "1", "extension" to "night")), "diopters + extension")
        assertTrue(full.capability().focusDistance, "flagship supports focusDistance")
        assertFalse(plain.capability().focusDistance, "plain lacks focusDistance")

        val shots = ok(mapOf("format" to "jpeg", "focus_steps" to "5", "focus_from" to "8", "focus_to" to "0")).shots
        assertEquals(listOf(8f, 6f, 4f, 2f, 0f), shots.map { it.focus }, "focus sweep")
        assertEquals(listOf(10f, 0f), ok(mapOf("format" to "jpeg", "focus_steps" to "2")).shots.map { it.focus }, "default sweep")
        assertEquals(10f, ok(mapOf("format" to "jpeg", "focus_steps" to "2", "focus_from" to "99")).shots.first().focus, "clamped focus_from")
        assertEquals(100, ok(mapOf("format" to "jpeg", "focus_steps" to "100")).shots.size, "max 100 steps")
        assertEquals("bad_option", refused(mapOf("format" to "jpeg", "focus_steps" to "101")), "past 100 steps")
        assertEquals("unsupported", refused(mapOf("format" to "jpeg", "focus_steps" to "3"), full.copy(manualFocus = false)), "focus steps unsupported")
        assertEquals("bad_option", refused(mapOf("format" to "jpeg", "focus_steps" to "1")), "fewer than 2 focus steps")
    }

    @Test
    fun `bursts repeat every bracket, and the whole lot is capped`() {
        val shots = ok(mapOf("format" to "jpeg", "count" to "3", "bracket_ev" to "-1,1")).shots
        assertEquals(6, shots.size)
        assertEquals(30, ok(mapOf("format" to "jpeg", "count" to "30"), plain).shots.size)
        assertEquals("bad_option", refused(mapOf("format" to "jpeg", "count" to "61"), plain))
        assertEquals("bad_option", refused(mapOf("format" to "jpeg", "count" to "21", "bracket_ev" to "-1,0,1")))
        assertEquals("bad_option", refused(mapOf("format" to "jpeg", "count" to "0"), plain))
    }

    @Test
    fun `timer, rotation, quality switches, and HQ retry backstop behave as specified`() {
        val req = ok(mapOf("format" to "jpeg", "timer_s" to "99", "rotation" to "90", "nr_hq" to "1", "edge_hq" to "1",
            "hot_pixel_hq" to "1", "distortion" to "0"))
        assertEquals(30_000L, req.timerMs, "clamped timer")
        assertEquals(90, req.rotation, "valid rotation")
        assertTrue(req.nrHq && req.edgeHq && req.hotPixelHq, "HQ switches")
        assertEquals(false, req.distortion, "distortion off")
        assertEquals(0, ok(mapOf("format" to "jpeg", "rotation" to "45")).rotation, "non-quadrant rotation defaults to 0")
        val plainReq = ok(mapOf("format" to "jpeg", "nr_hq" to "1"), plain)
        assertFalse(plainReq.nrHq, "plain ignores nr_hq")
        assertNull(plainReq.distortion, "plain distortion null")
        assertEquals("unsupported", refused(mapOf("format" to "jpeg", "distortion" to "1"), plain), "distortion refused on plain")

        val best = ok(mapOf("format" to "heic", "nr_hq" to "1", "edge_hq" to "1", "hot_pixel_hq" to "1"))
        assertTrue(best.hq, "best has hq")
        val without = best.withoutHq()
        assertFalse(without.hq, "withoutHq clears hq")
        assertEquals(best.format, without.format, "withoutHq keeps format")
        assertEquals(best.shots, without.shots, "withoutHq keeps shots")
        assertEquals(2 * StillTiming.limitMs(best) + StillTiming.BACKSTOP_MS, StillTiming.backstopMs(best), "hq backstop doubles limit")
        assertEquals(StillTiming.limitMs(without) + StillTiming.BACKSTOP_MS, StillTiming.backstopMs(without), "plain backstop")
        assertFalse(ok(mapOf("format" to "jpeg", "nr_hq" to "1"), plain, null).hq, "plain never sets hq")
    }

    @Test
    fun `the capability says only what the lens has`() {
        val emulator = plain.capability()
        assertEquals(listOf("jpeg"), emulator.formats)
        assertEquals(0, emulator.maxResWidth)
        assertEquals(0L, emulator.exposureMaxNs)
        assertFalse(emulator.bracketing || emulator.focusBracketing || emulator.maxResRaw)
        assertTrue(emulator.extensions.isEmpty())

        val flagship = full.capability()
        assertEquals(listOf("jpeg", "heic", "ultrahdr", "raw"), flagship.formats)
        assertEquals(8160, flagship.maxResWidth)
        assertTrue(flagship.maxResRaw)
        assertEquals(30_000_000_000L, flagship.exposureMaxNs)
        assertTrue(flagship.bracketing && flagship.focusBracketing && flagship.distortionCorrection)
        assertEquals(StillOptions.MAX_SHOTS, flagship.burstMax)
        // the limits a newer phone says it has, and the fastest shutter of a lens with manual exposure
        assertEquals(15, flagship.bracketMax)
        assertEquals(100, flagship.focusStepsMax)
        assertEquals(full.exposureMinNs, flagship.exposureMinNs)
        // Night takes its photos smaller than the lens's own JPEG
        assertEquals(StillSize(3840, 2160), flagship.extensionSizes["night"])
        assertEquals(4080, flagship.width)
        assertTrue(emulator.extensionSizes.isEmpty())
    }

    @Test
    fun `pausesVideo covers long exposures, brackets, extensions, and short manual bursts`() {
        assertFalse(ok(mapOf("format" to "jpeg")).pausesVideo, "plain jpeg")
        assertTrue(ok(mapOf("format" to "jpeg", "bracket_ev" to "-2,0,2")).pausesVideo, "bracket")
        assertTrue(ok(mapOf("format" to "jpeg", "exposure_ns" to "4000000000")).pausesVideo, "long single exposure")
        assertTrue(ok(mapOf("format" to "jpeg", "exposure_ns" to "100000000", "count" to "6")).pausesVideo, "summed burst")
        assertTrue(ok(mapOf("format" to "jpeg", "extension" to "night")).pausesVideo, "extension")
        val shortManualBurst = ok(mapOf("format" to "jpeg", "exposure_ns" to "10000000", "count" to "3"))
        assertTrue(shortManualBurst.exposureMs < StillOptions.PAUSE_MS, "short manual burst under PAUSE_MS")
        assertTrue(shortManualBurst.pausesVideo, "short manual burst still reports preview hold")
    }

    @Test
    fun `crop and metering boxes move onto the full resolution array`() {
        val array = SensorBox(0, 0, 4080, 3072)
        val full = SensorBox(0, 0, 8160, 6144)
        assertEquals(SensorBox(2040, 1536, 4080, 3072), StillOptions.scaleBox(SensorBox(1020, 768, 2040, 1536), array, full))
        assertEquals(full, StillOptions.scaleBox(array, array, full))
        // Arrays that don't start at 0
        assertEquals(SensorBox(16, 8, 200, 100), StillOptions.scaleBox(SensorBox(8, 4, 100, 50), SensorBox(0, 0, 100, 50), SensorBox(0, 0, 200, 100)))
    }

    @Test
    fun `still timing limits, stall thresholds, and inherited video shutter behave consistently`() {
        val plainShot = ok(mapOf("format" to "heic", "nr_hq" to "1", "edge_hq" to "1", "hot_pixel_hq" to "1"))
        assertEquals(StillTiming.SETUP_MS + StillTiming.SHOT_MS, StillTiming.limitMs(plainShot), "plain limit")
        assertTrue(StillTiming.limitMs(plainShot) <= 20_000L, "plain limit <= 20s")
        val long = ok(mapOf("format" to "jpeg", "exposure_ns" to "8000000000"))
        assertEquals(StillTiming.SETUP_MS + 8_000L + StillTiming.SHOT_MS, StillTiming.limitMs(long), "long exposure limit")
        val burst = ok(mapOf("format" to "jpeg", "count" to "10"))
        assertEquals(StillTiming.SETUP_MS + 10 * StillTiming.SHOT_MS, StillTiming.limitMs(burst), "burst limit")

        val heic = ok(mapOf("format" to "heic"))
        assertFalse(StillTiming.stalled(1_000L + StillTiming.STALL_MS, 1_000L, heic), "plain not stalled at boundary")
        assertTrue(StillTiming.stalled(1_001L + StillTiming.STALL_MS, 1_000L, heic), "plain stalled past boundary")
        val longBracket = ok(mapOf("format" to "jpeg", "bracket_ev" to "-1,0,1", "exposure_ns" to "4000000000"))
        assertEquals(8_000L, longBracket.longestExposureMs, "+1 EV of 4s")
        assertFalse(StillTiming.stalled(StillTiming.STALL_MS + 8_000L, 0L, longBracket), "long bracket boundary")
        assertTrue(StillTiming.stalled(StillTiming.STALL_MS + 8_001L, 0L, longBracket), "long bracket past boundary")

        val params = mapOf("format" to "jpeg", "count" to "2")
        val inherited = (StillOptions.parse(params, full, base, videoShutterNs = 10_000_000_000L) as StillOptions.Parsed.Ok).request
        assertEquals(10_000L, inherited.longestExposureMs, "inherited video shutter")
        assertFalse(StillTiming.stalled(StillTiming.STALL_MS + 10_000L, 0L, inherited), "inherited stall threshold")
        assertEquals(StillTiming.SETUP_MS + 20_000L + 2 * StillTiming.SHOT_MS, StillTiming.limitMs(inherited), "inherited limit")
        assertFalse(inherited.pausesVideo, "video shutter does not pause video")
        val own = (StillOptions.parse(params + ("exposure_ns" to "1000000000"), full, base, 10_000_000_000L) as StillOptions.Parsed.Ok).request
        assertEquals(1_000L, own.longestExposureMs, "own exposure wins over video shutter")
    }
}
