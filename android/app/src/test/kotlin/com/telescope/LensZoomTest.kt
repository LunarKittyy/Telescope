package com.telescope

import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertNotNull
import org.junit.jupiter.api.Assertions.assertNull
import org.junit.jupiter.api.Test

class LensZoomTest {
    private fun entry(id: String, focal: Int, logical: String? = null, kind: String = "", facing: String = LensLabel.BACK,
        zoomMax: Float = 1f, cropMax: Float = 1f, lensZooms: List<Float> = emptyList()) = CameraEntry(
        id = id, logicalId = logical, label = id, hasOis = false, isoMin = 50, isoMax = 3200, shutterMinNs = 100_000L, shutterMaxNs = 1_000_000_000L,
        zoomRatioMax = zoomMax, cropZoomMax = cropMax, lensZooms = lensZooms, facing = facing, focalMm = focal, lensKind = kind,
    )

    // One logical camera that zooms through a telephoto itself, with an ultra-wide it can't reach on its own
    private val main = entry("0", 24, kind = LensLabel.AUTO, zoomMax = 10f, cropMax = 4f, lensZooms = listOf(3f))
    private val ultra = entry("2", 13, logical = "0", kind = LensLabel.PHYSICAL, cropMax = 4f)
    private val tele = entry("3", 72, logical = "0", kind = LensLabel.PHYSICAL, cropMax = 4f)
    private val front = entry("1", 24, facing = LensLabel.FRONT)
    private val phone = listOf(main, front, ultra, tele)

    @Test
    fun `stops are relative to the main lens`() {
        val family = LensZoom.family(phone, main)!!

        assertEquals(listOf(1f, 3f), family.stops.map { it.zoom }.filter { it >= 1f })
        assertEquals(listOf(13, 24, 72), family.stops.map { it.mm })
        assertEquals(13f / 24f, family.min, 1e-6f)
        assertEquals(24, family.mainMm)
        assertEquals(LensZoom.MAX_RATIO, family.max)
    }

    @Test
    fun `a ratio the logical camera covers stays on it`() {
        val family = LensZoom.family(phone, main)!!

        val plan = LensZoom.plan(family, 2f)
        assertEquals("0", plan.camera.id)
        assertEquals(ZoomRequest(2f, 1f, 0.5f, 0.5f), plan.zoom)
        assertEquals("0", LensZoom.plan(family, 3f).camera.id)
        assertEquals(3f, LensZoom.plan(family, 3f).zoom.ratio)
    }

    @Test
    fun `a ratio wider than the main lens picks the ultra-wide`() {
        val family = LensZoom.family(phone, main)!!

        val plan = LensZoom.plan(family, 0.55f)
        assertEquals("2", plan.camera.id)
        assertEquals(1f, plan.zoom.ratio)
        assertEquals(1.0f, plan.zoom.crop, 0.02f)
        assertEquals("2", LensZoom.plan(family, 0.1f).camera.id)
        assertEquals(1f, LensZoom.plan(family, 0.1f).zoom.ratio)
    }

    @Test
    fun `lenses with no zoom of their own crop past their reach and keep the crop's place`() {
        val separate = listOf(entry("0", 24, cropMax = 4f), entry("2", 13), entry("3", 72, cropMax = 4f))
        val family = LensZoom.family(separate, separate[0])!!

        val plan = LensZoom.plan(family, 5f, ZoomRequest(1f, 1f, 0.3f, 0.6f))
        assertEquals("3", plan.camera.id)
        assertEquals(1f, plan.zoom.ratio)
        assertEquals(5f / 3f, plan.zoom.crop, 1e-5f)
        assertEquals(0.3f, plan.zoom.x)
        assertEquals(0.6f, plan.zoom.y)
        // Back inside the lens's own picture the crop goes
        assertEquals(0.5f, LensZoom.plan(family, 3f, ZoomRequest(1f, 1f, 0.3f, 0.6f)).zoom.x)
    }

    @Test
    fun `the pill reads what the lens and its zoom add up to`() {
        val family = LensZoom.family(phone, main)!!

        assertEquals(13f / 24f, LensZoom.reading(family, ultra, ZoomRequest()).ratio, 1e-6f)
        assertEquals(2.5f, LensZoom.reading(family, main, ZoomRequest(2f, 1.25f, 0.5f, 0.5f)).ratio, 1e-6f)
        // A lens the family leaves out (the folded-in telephoto) is still placed by its focal length
        assertEquals(3f, LensZoom.reading(family, tele, ZoomRequest()).ratio, 1e-6f)
    }

    @Test
    fun `the front camera and a camera with no known focal length are their own family or none`() {
        assertEquals(listOf(1f), LensZoom.family(phone, front)!!.stops.map { it.zoom })
        assertNull(LensZoom.family(listOf(entry("9", 0, facing = LensLabel.EXTERNAL)), entry("9", 0, facing = LensLabel.EXTERNAL)))
        assertNotNull(LensZoom.family(phone, ultra))
    }
}
