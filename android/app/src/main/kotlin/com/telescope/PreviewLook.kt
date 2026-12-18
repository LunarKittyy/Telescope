package com.telescope

import java.nio.ByteBuffer
import kotlin.math.abs

// What Preview's GL pass paints over the picture and how it moves: the desktop Cinema tools' peaking and zebras (same colours and
// levels, rust/crates/effects/src/cinema_tools.rs), and magnify. All pure, so the numbers are tested without a GPU.

enum class PeakingColour(val r: Int, val g: Int, val b: Int) {
    RED(255, 40, 40), GREEN(60, 255, 60), BLUE(40, 120, 255), WHITE(255, 255, 255)
}

data class PreviewLook(
    val peaking: Boolean = false,
    val peakingColour: PeakingColour = PeakingColour.RED,
    val peakingLevel: Int = 5,   // 1..10, how soft an edge may be and still be outlined
    val zebras: Boolean = false,
    val zebraLevel: Int = 95,    // 70..100 %, how bright something has to be to get stripes
) {
    // 0..255 on the mean of both Sobel gradients: peaking_threshold(level) / 2 on the desktop
    val edgeFrom: Int get() = (200 - peakingLevel.coerceIn(1, 10) * 15) / 2

    // 0..255 luma: zebra_from(level) on the desktop, rounded half to even like it
    val zebraFrom: Int get() = Math.rint(zebraLevel.coerceIn(70, 100) / 100.0 * 255.0).toInt().coerceIn(0, 255)
}

// Whether the GPU left video range (16..235) unstretched, from pixels of raw Y (red) and shown luma (green); null if too grey to tell
internal fun needsRangeExpansion(samples: ByteBuffer): Boolean? {
    var asIs = 0f
    var stretched = 0f
    var telling = 0
    for (i in samples.position() until samples.limit() step 4) {
        val y = samples.get(i).toInt() and 255
        val shown = samples.get(i + 1).toInt() and 255
        if (y < 8 || y > 240) return false  // outside video range: the stream is full range after all
        if (abs(y - 116) < 32) continue  // both readings come out about the same here
        asIs += abs(shown - y)
        stretched += abs(shown - ((y - 16) * 255f / 219f).coerceIn(0f, 255f))
        telling++
    }
    return if (telling == 0) null else asIs < stretched
}

object Magnify {
    const val ZOOM = 5f

    /** The part of the picture on show: [scale] of it across and down, from [left] and [top], all shares with the origin top left. */
    data class Window(val scale: Float = 1f, val left: Float = 0f, val top: Float = 0f) {
        // Keep magnify inside the desktop crop, even when the last focus point is outside it.
        fun magnified(zoom: Float, x: Float, y: Float): Window {
            if (zoom <= 1f) return this
            val inner = Magnify.window(zoom, (x - left) / scale, (y - top) / scale)
            return Window(scale * inner.scale, left + inner.left * scale, top + inner.top * scale)
        }
    }

    // Centred on the point and held inside the picture, so the zoom out is just the window growing back (no point to jump from)
    fun window(zoom: Float, centreX: Float, centreY: Float): Window {
        val s = 1f / zoom.coerceAtLeast(1f)
        return Window(s, (centreX - s / 2f).coerceIn(0f, 1f - s), (centreY - s / 2f).coerceIn(0f, 1f - s))
    }

    /** Where a spot of the picture box (shares, origin top left) lands in the picture while [window] shows, for taps on a magnified view. */
    fun toPicture(window: Window, x: Float, y: Float): Pair<Float, Float> =
        (window.left + x * window.scale) to (window.top + y * window.scale)
}

/** Whether magnify is on and the picture point it centres on, shares of the upright picture with the origin top left. */
data class MagnifyAim(
    val on: Boolean = false, val x: Float = 0.5f, val y: Float = 0.5f,
    val zoom: ZoomRequest = ZoomRequest(), val sensor: Int = 0,
) {
    val crop = zoom.preview.upright(sensor)

    fun sample(window: Magnify.Window, timestampNs: Long): Magnify.Window =
        PreviewTransform.sample(window, zoom, CropLog.shared.forPreview(timestampNs / 1000), sensor)
}

// The pass's moving parts: magnify's zoom, and the fades of peaking and zebras. Springs keep their speed when turned back, so
// nothing snaps or flashes (the no-flashing rule). Only the pass's GL thread touches it.
class PreviewMotion {
    class Frame(val window: Magnify.Window, val edgeMix: Float, val zebraMix: Float)

    private val zoom = Spring.settling(MAGNIFY_MS)  // 0 plain picture, 1 magnified
    private val centreX = Spring.settling(CENTRE_MS, 0.5f)
    private val centreY = Spring.settling(CENTRE_MS, 0.5f)
    private val edge = Spring.settling(FADE_MS)
    private val stripes = Spring.settling(FADE_MS)
    private val all = listOf(zoom, centreX, centreY, edge, stripes)

    val moving: Boolean get() = !all.all { it.atRest }

    fun step(seconds: Float, aim: MagnifyAim, look: PreviewLook, animate: Boolean): Frame {
        zoom.target = if (aim.on) 1f else 0f
        if (aim.on) {
            // Nearly plain, the window is the whole picture whatever the centre, so it can move without being seen
            if (zoom.value < 0.02f) { centreX.snap(aim.x); centreY.snap(aim.y) }
            centreX.target = aim.x
            centreY.target = aim.y
        }
        edge.target = if (look.peaking) 1f else 0f
        stripes.target = if (look.zebras) 1f else 0f
        if (animate) all.forEach { it.step(seconds) } else all.forEach { it.snap(it.target) }
        // Steady in the eye: each frame zooms by the same factor, not the same amount
        val z = Math.pow(Magnify.ZOOM.toDouble(), zoom.value.coerceIn(0f, 1f).toDouble()).toFloat()
        return Frame(aim.crop.magnified(z, centreX.value, centreY.value), edge.value.coerceIn(0f, 1f), stripes.value.coerceIn(0f, 1f))
    }

    private companion object {
        const val MAGNIFY_MS = 220
        const val CENTRE_MS = 150
        const val FADE_MS = 150
    }
}
