package com.telescope

import android.animation.ValueAnimator
import android.annotation.SuppressLint
import android.content.Context
import android.graphics.Canvas
import android.graphics.RectF
import android.view.HapticFeedbackConstants
import android.view.MotionEvent
import android.view.View
import android.view.ViewConfiguration
import android.view.animation.DecelerateInterpolator
import androidx.core.graphics.ColorUtils
import kotlin.math.abs
import kotlin.math.ceil
import kotlin.math.floor
import kotlin.math.cos
import kotlin.math.ln
import kotlin.math.pow
import kotlin.math.roundToInt
import kotlin.math.sin

private fun log2(v: Float) = ln(v) / ln(2f)

/** The lens stops between the row and the picture. A tap picks a stop; a sideways drag hands over to the arc. */
@SuppressLint("ViewConstructor")
internal class ZoomPill(context: Context, private val ink: Ink) : View(context) {
    private val dial = context.dialFormat()
    var reading: ZoomReading? = null
        set(v) { field = v; requestLayout(); invalidate() }
    var textAngle = 0f
        set(v) { if (field != v) { field = v; invalidate() } }

    var onStop: (Float) -> Unit = {}
    var onDragBegin: () -> Unit = {}
    var onDrag: (Float) -> Unit = {}
    var onDragEnd: () -> Unit = {}

    private val slop = ViewConfiguration.get(context).scaledTouchSlop
    private val bg = ink.fill()
    private val chip = ink.fill()
    private val label = ink.text(13f, bold = true)
    private val rect = RectF()
    private var downX = 0f
    private var lastX = 0f
    private var dragging = false

    val wantedWidth get() = ((reading?.stops?.size ?: 0) * STOP + 2 * PAD) * ink.d

    // The stop shown as current: the longest lens at or below the zoom
    private fun current(r: ZoomReading): Int {
        var best = 0
        r.stops.forEachIndexed { i, s -> if (s.zoom <= r.ratio + 0.01f) best = i }
        return best
    }

    private fun stopX(i: Int) = (PAD + STOP * i + STOP / 2f) * ink.d

    override fun onDraw(canvas: Canvas) {
        val r = reading ?: return
        val d = ink.d
        rect.set(0f, 0f, width.toFloat(), height.toFloat())
        bg.color = ink.overlay
        canvas.drawRoundRect(rect, height / 2f, height / 2f, bg)
        val now = current(r)
        val cy = height / 2f
        r.stops.forEachIndexed { i, s ->
            val x = stopX(i)
            if (i == now) {
                chip.color = ColorUtils.setAlphaComponent(ink.scrim, 150)
                canvas.drawCircle(x, cy, 17 * d, chip)
                label.color = ink.accent
                val text = dial.zoomTimes(r.ratio)
                // A longer reading like 1.3× shrinks a little to stay inside its circle
                val base = 13f * ink.sp
                label.textSize = base
                val w = label.measureText(text)
                if (w > 28 * d) label.textSize = base * 28 * d / w
                canvas.uprightText(text, x, cy, label, textAngle)
                label.textSize = base
            } else {
                label.color = ink.ink2
                canvas.uprightText(dial.zoom(s.zoom), x, cy, label, textAngle)
            }
        }
    }

    @SuppressLint("ClickableViewAccessibility")
    override fun onTouchEvent(event: MotionEvent): Boolean {
        val r = reading ?: return false
        when (event.actionMasked) {
            MotionEvent.ACTION_DOWN -> {
                downX = event.x
                lastX = event.x
                dragging = false
                parent?.requestDisallowInterceptTouchEvent(true)
            }
            MotionEvent.ACTION_MOVE -> {
                if (!dragging && abs(event.x - downX) > slop) {
                    dragging = true
                    lastX = event.x
                    onDragBegin()
                }
                if (dragging) {
                    onDrag(event.x - lastX)
                    lastX = event.x
                }
            }
            MotionEvent.ACTION_UP -> {
                if (dragging) onDragEnd()
                else if (r.stops.isNotEmpty()) {
                    val i = ((event.x / ink.d - PAD) / STOP).toInt().coerceIn(0, r.stops.size - 1)
                    performClick()
                    onStop(r.stops[i].zoom)
                }
                dragging = false
            }
            MotionEvent.ACTION_CANCEL -> { if (dragging) onDragEnd(); dragging = false }
        }
        return true
    }

    override fun performClick(): Boolean = super.performClick()

    companion object {
        const val STOP = 44f
        const val PAD = 4f
        const val HEIGHT = 40f
    }
}

/**
 * The zoom arc a drag on the pill opens: a dial turning under a fixed violet mark, lens stops labelled with
 * their mm, the zoom written above. Labels stay upright, turned in place by [textAngle].
 */
@SuppressLint("ViewConstructor")
internal class ZoomArc(context: Context, private val ink: Ink) : View(context) {
    private val dial = context.dialFormat()
    var reading: ZoomReading? = null
        set(v) { field = v; if (!held && settle == null) shown = v?.ratio ?: shown; invalidate() }
    var textAngle = 0f
        set(v) { if (field != v) { field = v; invalidate() } }
    var reversed = false

    /** Called with each new zoom while a drag turns the dial. */
    var onZoom: (Float) -> Unit = {}

    private var shown = 1f
    private var held = false
    private var dragged = false  // the dial turned since it was last let go
    private var detentLeft = 0f  // drag still to spend before the dial moves on from a stop it was held on
    private var settle: ValueAnimator? = null
    private val face = ink.fill()
    private val tick = ink.stroke(1.5f)
    private val dot = ink.fill()
    private val mark = ink.stroke(3f)
    private val stopText = ink.text(13f, bold = true)
    private val mmText = ink.text(10.5f)
    private val valueText = ink.text(20f, bold = true)

    private val radius get() = width * 1.15f
    private val top get() = ARC_TOP * ink.d
    private val sign get() = if (reversed) -1f else 1f

    // Where on the dial a zoom sits, in degrees from the mark
    private fun angleOf(ratio: Float) = (log2(ratio) - log2(shown)) * DEG_PER_DOUBLING * sign

    fun begin() { held = true; dragged = false; stopSettling() }

    /** The finger is off: a dial let go close to a lens stop settles on it. */
    fun end() {
        held = false
        detentLeft = 0f
        if (!dragged) return
        dragged = false
        val r = reading ?: return
        val stop = LensZoom.snapTarget(shown, r.stops.map { it.zoom }, SNAP_TICKS * 1f) ?: return
        settleOn(stop)
    }

    private fun stopSettling() { settle?.cancel(); settle = null }

    // A short ease onto the stop, so the picture glides the last few ticks; the same tick under the finger as passing a stop
    private fun settleOn(stop: Float) {
        val from = shown
        if (!Motion.on()) { shown = stop; onZoom(stop); performHapticFeedback(HapticFeedbackConstants.CLOCK_TICK); invalidate(); return }
        settle = ValueAnimator.ofFloat(0f, 1f).apply {
            duration = SETTLE_MS
            interpolator = DecelerateInterpolator()
            addUpdateListener {
                // Moved in the log of the zoom, which is how the dial and the eye count it
                shown = from * (stop / from).pow(it.animatedFraction)
                onZoom(shown)
                invalidate()
            }
            addListener(object : android.animation.AnimatorListenerAdapter() {
                private var cancelled = false
                override fun onAnimationCancel(a: android.animation.Animator) { cancelled = true }
                override fun onAnimationEnd(a: android.animation.Animator) {
                    if (settle === a) settle = null
                    if (cancelled) return
                    shown = stop
                    onZoom(stop)
                    performHapticFeedback(HapticFeedbackConstants.CLOCK_TICK)
                    invalidate()
                }
            })
            start()
        }
    }

    /** A finger on the open arc turns it too: [onGrab] when it lands, [onRelease] when it lifts. */
    var onGrab: () -> Unit = {}
    var onRelease: () -> Unit = {}
    private var lastX = 0f

    @SuppressLint("ClickableViewAccessibility")
    override fun onTouchEvent(event: MotionEvent): Boolean {
        when (event.actionMasked) {
            MotionEvent.ACTION_DOWN -> { lastX = event.x; begin(); onGrab(); parent?.requestDisallowInterceptTouchEvent(true) }
            MotionEvent.ACTION_MOVE -> { drag(event.x - lastX); lastX = event.x }
            MotionEvent.ACTION_UP, MotionEvent.ACTION_CANCEL -> { end(); onRelease() }
        }
        return true
    }

    /** A drag of [dx] pixels turns the dial as if a finger rolled its rim. */
    fun drag(dx: Float) {
        val r = reading ?: return
        stopSettling()
        dragged = true
        // A stop holds the dial for a few pixels of drag (less than a tick), then lets go: fine zoom stays fine
        var move = dx
        if (detentLeft > 0f) {
            val spent = minOf(abs(move), detentLeft)
            detentLeft -= spent
            move -= spent * Math.signum(move)
            if (detentLeft > 0f || move == 0f) return
        }
        val degrees = Math.toDegrees((-move / radius).toDouble()).toFloat() * sign
        var next = (shown * 2f.pow(degrees / DEG_PER_DOUBLING)).coerceIn(r.min, r.max)
        val crossed = r.stops.firstOrNull { s -> (shown - s.zoom) * (next - s.zoom) < 0f }
        if (crossed != null) {
            performHapticFeedback(HapticFeedbackConstants.CLOCK_TICK)
            next = crossed.zoom
            detentLeft = DETENT_DP * ink.d
        }
        shown = next
        onZoom(next)
        invalidate()
    }

    override fun onDraw(canvas: Canvas) {
        val r = reading ?: return
        val d = ink.d
        val cx = width / 2f
        val cy = top + radius
        face.color = ColorUtils.setAlphaComponent(ink.scrim, 200)
        canvas.drawCircle(cx, cy, radius, face)

        fun at(deg: Float, rr: Float): Pair<Float, Float> {
            val a = Math.toRadians(deg.toDouble())
            return (cx + rr * sin(a).toFloat()) to (cy - rr * cos(a).toFloat())
        }

        // Ticks fade out toward the ends of the arc
        fun fade(deg: Float) = ((EDGE_DEG - abs(deg)) / 12f).coerceIn(0f, 1f)
        // One tick every twelfth of a doubling counted from 1x, so they keep one spacing; every sixth (1x, 1.4x, 2x...) is long
        val from = ceil(log2(r.min) * TICKS_PER_DOUBLING - 0.001f).toInt()
        val to = floor(log2(r.max) * TICKS_PER_DOUBLING + 0.001f).toInt()
        for (k in from..to) {
            val deg = angleOf(2f.pow(k / TICKS_PER_DOUBLING.toFloat()))
            val a = fade(deg)
            if (a <= 0f) continue
            val long = Math.floorMod(k, LONG_EVERY) == 0
            val (x1, y1) = at(deg, radius - 6 * d)
            val (x2, y2) = at(deg, radius - (if (long) 20 else 13) * d)
            tick.color = ColorUtils.setAlphaComponent(ink.ink, (255 * a * if (long) 0.95f else 0.55f).roundToInt())
            canvas.drawLine(x1, y1, x2, y2, tick)
        }

        // Turned labels stand as tall as they were wide: each keeps clear of the ticks and the one above by its own height
        val turn = abs(sin(Math.toRadians(textAngle.toDouble()))).toFloat()
        fun depth(p: android.graphics.Paint, text: String) = turn * p.measureText(text) / 2f + (1 - turn) * p.textSize * 0.36f
        fun across(p: android.graphics.Paint, text: String) = (1 - turn) * p.measureText(text) / 2f + turn * p.textSize * 0.36f

        // The lenses (and the far end) get a dot under the ticks with the ratio and its mm below, wherever they fall between ticks
        val labelled = r.stops.map { it.zoom to it.mm } + (r.max to 0)
        for ((z, mm) in labelled) {
            val deg = angleOf(z)
            val ratio = dial.zoom(z)
            val focal = if (mm > 0) mm else (r.mainMm * z).roundToInt()
            val mmLabel = if (focal > 0) context.getString(R.string.preview_zoom_mm, focal) else ""
            // A stop's labels fade out before they would run off the side of the screen
            val (dx, dy) = at(deg, radius - DOT_R * d)
            val wide = maxOf(across(stopText, ratio), across(mmText, mmLabel))
            val inside = ((minOf(dx, width - dx) - wide) / (8 * d)).coerceIn(0f, 1f)
            if (fade(deg) <= 0f) continue
            dot.color = ColorUtils.setAlphaComponent(ink.ink, (255 * fade(deg)).roundToInt())
            canvas.drawCircle(dx, dy, 2.5f * d, dot)
            val alpha = (255 * fade(deg) * inside).roundToInt()
            if (alpha <= 0) continue
            val ratioR = radius - (DOT_R + 8) * d - depth(stopText, ratio)
            val (lx, ly) = at(deg, ratioR)
            stopText.color = ColorUtils.setAlphaComponent(ink.ink, alpha)
            canvas.uprightText(ratio, lx, ly, stopText, textAngle)
            if (focal > 0) {
                val (mx, my) = at(deg, ratioR - depth(stopText, ratio) - 5 * d - depth(mmText, mmLabel))
                mmText.color = ColorUtils.setAlphaComponent(ink.ink2, alpha)
                canvas.uprightText(mmLabel, mx, my, mmText, textAngle)
            }
        }
        mark.color = ink.accent
        canvas.drawLine(cx, top - 4 * d, cx, top + 20 * d, mark)
        valueText.color = ink.accent
        canvas.uprightText(dial.zoomTimes(shown), cx, top - 30 * d, valueText, textAngle)
    }

    companion object {
        const val ARC_TOP = 56f
        const val DEG_PER_DOUBLING = 22f
        private const val TICKS_PER_DOUBLING = 12
        // Let go within this many ticks of a stop and the dial settles on it; a stop holds the dial for this much drag on the way past
        const val SNAP_TICKS = 3
        private const val DETENT_DP = 7f
        private const val SETTLE_MS = 140L
        private const val LONG_EVERY = 6
        private const val EDGE_DEG = 40f
        private const val DOT_R = 28f
        const val HEIGHT = 250f
    }
}
