package com.telescope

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

/** YUV to RGB for the pass's own conversion: rgb = [matrix] (column major) * (yuv - [offset]). */
class YuvConversion(val matrix: FloatArray, val offset: FloatArray)

// android.hardware.DataSpace's fields, spelled out so the decision runs on a plain JVM
private const val STANDARD = 63 shl 16
private const val TRANSFER = 31 shl 22
private const val RANGE = 7 shl 27

// The pass's own conversion for a buffer of [dataSpace], or null to leave it to the GPU's sampler. Only a buffer that states a
// video range matrix is converted: that is the encoder's stream, while Heavy's and Preview's own are full range.
// [fullToo] is for pictures that go to the computer, where a sampler that takes full range for video range would stretch the contrast.
internal fun previewConversion(sdk: Int, rawSampling: Boolean, dataSpace: Int, fullToo: Boolean = false): YuvConversion? {
    if (sdk < 33 || !rawSampling) return null
    // The legacy JFIF, BT.601 625, BT.601 525 and BT.709 numbers
    val space = when (dataSpace) {
        0x101 -> (2 shl 16) or (1 shl 27)
        0x102 -> (2 shl 16) or (2 shl 27)
        0x103 -> (4 shl 16) or (2 shl 27)
        0x104 -> (1 shl 16) or (2 shl 27)
        else -> dataSpace
    }
    val transfer = (space and TRANSFER) shr 22
    if (transfer == 7 || transfer == 8) return null  // PQ and HLG: HDR
    // Nothing is guessed: a wrong matrix or range shifts colours or clips
    val (kr, kb) = when ((space and STANDARD) shr 16) {
        1 -> 0.2126f to 0.0722f
        2, 4 -> 0.299f to 0.114f
        else -> return null
    }
    val range = (space and RANGE) shr 27
    if (range != 2 && !(range == 1 && fullToo)) return null
    val y = if (range == 1) 1f else 255f / 219f
    val c = if (range == 1) 1f else 255f / 224f
    val kg = 1f - kr - kb
    return YuvConversion(
        floatArrayOf(
            y, y, y,
            0f, -2f * kb * (1f - kb) / kg * c, 2f * (1f - kb) * c,
            2f * (1f - kr) * c, -2f * kr * (1f - kr) / kg * c, 0f,
        ),
        floatArrayOf(if (range == 1) 0f else 16f / 255f, 128f / 255f, 128f / 255f),
    )
}

// One bad draw can be a passing thing: only failed camera frames in a row end the pass
internal class DrawFailures {
    private var inARow = 0

    fun givesUp(drawn: Boolean, newFrame: Boolean): Boolean {
        if (drawn) inARow = 0 else if (newFrame) inARow++
        return inARow >= 3
    }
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
