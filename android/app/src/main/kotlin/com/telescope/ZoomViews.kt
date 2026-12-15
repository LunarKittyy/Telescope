package com.telescope

import android.annotation.SuppressLint
import android.content.Context
import android.graphics.Canvas
import android.graphics.RectF
import android.view.HapticFeedbackConstants
import android.view.MotionEvent
import android.view.View
import android.view.ViewConfiguration
import androidx.core.graphics.ColorUtils
import kotlin.math.abs
import kotlin.math.cos
import kotlin.math.ln
import kotlin.math.pow
import kotlin.math.roundToInt
import kotlin.math.sin

private fun log2(v: Float) = ln(v) / ln(2f)

/** The lens stops between the row and the picture. A tap picks a stop; a sideways drag hands over to the arc. */
@SuppressLint("ViewConstructor")
internal class ZoomPill(context: Context, private val ink: Ink) : View(context) {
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
                val text = ControlScales.formatZoom(r.ratio) + "×"
                // A longer reading like 1.3× shrinks a little to stay inside its circle
                val base = 13f * ink.sp
                label.textSize = base
                val w = label.measureText(text)
                if (w > 28 * d) label.textSize = base * 28 * d / w
                canvas.uprightText(text, x, cy, label, textAngle)
                label.textSize = base
            } else {
                label.color = ink.ink2
                canvas.uprightText(ControlScales.formatZoom(s.zoom), x, cy, label, textAngle)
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
    var reading: ZoomReading? = null
        set(v) { field = v; if (!held) shown = v?.ratio ?: shown; invalidate() }
    var textAngle = 0f
        set(v) { if (field != v) { field = v; invalidate() } }
    var reversed = false

    /** Called with each new zoom while a drag turns the dial. */
    var onZoom: (Float) -> Unit = {}

    private var shown = 1f
    private var held = false
    private val face = ink.fill()
    private val tick = ink.stroke(1.5f)
    private val mark = ink.stroke(3f)
    private val stopText = ink.text(13f, bold = true)
    private val mmText = ink.text(10.5f)
    private val valueText = ink.text(20f, bold = true)

    private val radius get() = width * 1.15f
    private val top get() = ARC_TOP * ink.d
    private val sign get() = if (reversed) -1f else 1f

    // Where on the dial a zoom sits, in degrees from the mark
    private fun angleOf(ratio: Float) = (log2(ratio) - log2(shown)) * DEG_PER_DOUBLING * sign

    fun begin() { held = true }
    fun end() { held = false }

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
        val degrees = Math.toDegrees((-dx / radius).toDouble()).toFloat() * sign
        val next = (shown * 2f.pow(degrees / DEG_PER_DOUBLING)).coerceIn(r.min, r.max)
        val crossed = r.stops.any { s -> (shown - s.zoom) * (next - s.zoom) < 0f }
        if (crossed) performHapticFeedback(HapticFeedbackConstants.CLOCK_TICK)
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

        // A tick every twelfth of a doubling across the lens's range, the visible ones only
        val steps = (log2(r.max / r.min) * 12).roundToInt()
        for (i in 0..steps) {
            val z = r.min * 2f.pow(i / 12f)
            val deg = angleOf(z)
            if (abs(deg) > 40f) continue
            val (x1, y1) = at(deg, radius - 6 * d)
            val (x2, y2) = at(deg, radius - 15 * d)
            tick.color = ColorUtils.setAlphaComponent(ink.ink, 170)
            canvas.drawLine(x1, y1, x2, y2, tick)
        }
        // Lens stops and the far end get a long tick with the ratio and its mm under it
        val labelled = r.stops.map { it.zoom to it.mm } + (r.max to 0)
        for ((z, mm) in labelled) {
            val deg = angleOf(z)
            if (abs(deg) > 40f) continue
            val (x1, y1) = at(deg, radius - 6 * d)
            val (x2, y2) = at(deg, radius - 22 * d)
            tick.color = ink.ink
            canvas.drawLine(x1, y1, x2, y2, tick)
            val (lx, ly) = at(deg, radius - 36 * d)
            stopText.color = ink.ink
            canvas.uprightText(ControlScales.formatZoom(z), lx, ly, stopText, textAngle)
            val focal = if (mm > 0) mm else (r.mainMm * z).roundToInt()
            if (focal > 0) {
                val (mx, my) = at(deg, radius - 52 * d)
                mmText.color = ink.ink2
                canvas.uprightText(context.getString(R.string.preview_zoom_mm, focal), mx, my, mmText, textAngle)
            }
        }
        mark.color = ink.accent
        canvas.drawLine(cx, top - 4 * d, cx, top + 20 * d, mark)
        valueText.color = ink.accent
        canvas.uprightText(ControlScales.formatZoom(shown) + "×", cx, top - 30 * d, valueText, textAngle)
    }

    companion object {
        const val ARC_TOP = 56f
        const val DEG_PER_DOUBLING = 22f
        const val HEIGHT = 250f
    }
}
