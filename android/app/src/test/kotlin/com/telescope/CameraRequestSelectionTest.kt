package com.telescope

import android.hardware.camera2.CaptureRequest
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertNull
import org.junit.jupiter.api.Test

class CameraRequestSelectionTest {

    @Test
    fun `AF mode picks continuous video, picture, or auto, and manual mode never chooses continuous video`() {
        val all = setOf(
            CaptureRequest.CONTROL_AF_MODE_CONTINUOUS_VIDEO,
            CaptureRequest.CONTROL_AF_MODE_CONTINUOUS_PICTURE,
            CaptureRequest.CONTROL_AF_MODE_AUTO,
        )
        assertEquals(CaptureRequest.CONTROL_AF_MODE_CONTINUOUS_VIDEO, CameraRequestSelection.pickAfMode(all, wantContinuousVideo = true), "prefers continuous video")
        assertEquals(
            CaptureRequest.CONTROL_AF_MODE_CONTINUOUS_PICTURE,
            CameraRequestSelection.pickAfMode(setOf(CaptureRequest.CONTROL_AF_MODE_CONTINUOUS_PICTURE, CaptureRequest.CONTROL_AF_MODE_AUTO), wantContinuousVideo = true),
            "falls back to continuous picture",
        )
        assertEquals(
            CaptureRequest.CONTROL_AF_MODE_AUTO,
            CameraRequestSelection.pickAfMode(setOf(CaptureRequest.CONTROL_AF_MODE_AUTO), wantContinuousVideo = true),
            "falls back to auto",
        )
        assertEquals(
            CaptureRequest.CONTROL_AF_MODE_CONTINUOUS_PICTURE,
            CameraRequestSelection.pickAfMode(setOf(CaptureRequest.CONTROL_AF_MODE_CONTINUOUS_VIDEO, CaptureRequest.CONTROL_AF_MODE_CONTINUOUS_PICTURE), wantContinuousVideo = false),
            "manual avoids continuous video",
        )
        assertEquals(
            CaptureRequest.CONTROL_AF_MODE_OFF,
            CameraRequestSelection.pickAfMode(setOf(CaptureRequest.CONTROL_AF_MODE_CONTINUOUS_VIDEO), wantContinuousVideo = false),
            "manual falls back to OFF",
        )
    }

    @Test
    fun `noise reduction and edge modes keep supported requests and use safe fallbacks`() {
        val nrAll = setOf(CaptureRequest.NOISE_REDUCTION_MODE_OFF, CaptureRequest.NOISE_REDUCTION_MODE_FAST, CaptureRequest.NOISE_REDUCTION_MODE_HIGH_QUALITY)
        assertEquals(CaptureRequest.NOISE_REDUCTION_MODE_HIGH_QUALITY, CameraRequestSelection.pickNrMode(nrAll, CaptureRequest.NOISE_REDUCTION_MODE_HIGH_QUALITY), "NR supported")
        assertEquals(CaptureRequest.NOISE_REDUCTION_MODE_FAST, CameraRequestSelection.pickNrMode(nrAll, 999), "NR fallback fast")
        assertEquals(CaptureRequest.NOISE_REDUCTION_MODE_OFF, CameraRequestSelection.pickNrMode(setOf(CaptureRequest.NOISE_REDUCTION_MODE_OFF), 999), "NR fallback off")
        assertNull(CameraRequestSelection.pickNrMode(emptySet(), 999), "NR empty")
        assertNull(CameraRequestSelection.pickNrMode(setOf(777), 999), "NR unknown only")

        val edgeAll = setOf(CaptureRequest.EDGE_MODE_OFF, CaptureRequest.EDGE_MODE_FAST, CaptureRequest.EDGE_MODE_HIGH_QUALITY)
        assertEquals(CaptureRequest.EDGE_MODE_HIGH_QUALITY, CameraRequestSelection.pickEdgeMode(edgeAll, CaptureRequest.EDGE_MODE_HIGH_QUALITY), "Edge supported")
        assertEquals(CaptureRequest.EDGE_MODE_FAST, CameraRequestSelection.pickEdgeMode(edgeAll, 999), "Edge fallback fast")
        assertEquals(CaptureRequest.EDGE_MODE_OFF, CameraRequestSelection.pickEdgeMode(setOf(CaptureRequest.EDGE_MODE_OFF), 999), "Edge fallback off")
        assertNull(CameraRequestSelection.pickEdgeMode(emptySet(), 999), "Edge empty")
        assertNull(CameraRequestSelection.pickEdgeMode(setOf(777), 999), "Edge unknown only")
    }

    @Test
    fun `clamps handle int, long, and float bounds plus inverted ranges, and empty AE ranges omit key`() {
        assertNull(CameraRequestSelection.pickAeFpsRange(emptyList(), 30), "empty AE ranges")
        assertEquals(10, CameraRequestSelection.clamp(5, 10, 20), "int low")
        assertEquals(15, CameraRequestSelection.clamp(15, 10, 20), "int mid")
        assertEquals(20, CameraRequestSelection.clamp(25, 10, 20), "int high")
        assertEquals(25, CameraRequestSelection.clamp(25, 20, 10), "int inverted")

        assertEquals(10L, CameraRequestSelection.clamp(5L, 10L, 20L), "long low")
        assertEquals(15L, CameraRequestSelection.clamp(15L, 10L, 20L), "long mid")
        assertEquals(20L, CameraRequestSelection.clamp(25L, 10L, 20L), "long high")
        assertEquals(25L, CameraRequestSelection.clamp(25L, 20L, 10L), "long inverted")

        assertEquals(10f, CameraRequestSelection.clamp(5f, 10f, 20f), "float low")
        assertEquals(15f, CameraRequestSelection.clamp(15f, 10f, 20f), "float mid")
        assertEquals(20f, CameraRequestSelection.clamp(25f, 10f, 20f), "float high")
        assertEquals(25f, CameraRequestSelection.clamp(25f, 20f, 10f), "float inverted")
    }
}

class MeteringRectTest {
    private val array = SensorBox(0, 0, 4000, 3000)  // 4:3 sensor

    private fun rect(x: Float, y: Float, w: Int, h: Int, size: Float = 0.1f, a: SensorBox = array) =
        CameraRequestSelection.meteringRect(x, y, size, a, w, h).toList()

    @Test
    fun `metering rect maps same-aspect, wider, and narrower streams through the visible crop`() {
        assertEquals(listOf(1850, 1350, 300, 300), rect(0.5f, 0.5f, 1440, 1080), "4:3 centre")
        assertEquals(listOf(850, 600, 300, 300), rect(0.25f, 0.25f, 1440, 1080), "4:3 quarter")

        val top = rect(0.5f, 0f, 1920, 1080)
        assertEquals(375, top[1], "16:9 top clamped into visible band")
        val mid = rect(0.5f, 0.5f, 1920, 1080)
        org.junit.jupiter.api.Assertions.assertTrue(kotlin.math.abs(mid[1] + mid[3] / 2 - 1500) <= 1, "16:9 vertical centre")
        assertEquals(225, mid[2], "16:9 10% of 2250")

        val left = rect(0f, 0.5f, 1080, 1080)
        assertEquals(500, left[0], "1:1 left edge cropped")
    }

    @Test
    fun `metering rect clamps corners, keeps sensor offset, and maps through zoom crops`() {
        val offset = SensorBox(8, 8, 4000, 3000)
        val r = rect(1f, 1f, 1440, 1080, a = offset)
        assertEquals(8 + 4000 - 300, r[0], "right corner with offset")
        assertEquals(8 + 3000 - 300, r[1], "bottom corner with offset")
        assertEquals(8, rect(-1f, 2f, 1440, 1080, a = offset)[0], "out-of-bounds clamped to offset")

        val crop = CameraRequestSelection.cropRect(array, 2f, 0.5f, 0.5f, 1440, 1080)
        assertEquals(listOf(1925, 1425, 150, 150), rect(0.5f, 0.5f, 1440, 1080, a = crop), "inside 2x zoom crop")
    }
}

class CropRectTest {
    private val array = SensorBox(0, 0, 4000, 3000)  // 4:3 sensor

    private fun crop(zoom: Float, x: Float, y: Float, w: Int = 1920, h: Int = 1080) =
        CameraRequestSelection.cropRect(array, zoom, x, y, w, h)

    @Test
    fun `cropRect computes unzoomed, centred, and clamped off-centre sensor boxes`() {
        assertEquals(SensorBox(0, 375, 4000, 2250), crop(1f, 0.5f, 0.5f), "1x stream-shaped centre")
        assertEquals(SensorBox(1000, 937, 2000, 1125), crop(2f, 0.5f, 0.5f), "2x centred")
        assertEquals(SensorBox(2000, 375, 2000, 1125), crop(2f, 1f, 0f), "2x top-right clamped")
        assertEquals(SensorBox(0, 1500, 2000, 1125), crop(2f, -3f, 5f), "2x out-of-range clamped")
    }

    private fun share(rect: SensorBox?, ratio: Float = 1f) = CameraRequestSelection.shareOf(array, rect, ratio, 1920, 1080).toList()

    private fun near(want: List<Float>, got: List<Float>) =
        org.junit.jupiter.api.Assertions.assertTrue(want.zip(got).all { (a, b) -> kotlin.math.abs(a - b) < 1e-3f }, "$want vs $got")

    @Test
    fun `shareOf round-trips reported crops and maps whole-array or null crops to 1x`() {
        for ((zoom, x, y) in listOf(Triple(1f, 0.5f, 0.5f), Triple(2f, 0.5f, 0.5f), Triple(1.43f, 0.3f, 0.62f), Triple(3.7f, 0.9f, 0.1f))) {
            val rect = crop(zoom, x, y)
            val cx = (rect.left + rect.width / 2f) / 4000f
            val cy = (rect.top + rect.height / 2f - 375f) / 2250f
            near(listOf(1f, zoom, cx, cy), share(rect))
        }
        near(listOf(1f, 2f, 0.75f, 0.25f), share(crop(2f, 1f, 0f)))
        near(listOf(1f, 1f, 0.5f, 0.5f), share(array))
        near(listOf(2f, 1f, 0.5f, 0.5f), share(null, 2f))
        near(listOf(3.7f, 1f, 0.5f, 0.5f), share(array, 3.7f))
    }
}

class LensZoomsTest {
    @Test
    fun `lensZooms and equivalentFocal compute sorted focal ratios and handle unknown lengths`() {
        assertEquals(listOf(85f / 23f), CameraRequestSelection.lensZooms(23f, listOf(15f, 23f, 230f, 85f), 5f), "capped at 5x")
        assertEquals(listOf(85f / 23f, 10f), CameraRequestSelection.lensZooms(23f, listOf(230f, 15f, 85f, 23f), 10f), "sorted up to 10x")
        assertEquals(emptyList<Float>(), CameraRequestSelection.lensZooms(0f, listOf(85f), 10f), "unknown focal length")
        assertEquals(0f, CameraRequestSelection.equivalentFocal(0f, 6f, 4f), "unknown equivalent focal")
        assertEquals(50f, CameraRequestSelection.equivalentFocal(50f, 36f, 24f), 0.1f, "full-frame diagonal")
    }

    @Test
    fun `closestSize picks matching aspect and control fitters clamp or refuse invalid values`() {
        val sizes = listOf(4000 to 3000, 1920 to 1080, 1280 to 720, 640 to 480)
        assertEquals(1280 to 720, CameraRequestSelection.closestSize(1280, 720, sizes), "exact size")
        assertEquals(1920 to 1080, CameraRequestSelection.closestSize(2560, 1440, sizes), "16:9 shape preferred")
        assertEquals(640 to 480, CameraRequestSelection.closestSize(800, 600, sizes), "4:3 shape preferred")
        assertEquals(1234 to 567, CameraRequestSelection.closestSize(1234, 567, emptyList()), "empty list trusts input")

        val cam = CameraEntry("0", null, "Back", false, 50, 3200, 100_000L, 500_000_000L,
            minFocusDistance = 10f, aeCompMin = -12, aeCompMax = 12)
        assertEquals(800, CameraRequestSelection.fitIso(800, cam), "valid ISO")
        assertEquals(3200, CameraRequestSelection.fitIso(Int.MAX_VALUE, cam), "max ISO")
        assertEquals(50, CameraRequestSelection.fitIso(1, cam), "min ISO")
        assertEquals(null, CameraRequestSelection.fitIso(-1, cam), "negative ISO")
        assertEquals(null, CameraRequestSelection.fitIso(0, cam), "zero ISO")
        assertEquals(500_000_000L, CameraRequestSelection.fitShutter(Long.MAX_VALUE, cam), "max shutter")
        assertEquals(100_000L, CameraRequestSelection.fitShutter(1L, cam), "min shutter")
        assertEquals(null, CameraRequestSelection.fitShutter(Long.MIN_VALUE, cam), "negative shutter")
        assertEquals(12, CameraRequestSelection.fitAeComp(Int.MAX_VALUE, cam), "max AE comp")
        assertEquals(-12, CameraRequestSelection.fitAeComp(Int.MIN_VALUE, cam), "min AE comp")
        assertEquals(10f, CameraRequestSelection.fitFocusDistance(1e9f, cam), "max focus")
        assertEquals(0f, CameraRequestSelection.fitFocusDistance(-3f, cam), "min focus")
        assertEquals(true, CameraRequestSelection.validWbGain(2.5f), "valid WB gain")
        assertEquals(false, CameraRequestSelection.validWbGain(0f), "zero WB gain")
        assertEquals(false, CameraRequestSelection.validWbGain(2.1e9f), "huge WB gain")
    }
}

class LowLightFpsRangeTest {
    // A typical phone's list: fixed rates plus a couple that let auto exposure slow down
    private val ranges = listOf(15 to 15, 7 to 30, 15 to 30, 24 to 24, 30 to 30, 10 to 30, 60 to 60)
    private fun pick(target: Int, lowLight: Boolean, list: List<Pair<Int, Int>> = ranges) =
        CameraRequestSelection.pickAeFpsIndex(list, target, lowLight)?.let { list[it] }

    @Test
    fun `low-light FPS range stretches down safely without exceeding target or failing on fixed lists`() {
        assertEquals(30 to 30, pick(30, false), "30 fixed")
        assertEquals(60 to 60, pick(60, false), "60 fixed")
        assertEquals(15 to 15, pick(15, false), "15 fixed")
        assertEquals(10 to 30, pick(30, true), "low light prefers 10..30 over 7..30")

        val vivo = listOf(5 to 15, 15 to 15, 15 to 20, 20 to 20, 22 to 22, 24 to 24, 5 to 30, 30 to 30, 15 to 60, 60 to 60)
        assertEquals(5 to 30, pick(30, true, vivo), "low light uses under-10 when sole stretch")
        assertEquals(30 to 30, pick(30, false, vivo), "normal mode stays fixed on vivo")
        assertEquals(7 to 30, pick(30, true, listOf(30 to 30, 5 to 30, 7 to 30)), "closest under 10")

        assertEquals(15 to 30, pick(30, true, listOf(30 to 30, 15 to 60, 15 to 30)), "never exceeds target")
        assertEquals(15 to 15, pick(15, true), "15 never picks 10..30")
        assertEquals(30 to 30, pick(30, true, listOf(30 to 30, 15 to 60)), "ignores 15..60 for 30")
        assertEquals(60 to 60, pick(60, true), "60 with nothing to stretch")
        assertNull(pick(30, true, emptyList()), "empty list")
    }

    @Test
    fun `capped and nearest FPS range selection respects upper bounds and capsAt`() {
        assertEquals(15 to 24, pick(24, false, listOf(15 to 30, 24 to 30, 15 to 24, 30 to 30)), "prefers range stopping at 24")
        assertEquals(24 to 30, pick(24, false, listOf(15 to 30, 24 to 30, 30 to 30)), "fallback when none stops at 24")
        assertEquals(true, CameraRequestSelection.capsAt(ranges, 24), "capsAt 24")
        assertEquals(false, CameraRequestSelection.capsAt(ranges, 20), "capsAt 20")
        assertEquals(false, CameraRequestSelection.capsAt(emptyList(), 24), "capsAt empty")
        assertEquals(24 to 24, pick(25, false, listOf(15 to 15, 24 to 24, 30 to 30)), "nearest top when none contains rate")
    }

    @Test
    fun `physical lens settings target logical sub-lenses with crop zoom and supported keys`() {
        fun lens(logical: String?, cropMax: Float) =
            CameraEntry("3", logical, "Wide", false, 50, 3200, 100_000L, 1_000_000_000L, cropZoomMax = cropMax)
        assertEquals("3", CameraRequestSelection.physicalSettingsId(lens("0", 4f)), "logical sub-lens with crop")
        assertNull(CameraRequestSelection.physicalSettingsId(lens("0", 1f)), "no crop zoom")
        assertNull(CameraRequestSelection.physicalSettingsId(lens(null, 4f)), "standalone camera")

        val keys = setOf("iso", "exposure")
        assertEquals("3", CameraRequestSelection.physicalKeyTarget(lens("0", 4f), keys, "iso"), "supported key on sub-lens")
        assertNull(CameraRequestSelection.physicalKeyTarget(lens("0", 4f), keys, "focus"), "unsupported key")
        assertNull(CameraRequestSelection.physicalKeyTarget(lens("0", 1f), keys, "iso"), "no lens copy")
        assertNull(CameraRequestSelection.physicalKeyTarget(lens(null, 4f), keys, "iso"), "standalone camera key")
    }
}
