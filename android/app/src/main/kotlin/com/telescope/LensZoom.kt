package com.telescope

import kotlin.math.abs
import kotlin.math.ln
import kotlin.math.roundToInt

// The zoom pill's maths, pure so it's tested without a phone. Lens stops sit relative to the main lens. A lens crops digitally
// past its own zoom (ZoomRequest.ratio, then crop) and the longest lens that needn't crop is the one picked for a ratio.
object LensZoom {
    /** The longest zoom the pill offers, relative to the main lens. */
    const val MAX_RATIO = 10f

    // A lens within this share of a stop's ratio counts as the stop itself
    private const val NEAR = 0.05f

    // Exactly on a limit counts as inside it: rounding would decide it otherwise, and differently from the desktop's
    private const val SLACK = 1e-4f

    /** [camera] frames [base] times the main lens's picture (0.5 is an ultra-wide, 3 a telephoto). */
    class Lens(val camera: CameraEntry, val base: Float)

    /** The lenses of one side of the phone with the stops the pill shows. [main] is the one at ratio 1. */
    class Family(val main: CameraEntry, val lenses: List<Lens>, val stops: List<LensStop>) {
        val mainMm: Int get() = main.focalMm
        val min: Float get() = lenses.first().base
        val max: Float get() = lenses.maxOf { reach(it) }.coerceIn(min, MAX_RATIO.coerceAtLeast(min))

        fun baseOf(camera: CameraEntry?): Float =
            lenses.firstOrNull { it.camera.id == camera?.id }?.base
                ?: camera?.takeIf { it.focalMm > 0 && main.focalMm > 0 }?.let { it.focalMm.toFloat() / main.focalMm } ?: 1f
    }

    /** What to ask for: this lens with this zoom on it. */
    class Plan(val camera: CameraEntry, val zoom: ZoomRequest)

    // Camera2 only crops inside the picture at a zoom ratio of 1 (a crop that shrinks both sides is dropped above it), so a lens
    // reaches as far as its zoom ratio or its crop does, not the two together
    private fun reach(lens: Lens) = lens.base * maxResidual(lens.camera)

    /** How far [camera] zooms on its own picture: by ratio or, past that, by crop. */
    fun maxResidual(camera: CameraEntry): Float = maxOf(camera.zoomRatioMax.coerceAtLeast(1f), camera.cropZoomMax.coerceAtLeast(1f))

    /** The request for [residual] times the picture [camera] frames: by ratio while it reaches, a crop at ratio 1 past that. */
    fun request(camera: CameraEntry, residual: Float, keep: ZoomRequest = ZoomRequest()): ZoomRequest {
        val r = residual.coerceIn(1f, maxResidual(camera))
        // Match the desktop slider on Auto: Camera2 gets a lens stop and both previews crop the rest.
        if (camera.lensKind == LensLabel.AUTO && camera.lensZooms.isNotEmpty()) {
            val lens = camera.lensZooms.lastOrNull { it <= r } ?: 1f
            val crop = if (lens == 1f && camera.freeformCrop) minOf(r, camera.cropZoomMax) else 1f
            return ZoomRequest(lens, crop, preview = PreviewCrop(r / (lens * crop)))
        }
        return if (r <= camera.zoomRatioMax.coerceAtLeast(1f) || r <= 1.001f) ZoomRequest(r, 1f, 0.5f, 0.5f)
        else ZoomRequest(1f, r, 0.5f, 0.5f)
    }

    /** The lenses on the side of [current] and their stops; null when that side has no known focal lengths (an external camera). */
    fun family(cameras: List<CameraEntry>, current: CameraEntry?): Family? {
        val facing = current?.facing ?: return null
        val side = cameras.filter { it.facing == facing && it.focalMm > 0 }
        if (side.none { it.id == current.id }) return null
        val main = side.firstOrNull { it.lensKind == LensLabel.AUTO } ?: side.firstOrNull { it.logicalId == null } ?: return null
        val mm = main.focalMm.toFloat()
        val lenses = mutableListOf(Lens(main, 1f))
        val stops = mutableListOf(LensStop(1f, main.focalMm))
        if (main.lensKind == LensLabel.AUTO) {
            // The logical camera zooms through its lenses itself: only a lens it can't reach is a lens of its own
            main.lensZooms.forEach { z -> stops += LensStop(z, (mm * z).roundToInt()) }
            side.filter { it.logicalId == main.id }.forEach { lens ->
                val base = lens.focalMm / mm
                if (base < 1f - NEAR - SLACK || (base > 1f + NEAR + SLACK && base > main.zoomRatioMax * 1.02f + SLACK)) {
                    lenses += Lens(lens, base)
                    stops += LensStop(base, lens.focalMm)
                }
            }
        } else {
            side.filter { it.id != main.id && it.logicalId == null }.forEach { lens ->
                val base = lens.focalMm / mm
                lenses += Lens(lens, base)
                stops += LensStop(base, lens.focalMm)
            }
        }
        val distinct = stops.sortedBy { it.zoom }.fold(mutableListOf<LensStop>()) { out, s ->
            if (out.isEmpty() || abs(s.zoom - out.last().zoom) / out.last().zoom > NEAR + SLACK) out += s
            out
        }
        return Family(main, lenses.sortedBy { it.base }, distinct)
    }

    /** Zoom as the pill shows it for [current] with [zoom] asked of it. */
    fun reading(family: Family, current: CameraEntry?, zoom: ZoomRequest): ZoomReading {
        val raw = family.baseOf(current) * zoom.shown
        val shown = if (zoom.preview.zoom > 1.001f) raw.coerceAtLeast(family.min) else raw.coerceIn(family.min, family.max)
        return ZoomReading(shown, family.min, family.max, family.stops, family.mainMm)
    }

    /** The stop to settle on when a dial is let go at [zoom]: the nearest of [stops] within [ticks] twelfths of a doubling, null when none is or it sits on one. */
    fun snapTarget(zoom: Float, stops: List<Float>, ticks: Float): Float? {
        if (zoom <= 0f) return null
        val near = stops.filter { it > 0f }.minByOrNull { abs(ln(zoom / it)) } ?: return null
        val away = abs(ln(zoom / near)) / ln(2f) * 12f
        return near.takeIf { away <= ticks && away > 1e-3f }
    }

    /** The lens and zoom for [ratio]; [keep] says where a crop sits (x, y), which only matters once it crops. */
    fun plan(family: Family, ratio: Float, keep: ZoomRequest = ZoomRequest()): Plan {
        val r = ratio.coerceIn(family.min, family.max)
        val lens = family.lenses.lastOrNull { it.base <= r * 1.001f } ?: family.lenses.first()
        return Plan(lens.camera, request(lens.camera, r / lens.base, keep))
    }

    // True when the phone has both a front and a back camera to flip between.
    fun canFlip(cameras: List<CameraEntry>): Boolean =
        cameras.any { it.facing == LensLabel.FRONT } && cameras.any { it.facing == LensLabel.BACK }

    // Main camera on the opposite side of [current], preferring the logical auto lens when present.
    fun flipTarget(cameras: List<CameraEntry>, current: CameraEntry?): CameraEntry? {
        val want = if (current?.facing == LensLabel.FRONT) LensLabel.BACK else LensLabel.FRONT
        val side = cameras.filter { it.facing == want }
        return side.firstOrNull { it.lensKind == LensLabel.AUTO } ?: side.firstOrNull { it.logicalId == null } ?: side.firstOrNull()
    }
}
