package com.telescope

import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertNull
import org.junit.jupiter.api.Test

class PreviewTransformTest {
    @Test
    fun `a panned desktop crop keeps the bars and guides and maps the focus square through magnify`() {
        val zoom = ZoomRequest(ratio = 3f, preview = PreviewCrop(2f, 0.625f, 0.375f))
        val aim = MagnifyAim(zoom = zoom, sensor = 90)
        val motion = PreviewMotion()
        val window = motion.step(0f, aim, PreviewLook(), false).window
        assertEquals(Magnify.Window(0.5f, 0.375f, 0.375f), window)
        val r = PreviewTransform.compute(1080f, 2400f, 1920f, 1080f, 90, 0, false).copy(window = window)
        val box = GuideGeometry.pictureBox(1080f, 2400f, r)
        assertEquals(240f, box.top, 0.001f)
        assertEquals(1920f, box.height, 0.001f)
        assertNull(PreviewTransform.toPicture(540f, 200f, 1080f, 2400f, r))
        val (u, v) = PreviewTransform.toPicture(810f, 720f, 1080f, 2400f, r)!!
        assertEquals(0.5f to 0.25f, PreviewTransform.toFrame(u, v, 90))
        val (px, py) = PreviewTransform.fromFrame(0.5f, 0.25f, 90)
        assertEquals(810f to 720f, PreviewTransform.toView(px, py, 1080f, 2400f, r))
        val held = motion.step(0f, aim.copy(on = true, x = px, y = py), PreviewLook(), false).window
        assertEquals(0.1f, held.scale, 1e-6f)
        val (x, y) = PreviewTransform.toView(px, py, 1080f, 2400f, r.copy(window = held))
        assertEquals(540f, x, 0.001f)
        assertEquals(1200f, y, 0.001f)
    }

    @Test
    fun `only the part missing from a camera frame needs sampling`() {
        val zoom = ZoomRequest(crop = 2f, x = 0.625f, y = 0.375f, preview = PreviewCrop(2f))
        val window = zoom.preview.upright(270)
        val applied = floatArrayOf(1f, 2f, 0.625f, 0.375f)
        val ignored = floatArrayOf(1f, 1f, 0.5f, 0.5f)
        assertEquals(window, PreviewTransform.sample(window, zoom, applied, 270))
        assertEquals(window, PreviewTransform.sample(window, zoom, null, 270))
        assertEquals(Magnify.Window(0.25f, 0.25f, 0.25f), PreviewTransform.sample(window, zoom, ignored, 270))
    }

    // What the preview did before the display's turn counted: the sensor's axes only
    private fun before(vw: Float, vh: Float, bw: Float, bh: Float, sensor: Int, cover: Boolean): Pair<Float, Float> {
        val swapped = sensor == 90 || sensor == 270
        val sx = if (swapped) vw / bh else vw / bw
        val sy = if (swapped) vh / bw else vh / bh
        val f = if (cover) maxOf(sx, sy) else minOf(sx, sy)
        return f / sx to f / sy
    }

    @Test
    fun `a portrait phone gets the same numbers as before`() {
        for (cover in listOf(true, false)) for (sensor in listOf(0, 90, 270)) {
            val r = PreviewTransform.compute(1080f, 1920f, 1920f, 1080f, sensor, 0, cover)
            val (x, y) = before(1080f, 1920f, 1920f, 1080f, sensor, cover)
            assertEquals(x, r.scaleX, 1e-6f)
            assertEquals(y, r.scaleY, 1e-6f)
            assertEquals(0f, r.rotateDegrees, 0f)
        }
    }

    @Test
    fun `a sideways display turns the picture back and fits it`() {
        // Upright the picture is 1080x1440, shown 1440x1080 in a 2400x1600 view: the height is the limit
        val r = PreviewTransform.compute(2400f, 1600f, 1440f, 1080f, 90, 90, false)
        assertEquals(-90f, r.rotateDegrees, 0f)
        assertEquals(1600f / 2400f, r.scaleX, 1e-5f)
        assertEquals(2133.3333f / 1600f, r.scaleY, 1e-5f)
        assertEquals(90f, PreviewTransform.compute(2400f, 1600f, 1440f, 1080f, 90, 270, false).rotateDegrees, 0f)
    }

    @Test
    fun `cover fills the view where fit leaves bars`() {
        val fit = PreviewTransform.compute(2400f, 1600f, 1440f, 1080f, 90, 90, false)
        val cover = PreviewTransform.compute(2400f, 1600f, 1440f, 1080f, 90, 90, true)
        assertEquals(true, cover.scaleX > fit.scaleX && cover.scaleY > fit.scaleY)
        assertEquals(2400f / 1440f * 1080f / 2400f, cover.scaleX, 1e-5f)
    }

    @Test
    fun `an upside-down display turns half way without changing the fit`() {
        val up = PreviewTransform.compute(1080f, 1920f, 1920f, 1080f, 90, 0, false)
        val down = PreviewTransform.compute(1080f, 1920f, 1920f, 1080f, 90, 180, false)
        assertEquals(180f, down.rotateDegrees, 0f)
        assertEquals(up.scaleX, down.scaleX, 0f)
        assertEquals(up.scaleY, down.scaleY, 0f)
    }

    @Test
    fun `a tap on the upright picture lands on the same spot of a sideways sensor's frame`() {
        // The frame's top left corner shows at the picture's top right on a sensor turned 90 clockwise
        assertEquals(0f to 0f, PreviewTransform.toFrame(1f, 0f, 90))
        assertEquals(1f to 1f, PreviewTransform.toFrame(0f, 1f, 90))
        // ... and at its bottom left on one turned 270
        assertEquals(0f to 0f, PreviewTransform.toFrame(0f, 1f, 270))
        assertEquals(1f to 1f, PreviewTransform.toFrame(1f, 0f, 270))
        assertEquals(0.25f to 0.75f, PreviewTransform.toFrame(0.25f, 0.75f, 0))
        assertEquals(0.75f to 0.25f, PreviewTransform.toFrame(0.25f, 0.75f, 180))
        // The picture's right edge is the frame's top edge on a sensor turned 90
        assertEquals(0.5f to 0f, PreviewTransform.toFrame(1f, 0.5f, 90))
        // fromFrame undoes toFrame at every sensor turn.
        for (sensor in listOf(0, 90, 180, 270)) {
            val (fx, fy) = PreviewTransform.toFrame(0.2f, 0.7f, sensor)
            val (u, v) = PreviewTransform.fromFrame(fx, fy, sensor)
            assertEquals(0.2f, u, 1e-5f)
            assertEquals(0.7f, v, 1e-5f)
        }
    }
}
