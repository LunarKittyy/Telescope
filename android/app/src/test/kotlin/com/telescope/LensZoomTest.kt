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
    fun `Auto uses the slider lens stops and crops between them without changing camera id`() {
        val family = LensZoom.family(phone, main)!!
        val target = FakeTarget(phone, main)
        val controls = PhoneCameraControls(PhoneControls(target), { phone })

        for ((dial, lens) in listOf(2f to 1f, 3f to 3f, 4.5f to 3f, 6f to 3f, 2.5f to 1f)) {
            controls.setZoom(dial)
            assertEquals(family.main.id, target.camera?.id)
            assertEquals(ZoomRequest(ratio = lens, preview = PreviewCrop(dial / lens)), target.zoom)
            assertEquals(dial, controls.zoom().ratio)
        }
    }

    @Test
    fun `a frame takes the latest dial position and ignores changes confined to Preview`() {
        val camera = main.copy(freeformCrop = true)
        val zoom = FrameZoom()
        for (dial in listOf(1.5f, 2f, 2.5f)) zoom.latest = LensZoom.request(camera, dial)
        assertEquals(true, zoom.pending())
        assertEquals(ZoomRequest(crop = 2.5f), zoom.forRequest())
        assertEquals(false, zoom.pending())
        zoom.latest = zoom.latest.copy(preview = PreviewCrop(2f, 0.6f, 0.4f))
        assertEquals(false, zoom.pending())
        zoom.latest = LensZoom.request(camera, 3f)
        assertEquals(true, zoom.pending())
        assertEquals(ZoomRequest(ratio = 3f), zoom.forRequest())
        zoom.latest = LensZoom.request(camera, 4.5f)
        assertEquals(false, zoom.pending())
        assertEquals(4.5f, zoom.latest.shown)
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
    fun `lenses with no zoom of their own crop past their reach and centre the pan`() {
        val separate = listOf(entry("0", 24, cropMax = 4f), entry("2", 13), entry("3", 72, cropMax = 4f))
        val family = LensZoom.family(separate, separate[0])!!

        val plan = LensZoom.plan(family, 5f, ZoomRequest(1f, 1f, 0.3f, 0.6f))
        assertEquals("3", plan.camera.id)
        assertEquals(1f, plan.zoom.ratio)
        assertEquals(5f / 3f, plan.zoom.crop, 1e-5f)
        assertEquals(0.5f, plan.zoom.x)
        assertEquals(0.5f, plan.zoom.y)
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

    @Test
    fun `a lens never asks for a crop on top of a zoom ratio and the dial ends where a request still applies`() {
        // Camera2 drops a crop that shrinks both sides once the ratio is above 1: past its ratio a lens crops at ratio 1 instead
        // (ratio max, crop max, where the dial ends, a request past the ratio, and what it asks for: ratio then crop)
        val cases = listOf(
            listOf(5f, 8f, 8f, 7f, 1f, 7f),   // the crop reaches further: it takes over past the ratio
            listOf(6f, 2f, 6f, 9f, 6f, 1f),   // the ratio reaches further: a short crop adds nothing
        )
        for ((n, c) in cases.withIndex()) {
            val cam = entry("0", 24, kind = LensLabel.AUTO, zoomMax = c[0], cropMax = c[1])
            val family = LensZoom.family(listOf(cam), cam)!!
            assertEquals(c[2], family.max, 1e-5f, "case $n")
            val past = LensZoom.plan(family, c[3], ZoomRequest(1f, 1f, 0.2f, 0.9f)).zoom
            assertEquals(c[4], past.ratio, 1e-5f, "case $n")
            assertEquals(c[5], past.crop, 1e-5f, "case $n")
            if (c[5] > 1f) assertEquals(0.5f, past.x, "phone zoom always centres the pan")
            for (z in listOf(1f, 2f, 4f, 5f, 5.5f, 8f, 10f)) {
                val plan = LensZoom.plan(family, z).zoom
                assertEquals(true, plan.ratio == 1f || plan.crop == 1f, "case $n: $z gave $plan")
            }
        }
        // Inside the ratio's reach it's the ratio that moves
        val ratioFirst = entry("0", 24, kind = LensLabel.AUTO, zoomMax = 5f, cropMax = 8f)
        assertEquals(ZoomRequest(4f, 1f, 0.5f, 0.5f), LensZoom.plan(LensZoom.family(listOf(ratioFirst), ratioFirst)!!, 4f).zoom)
    }

    @Test
    fun `a dial let go within a few ticks of a stop settles on it`() {
        val stops = listOf(0.5f, 1f, 3f)
        // 3 ticks is a quarter of a doubling: 1.18x either side of a stop
        assertEquals(1f, LensZoom.snapTarget(1.1f, stops, 3f))
        assertEquals(1f, LensZoom.snapTarget(0.9f, stops, 3f))
        assertEquals(3f, LensZoom.snapTarget(3.4f, stops, 3f))
        assertNull(LensZoom.snapTarget(1.3f, stops, 3f))
        assertNull(LensZoom.snapTarget(2f, stops, 3f))
        // Already on a stop: nothing to settle
        assertNull(LensZoom.snapTarget(3f, stops, 3f))
    }

    @Test
    fun `a camera with no known focal length still gets a stop to tap`() {
        val external = entry("9", 0, facing = LensLabel.EXTERNAL, zoomMax = 4f)
        val cameras = listOf(external)
        val target = FakeTarget(cameras, external)
        val controls = PhoneCameraControls(PhoneControls(target), { cameras })

        assertEquals(1, controls.zoom().stops.size)
        assertEquals(4f, controls.zoom().max)
        controls.setZoom(3f)
        assertEquals(ZoomRequest(3f, 1f, 0.5f, 0.5f), target.zoom)
    }

    @Test
    fun `flip switches between back and front and hides without a front camera`() {
        assertEquals(true, LensZoom.canFlip(phone))
        assertEquals(false, LensZoom.canFlip(listOf(main, ultra, tele)))
        assertEquals(false, LensZoom.canFlip(listOf(front)))
        assertEquals("1", LensZoom.flipTarget(phone, main)?.id)
        assertEquals("1", LensZoom.flipTarget(phone, ultra)?.id)
        assertEquals("0", LensZoom.flipTarget(phone, front)?.id)
    }
}
