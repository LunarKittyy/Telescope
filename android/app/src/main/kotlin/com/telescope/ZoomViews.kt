package com.telescope

import android.animation.ValueAnimator
import android.annotation.SuppressLint
import android.content.Context
import android.graphics.Canvas
import android.graphics.RectF
import android.os.SystemClock
import android.view.HapticFeedbackConstants
import android.view.MotionEvent
import android.view.View
import android.view.ViewConfiguration
import android.view.animation.DecelerateInterpolator
import androidx.core.graphics.ColorUtils
import androidx.core.graphics.withRotation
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

    init {
        speaksAsSlider({ reading?.let { dial.zoom(it.ratio) } ?: "" }, { isEnabled && reading != null }) { by ->
            reading?.let { r -> zoomStep(r, by).also(onStop) }?.let(dial::zoom)
        }
    }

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
        val cy = height / 2f
        val half = HEIGHT / 2f * d
        rect.set(0f, cy - half, width.toFloat(), cy + half)
        bg.color = ink.overlay
        canvas.drawRoundRect(rect, half, half, bg)
        val now = current(r)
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
        if (!isEnabled && event.actionMasked == MotionEvent.ACTION_DOWN) return false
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
        // A tenth closer or further, stopping at each lens on the way
        fun zoomStep(r: ZoomReading, by: Int): Float {
            val to = (if (by > 0) r.ratio * 1.1f else r.ratio / 1.1f).coerceIn(r.min, r.max)
            val passed = r.stops.map { it.zoom }.filter { if (by > 0) it > r.ratio + 0.01f && it < to else it < r.ratio - 0.01f && it > to }
            return (if (by > 0) passed.minOrNull() else passed.maxOrNull()) ?: to
        }

        const val STOP = 44f
        const val PAD = 4f
        const val HEIGHT = 40f
        // What a tap can hit, a little taller than what's drawn
        const val TOUCH_HEIGHT = 48f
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
        if (!Motion.on()) { turnTo(stop); performHapticFeedback(HapticFeedbackConstants.CLOCK_TICK); return }
        settle = ValueAnimator.ofFloat(0f, 1f).apply {
            duration = SETTLE_MS
            interpolator = DecelerateInterpolator()
            addUpdateListener {
                // Moved in the log of the zoom, which is how the dial and the eye count it
                turnTo(if (it.animatedFraction == 1f) stop else from * (stop / from).pow(it.animatedFraction))
            }
            addListener(object : android.animation.AnimatorListenerAdapter() {
                private var cancelled = false
                override fun onAnimationCancel(a: android.animation.Animator) { cancelled = true }
                override fun onAnimationEnd(a: android.animation.Animator) {
                    if (settle === a) settle = null
                    if (cancelled) return
                    turnTo(stop)
                    performHapticFeedback(HapticFeedbackConstants.CLOCK_TICK)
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
        turnTo(next)
    }

    private fun turnTo(next: Float) {
        if (next == shown) return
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

// Round torch bubble on the other side of the zoom pill from the flip bubble: a tap turns the flash on as a light, and it is ringed while on.
@SuppressLint("ViewConstructor")
internal class TorchButton(context: Context, private val ink: Ink) : View(context) {
    var on = false
        set(v) { if (field != v) { field = v; invalidate() } }
    var textAngle = 0f
        set(v) { if (field != v) { field = v; invalidate() } }

    private val icon = context.lineIcon(R.drawable.ic_torch)
    private val bg = ink.fill()
    private val ring = ink.stroke(RING_W)

    init {
        isClickable = true
        isFocusable = true
        speaksAsButton { on }
    }

    override fun onDraw(canvas: Canvas) {
        val d = ink.d
        val cx = width / 2f
        val cy = height / 2f
        val r = (BUBBLE / 2f) * d
        bg.color = ink.overlay
        canvas.drawCircle(cx, cy, r, bg)
        val s = (ICON * d).roundToInt()
        canvas.withRotation(textAngle, cx, cy) {
            icon.setBounds((cx - s / 2f).roundToInt(), (cy - s / 2f).roundToInt(), (cx + s / 2f).roundToInt(), (cy + s / 2f).roundToInt())
            icon.setTint(if (on) ink.accent else ink.ink)
            icon.draw(canvas)
        }
        if (on) {
            ring.color = ink.accent
            // Inside the bubble, so it stays the size of the others
            canvas.drawCircle(cx, cy, r - RING_W * d / 2f, ring)
        }
    }

    companion object {
        const val BUBBLE = ZoomPill.HEIGHT
        const val SIZE = FlipButton.SIZE
        private const val ICON = 22f
        private const val RING_W = 2f
    }
}

// Round flip-camera bubble beside the zoom pill: holds 2 s with a filling ring and 8% swell, or flips on tap when hold is off.
@SuppressLint("ViewConstructor")
internal class FlipButton(context: Context, private val ink: Ink) : View(context) {
    var holdToFlip = true
    var textAngle = 0f
        set(v) { if (field != v) { field = v; invalidate() } }
    var onFlip: () -> Unit = {}

    private val hold = FlipHold(SystemClock::uptimeMillis)
    private val icon = context.lineIcon(R.drawable.ic_flip_camera)
    private val swell = Spring.settling(SWELL_MS)
    private val spin = Spring.settling(FLIP_MS)
    private val ringFade = Spring.settling(Motion.FADE_OUT_MS)
    private val bg = ink.fill()
    private val ring = ink.stroke(RING_W)
    private val ringRect = RectF()
    private val slop = ViewConfiguration.get(context).scaledTouchSlop
    private val frames = Frames(this) { dt -> frame(dt) }
    private var fromTouch = false

    init {
        isClickable = true
        isFocusable = true
        speaksAsButton()
    }

    // Stops any in-flight hold and clears the ring without flipping.
    fun cancelHold() {
        hold.reset()
        swell.snap(0f)
        ringFade.snap(0f)
        invalidate()
    }

    private fun frame(dt: Float): Boolean {
        if (hold.step()) completeFlip(fromHold = true)
        swell.target = if (hold.holding) 1f else 0f
        swell.settleIn(if (hold.holding) SWELL_MS else SHRINK_MS)
        if (Motion.on()) {
            swell.step(dt)
            spin.step(dt)
            ringFade.step(dt)
        } else {
            swell.snap(swell.target)
            spin.snap(spin.target)
            ringFade.snap(ringFade.target)
        }
        invalidate()
        return hold.active || !swell.atRest || !spin.atRest || !ringFade.atRest
    }

    private fun completeFlip(fromHold: Boolean) {
        performHapticFeedback(HapticFeedbackConstants.CLOCK_TICK)
        spin.target += 180f
        if (fromHold) {
            ringFade.snap(1f)
            ringFade.target = 0f
        }
        if (!Motion.on()) {
            spin.snap(spin.target)
            ringFade.snap(0f)
            swell.snap(0f)
        }
        onFlip()
        if (isAttachedToWindow) frames.start()
        invalidate()
    }

    override fun onDraw(canvas: Canvas) {
        val d = ink.d
        val cx = width / 2f
        val cy = height / 2f
        val scale = 1f + HOLD_GROW * swell.value
        val r = (BUBBLE / 2f) * d * scale
        bg.color = ink.overlay
        canvas.drawCircle(cx, cy, r, bg)

        val s = (ICON * d * scale).roundToInt()
        canvas.withRotation(textAngle + spin.value, cx, cy) {
            icon.setBounds((cx - s / 2f).roundToInt(), (cy - s / 2f).roundToInt(),
                (cx + s / 2f).roundToInt(), (cy + s / 2f).roundToInt())
            icon.setTint(ink.ink)
            icon.draw(canvas)
        }

        val ringR = r + RING_GAP * d + RING_W * d / 2f
        ringRect.set(cx - ringR, cy - ringR, cx + ringR, cy + ringR)
        val start = -90f + textAngle
        if (hold.active && hold.progress > 0f) {
            ring.color = ink.accent
            canvas.drawArc(ringRect, start, hold.progress * 360f, false, ring)
        } else if (ringFade.value > 0.01f) {
            ring.color = ColorUtils.setAlphaComponent(ink.accent, (255 * ringFade.value).roundToInt())
            canvas.drawArc(ringRect, start, 360f, false, ring)
        }
    }

    private fun outside(x: Float, y: Float) =
        x < -slop || x > width + slop || y < -slop || y > height + slop

    @SuppressLint("ClickableViewAccessibility")
    override fun onTouchEvent(event: MotionEvent): Boolean {
        when (event.actionMasked) {
            MotionEvent.ACTION_DOWN -> {
                if (!isEnabled) return false
                parent?.requestDisallowInterceptTouchEvent(true)
                ringFade.snap(0f)
                hold.down(holdToFlip)
                if (hold.holding) {
                    swell.target = 1f
                    swell.settleIn(SWELL_MS)
                }
                frames.start()
                invalidate()
            }
            MotionEvent.ACTION_MOVE -> {
                if (outside(event.x, event.y)) {
                    hold.cancel()
                    swell.target = 0f
                    frames.start()
                }
            }
            MotionEvent.ACTION_UP -> {
                val out = outside(event.x, event.y)
                if (out) {
                    hold.cancel()
                } else {
                    fromTouch = true
                    performClick()
                    fromTouch = false
                    if (hold.up()) completeFlip(fromHold = holdToFlip)
                }
                swell.target = 0f
                frames.start()
                invalidate()
            }
            MotionEvent.ACTION_CANCEL -> {
                hold.cancel()
                swell.target = 0f
                frames.start()
                invalidate()
            }
        }
        return true
    }

    override fun performClick(): Boolean {
        val handled = super.performClick()
        if (!fromTouch) completeFlip(fromHold = false)
        return handled
    }

    override fun onDetachedFromWindow() {
        cancelHold()
        super.onDetachedFromWindow()
    }

    companion object {
        const val BUBBLE = ZoomPill.HEIGHT
        const val SIZE = 54f
        private const val ICON = 22f
        private const val HOLD_GROW = 0.08f
        private const val RING_W = 2.5f
        private const val RING_GAP = 1.5f
        private const val SWELL_MS = 180
        private const val SHRINK_MS = Motion.TONE_DOWN_MS
        private const val FLIP_MS = 320
    }
}
