package com.telescope

// The scale and turn the preview's TextureView needs, so the picture stands upright and undistorted
object PreviewTransform {
    /** [scaleX] and [scaleY] stretch the view's own rectangle, then it turns by [rotateDegrees], all about its centre. */
    data class Result(val scaleX: Float, val scaleY: Float, val rotateDegrees: Float)

    // Camera2 hands over the picture upright for the phone's natural orientation, so a turned display needs a turn back
    fun rotationFor(displayDegrees: Int): Float = when (((displayDegrees % 360) + 360) % 360) {
        90 -> -90f
        180 -> 180f
        270 -> 90f
        else -> 0f
    }

    /** [cover] fills the view and crops (the standalone crop box); otherwise the whole picture shows (a running stream). */
    fun compute(viewW: Float, viewH: Float, bufW: Float, bufH: Float,
                sensorOrientation: Int, displayDegrees: Int, cover: Boolean): Result {
        val swapped = sensorOrientation == 90 || sensorOrientation == 270
        val picW = if (swapped) bufH else bufW
        val picH = if (swapped) bufW else bufH
        val turned = rotationFor(displayDegrees).let { it == 90f || it == -90f }
        val shownW = if (turned) picH else picW
        val shownH = if (turned) picW else picH
        val fitW = viewW / shownW
        val fitH = viewH / shownH
        val scale = if (cover) maxOf(fitW, fitH) else minOf(fitW, fitH)
        return Result(picW * scale / viewW, picH * scale / viewH, rotationFor(displayDegrees))
    }

    /**
     * A point (0..1) of the upright picture as a point of the camera's own frame, which is what focus and metering take: the
     * buffer is the picture turned [sensorOrientation] clockwise. Neither is mirrored, front camera or not.
     */
    fun toFrame(u: Float, v: Float, sensorOrientation: Int): Pair<Float, Float> = when (((sensorOrientation % 360) + 360) % 360) {
        90 -> v to 1f - u
        180 -> 1f - u to 1f - v
        270 -> 1f - v to u
        else -> u to v
    }

    // A point (0..1) of the camera's own frame back to the upright picture, undoing toFrame.
    fun fromFrame(fx: Float, fy: Float, sensorOrientation: Int): Pair<Float, Float> = when (((sensorOrientation % 360) + 360) % 360) {
        90 -> 1f - fy to fx
        180 -> 1f - fx to 1f - fy
        270 -> fy to 1f - fx
        else -> fx to fy
    }

    // A point (0..1) in the upright picture mapped onto the view through [r], undoing toPicture.
    fun toView(u: Float, v: Float, viewW: Float, viewH: Float, r: Result): Pair<Float, Float> {
        val sx = (u - 0.5f) * r.scaleX * viewW
        val sy = (v - 0.5f) * r.scaleY * viewH
        val rad = Math.toRadians(r.rotateDegrees.toDouble())
        val c = kotlin.math.cos(rad).toFloat()
        val s = kotlin.math.sin(rad).toFloat()
        return (sx * c - sy * s + viewW / 2f) to (sx * s + sy * c + viewH / 2f)
    }

    /** A touch at [x], [y] in the view as a point (0..1) in the picture, undoing [r]; null on the black bars. */
    fun toPicture(x: Float, y: Float, viewW: Float, viewH: Float, r: Result): Pair<Float, Float>? {
        if (viewW <= 0f || viewH <= 0f || r.scaleX == 0f || r.scaleY == 0f) return null
        val cx = viewW / 2f
        val cy = viewH / 2f
        // Turn back first (the view turns after it scales), then unscale
        val rad = Math.toRadians(-r.rotateDegrees.toDouble())
        val c = kotlin.math.cos(rad).toFloat()
        val s = kotlin.math.sin(rad).toFloat()
        val dx = x - cx
        val dy = y - cy
        val ux = (dx * c - dy * s) / (r.scaleX * viewW) + 0.5f
        val uy = (dx * s + dy * c) / (r.scaleY * viewH) + 0.5f
        return if (ux in 0f..1f && uy in 0f..1f) ux to uy else null
    }
}
