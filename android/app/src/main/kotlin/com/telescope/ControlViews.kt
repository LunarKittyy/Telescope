package com.telescope

import android.annotation.SuppressLint
import android.content.Context
import android.graphics.Canvas
import android.graphics.Paint
import android.graphics.Rect
import android.graphics.RectF
import android.graphics.drawable.Drawable
import android.os.SystemClock
import android.view.HapticFeedbackConstants
import android.view.MotionEvent
import android.view.VelocityTracker
import android.view.View
import android.view.ViewConfiguration
import androidx.core.content.ContextCompat
import androidx.core.content.res.ResourcesCompat
import androidx.core.graphics.ColorUtils
import androidx.core.graphics.withRotation
import kotlin.math.abs
import kotlin.math.ceil
import kotlin.math.exp
import kotlin.math.floor
import kotlin.math.hypot
import kotlin.math.roundToInt
import kotlin.math.sign
import kotlin.math.sin

// The pieces of Preview's camera controls, drawn by hand so text and icons can turn in place when the phone does

/** Paints in the look's colours with Plex; text sits on its cap height so it never rides high. */
internal class Ink(context: Context) {
    val d = context.resources.displayMetrics.density
    @Suppress("DEPRECATION")
    val sp = context.resources.displayMetrics.scaledDensity
    val ink = context.attrColor(R.attr.tsInk)
    val ink2 = context.attrColor(R.attr.tsInk2)
    val dis = context.attrColor(R.attr.tsDis)
    val accent = context.attrColor(R.attr.tsAccent)
    val overlay = context.attrColor(R.attr.tsOverlay)
    val card = context.attrColor(R.attr.tsCard)
    val scrim = context.attrColor(R.attr.tsScrim)
    val popOutline = context.attrColor(R.attr.tsPopOutline)
    val popOutlineW = context.attrPx(R.attr.tsPopOutlineW).toFloat()
    val medium = ResourcesCompat.getFont(context, R.font.ibm_plex_sans_medium)
    val semibold = ResourcesCompat.getFont(context, R.font.ibm_plex_sans_semibold)

    fun text(sizeSp: Float, bold: Boolean = false) = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        textSize = sizeSp * sp
        typeface = if (bold) semibold else medium
        textAlign = Paint.Align.CENTER
    }

    fun stroke(widthDp: Float) = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        style = Paint.Style.STROKE
        strokeWidth = widthDp * d
        strokeCap = Paint.Cap.ROUND
    }

    fun fill() = Paint(Paint.ANTI_ALIAS_FLAG)

    /** A soft dark halo, so white marks hold up over a bright picture. */
    fun Paint.shadowed(): Paint = apply { setShadowLayer(2.5f * d, 0f, 0.5f * d, 0x8C000000.toInt()) }
}

private val capBounds = Rect()

// Draws [text] centred on x with its capitals centred on cy, turned [angle] degrees about that centre
internal fun Canvas.uprightText(text: String, x: Float, cy: Float, paint: Paint, angle: Float = 0f) {
    paint.getTextBounds("H", 0, 1, capBounds)
    val baseline = cy + capBounds.height() / 2f
    if (angle == 0f) { drawText(text, x, baseline, paint); return }
    withRotation(angle, x, cy) { drawText(text, x, baseline, paint) }
}

internal fun mix(a: Int, b: Int, t: Float) = ColorUtils.blendARGB(a, b, t.coerceIn(0f, 1f))

/** One control in the row: a line icon (or boxed letters) over its value. Violet while its ruler is open. */
@SuppressLint("ViewConstructor")
internal class ControlCell(context: Context, private val ink: Ink, private val icon: Drawable?, private val boxed: String?) : View(context) {
    var value = ""
        set(v) { if (field != v) { field = v; invalidate() } }

    private val tone = Spring.settling(Motion.TONE_UP_MS)
    private val frames = Frames(this) { dt -> tone.step(dt); invalidate(); !tone.atRest }
    private val valuePaint = with(ink) { text(12f).shadowed() }
    private val boxPaint = with(ink) { stroke(2.1f).shadowed() }
    // Part of an icon, so it stays in its box however big the phone's text is
    private val boxText = with(ink) { text(9.5f, bold = true).shadowed().apply { textSize = 9.5f * d } }
    private val box = RectF()

    var open = false
        set(v) {
            if (field == v) return
            field = v
            tone.target = if (v) 1f else 0f
            tone.settleIn(if (v) Motion.TONE_UP_MS else Motion.TONE_DOWN_MS)
            if (Motion.on() && isAttachedToWindow) frames.start() else { tone.snap(tone.target); invalidate() }
        }

    init {
        isClickable = true
        isFocusable = true
        speaksAsButton { open }
    }

    override fun onDraw(canvas: Canvas) {
        val colour = mix(ink.ink, ink.accent, tone.value)
        val cx = width / 2f
        val iconCy = height / 2f - 9 * ink.d
        if (icon != null) {
            val s = (24 * ink.d).roundToInt()
            val l = (cx - s / 2f).roundToInt()
            val t = (iconCy - s / 2f).roundToInt()
            icon.setBounds(l, t, l + s, t + s)
            icon.setTint(colour)
            icon.draw(canvas)
        } else if (boxed != null) {
            // Letters in a box as tall as the line icons' frames, the box hugging the letters
            val h = 14 * ink.d
            val w = maxOf(h + 2 * ink.d, boxText.measureText(boxed) + 9 * ink.d)
            box.set(cx - w / 2f, iconCy - h / 2f, cx + w / 2f, iconCy + h / 2f)
            boxPaint.color = colour
            canvas.drawRoundRect(box, 2.5f * ink.d, 2.5f * ink.d, boxPaint)
            boxText.color = colour
            canvas.uprightText(boxed, cx, iconCy, boxText)
        }
        valuePaint.color = colour
        canvas.uprightText(value, cx, height / 2f + 15 * ink.d, valuePaint)
    }
}

/** The A beside a ruler: violet while the control is on auto. Its label says what off means: Manual, or Hold on a lens that can't. */
@SuppressLint("ViewConstructor")
internal class AutoButton(context: Context, private val ink: Ink) : View(context) {
    var label = ""
        set(v) { if (field != v) { field = v; invalidate() } }

    private val tone = Spring.settling(Motion.TONE_UP_MS)
    private val frames = Frames(this) { dt -> tone.step(dt); invalidate(); !tone.atRest }
    private val ring = with(ink) { stroke(2f).shadowed() }
    private val letter = with(ink) { text(15f, bold = true).shadowed() }
    private val labelPaint = with(ink) { text(11f).shadowed() }
    private val autoLetter = context.getString(R.string.preview_auto_letter)

    var on = false
        set(v) {
            if (field == v) return
            field = v
            tone.target = if (v) 1f else 0f
            tone.settleIn(if (v) Motion.TONE_UP_MS else Motion.TONE_DOWN_MS)
            if (Motion.on() && isAttachedToWindow) frames.start() else { tone.snap(tone.target); invalidate() }
        }

    init {
        isClickable = true
        isFocusable = true
        speaksAsButton { on }
    }

    override fun onDraw(canvas: Canvas) {
        val colour = mix(ink.ink, ink.accent, tone.value)
        val cx = width / 2f
        val cy = CIRCLE_CY * ink.d
        ring.color = colour
        canvas.drawCircle(cx, cy, 15 * ink.d, ring)
        letter.color = colour
        canvas.uprightText(autoLetter, cx, cy, letter)
        labelPaint.color = mix(ink.ink2, ink.accent, tone.value)
        canvas.uprightText(label, cx, cy + 27 * ink.d, labelPaint)
    }

    companion object {
        // The circle's centre from the top: the parent lines it up with the ruler's ticks
        const val CIRCLE_CY = 22f
        const val HEIGHT = 62f
    }
}

// Two-way stacked switch beside A on the WB ruler ("K" and "Tint"), in the same stroked style as AutoButton.
@SuppressLint("ViewConstructor")
internal class WbSwitch(
    context: Context,
    private val ink: Ink,
    private val first: String,
    private val second: String,
) : View(context) {
    var selected = 0
        private set
    var onSelect: (Int) -> Unit = {}

    private val slide = Spring.settling(Motion.TONE_UP_MS)
    private val frames = Frames(this) { dt -> slide.step(dt); invalidate(); !slide.atRest }
    private val framePaint = with(ink) { stroke(1.5f).shadowed() }
    private val pickPaint = with(ink) { stroke(2f).shadowed() }
    private val labelPaint = with(ink) { text(LABEL_SP, bold = true).shadowed() }
    private val box = RectF()
    private val slop = ViewConfiguration.get(context).scaledTouchSlop
    private var fromTouch = false

    init {
        isClickable = true
        isFocusable = true
        speaksAsButton()
        updateDescription()
    }

    fun select(index: Int, animate: Boolean) {
        val next = index.coerceIn(0, 1)
        if (next == selected && slide.target == next.toFloat()) return
        selected = next
        updateDescription()
        slide.target = next.toFloat()
        if (animate && Motion.on() && isAttachedToWindow) frames.start() else { slide.snap(slide.target); invalidate() }
    }

    fun wantedWidth(maxWidth: Int): Int {
        val widest = maxOf(labelPaint.measureText(first), labelPaint.measureText(second))
        return minOf(maxWidth, maxOf((MIN_WIDTH * ink.d).roundToInt(), (widest + 16 * ink.d).roundToInt()))
    }

    private fun updateDescription() {
        contentDescription = if (selected == 0) first else second
    }

    private fun choose(pick: Int) {
        if (pick == selected) return
        select(pick, animate = true)
        performHapticFeedback(HapticFeedbackConstants.CLOCK_TICK)
        announceForAccessibility(context.getString(R.string.choice_selected, if (pick == 0) first else second))
        onSelect(pick)
    }

    private fun drawLabel(canvas: Canvas, text: String, cy: Float, active: Float) {
        val base = LABEL_SP * ink.sp
        val avail = width - 10 * ink.d
        labelPaint.textSize = base
        val measured = labelPaint.measureText(text)
        if (measured > avail && avail > 0f) labelPaint.textSize = base * avail / measured
        labelPaint.color = mix(ink.ink2, ink.accent, active)
        canvas.uprightText(text, width / 2f, cy, labelPaint)
        labelPaint.textSize = base
    }

    override fun onDraw(canvas: Canvas) {
        val d = ink.d
        val inset = 2 * d
        val w = width.toFloat()
        val h = height.toFloat()
        val halfH = (h - 2 * inset) / 2f
        val r = 8 * d
        box.set(inset, inset, w - inset, h - inset)
        framePaint.color = ColorUtils.setAlphaComponent(ink.ink2, 160)
        canvas.drawRoundRect(box, r, r, framePaint)

        val pickTop = inset + slide.value * halfH
        box.set(inset, pickTop, w - inset, pickTop + halfH)
        pickPaint.color = ink.accent
        canvas.drawRoundRect(box, r, r, pickPaint)

        val t = slide.value.coerceIn(0f, 1f)
        drawLabel(canvas, first, inset + halfH / 2f, 1f - t)
        drawLabel(canvas, second, inset + halfH * 1.5f, t)
    }

    private fun outside(x: Float, y: Float) =
        x < -slop || x > width + slop || y < -slop || y > height + slop

    @SuppressLint("ClickableViewAccessibility")
    override fun onTouchEvent(event: MotionEvent): Boolean {
        if (!isEnabled) return false
        when (event.actionMasked) {
            MotionEvent.ACTION_DOWN -> parent?.requestDisallowInterceptTouchEvent(true)
            MotionEvent.ACTION_UP -> if (!outside(event.x, event.y)) {
                val pick = if (event.y < height / 2f) 0 else 1
                fromTouch = true
                performClick()
                fromTouch = false
                choose(pick)
            }
        }
        return true
    }

    override fun performClick(): Boolean {
        val handled = super.performClick()
        if (!fromTouch && isEnabled) choose(1 - selected)
        return handled
    }

    companion object {
        const val HEIGHT = 52f
        private const val MIN_WIDTH = 52f
        private const val LABEL_SP = 11.5f
    }
}

/**
 * A control's stops as a dial, the way the desktop's dial works: a fixed violet mark at the centre with the value
 * written big over it, and a strip of ticks (one per stop, full stops taller and named) that slides under the mark
 * as the finger drags it. A fling carries on and settles on a tick. Its texts turn in place by [textAngle].
 */
@SuppressLint("ViewConstructor")
internal class RulerView(context: Context, private val ink: Ink) : View(context) {
    var scale: RulerScale? = null
        set(v) { if (field !== v) { stopGlide(); doubleTap.clear() }; field = v; invalidate() }
    var reversed = false
        set(v) { if (field != v) { field = v; invalidate() } }
    var textAngle = 0f
        set(v) { if (field != v) { field = v; invalidate() } }
    /** Names the last stop instead of its value ("Near" on focus). */
    var endLabel: String? = null
        set(v) { if (field != v) { field = v; invalidate() } }
    // Fixed labels at the low and high ends of the dial ("G" and "M" on tint).
    var edgeStartLabel: String? = null
        set(v) { if (field != v) { field = v; invalidate() } }
    var edgeEndLabel: String? = null
        set(v) { if (field != v) { field = v; invalidate() } }
    // Value a double tap glides back to (0 on EV and tint, null on dials with no neutral stop).
    var resetValue: Double? = null
        set(v) { if (field != v) { doubleTap.clear(); field = v } }
    /** Off on a lens that can only hold: the strip shows without moving. A finger still down lets go. */
    var movable = true
        set(v) { field = v; if (!v) letGo() }
    /** On auto the strip follows the camera and the mark is quieter until a drag takes over. */
    var following = false
        set(v) { if (field != v) { field = v; invalidate() } }
    var valueText = ""
        set(v) { if (field != v) { field = v; invalidate() } }

    var onPick: (Int) -> Unit = {}
    var onHeld: (Boolean) -> Unit = {}

    // The strip's place in stops: the stop under the mark, fractional while it moves
    private val strip = Spring.settling(SLIDE_MS)
    // 1 when the readout is at its full size, 0 while the dial moves
    private val settled = Spring.settling(SWELL_MS, start = 1f)
    private val glide = DialGlide()
    private var recentUntil = 0L
    private val frames = Frames(this) { dt -> frame(dt) }

    private var dragging = false
    private var downX = 0f
    private var downPos = 0f
    private var moved = false
    private var picked = -1
    private var velocity: VelocityTracker? = null
    private val slop = ViewConfiguration.get(context).scaledTouchSlop
    private val doubleTap = DialDoubleTap(
        ViewConfiguration.getDoubleTapTimeout().toLong(),
        ViewConfiguration.get(context).scaledDoubleTapSlop.toFloat(),
    )

    private val tick = with(ink) { stroke(1.5f).shadowed() }
    private val markPaint = with(ink) { stroke(3f).shadowed() }
    private val valuePaint = with(ink) { text(BIG_SP, bold = true).shadowed() }
    private val namePaint = with(ink) { text(11f).shadowed() }
    private val endPaint = with(ink) { text(11f, bold = true).shadowed() }

    // Room either side of the cells the dial lines up with
    val inset get() = 26 * ink.d
    private val pitch get() = TICK_PITCH * ink.d
    private val sign get() = if (reversed) -1f else 1f

    init { speaksAsSlider({ valueText }, { isEnabled && movable && scale != null }, ::step) }

    // One stop up or down without a finger, giving the stop's name
    private fun step(by: Int): CharSequence? {
        val s = scale ?: return null
        stopGlide()
        val to = (strip.target.roundToInt() + by).coerceIn(0, s.last)
        strip.target = to.toFloat()
        picked = -1
        pickAt(to.toFloat())
        if (Motion.on() && isAttachedToWindow) frames.start() else { strip.snap(strip.target); invalidate() }
        return nameAt(s, to)
    }

    /** Slides the strip to [value] (at once on the first placement). Ignored while a finger or a fling moves it. */
    fun show(value: Double, animate: Boolean) {
        val s = scale ?: return
        if (dragging || glide.active) return
        strip.target = s.position(value)
        if (animate && Motion.on() && isAttachedToWindow) frames.start() else { strip.snap(strip.target); invalidate() }
    }

    private fun moving() = dragging || glide.active || SystemClock.uptimeMillis() < recentUntil

    private fun frame(dt: Float): Boolean {
        val s = scale
        if (glide.active && s != null) {
            strip.snap(glide.step(dt))
            pickAt(strip.value)
            if (!glide.active) recentUntil = SystemClock.uptimeMillis() + RECENT_MS
        } else {
            strip.step(dt)
        }
        settled.target = if (moving()) 0f else 1f
        settled.settleIn(if (settled.target > settled.value) SWELL_MS else SHRINK_MS)
        settled.step(dt)
        invalidate()
        return glide.active || dragging || !strip.atRest || !settled.atRest || SystemClock.uptimeMillis() < recentUntil
    }

    // Says each stop the mark passes, with a tick under the finger
    private fun pickAt(pos: Float) {
        val s = scale ?: return
        val at = pos.roundToInt().coerceIn(0, s.last)
        if (at != picked) {
            picked = at
            performHapticFeedback(HapticFeedbackConstants.CLOCK_TICK)
            onPick(at)
        }
    }

    private fun nameAt(s: RulerScale, i: Int): String =
        if (i == s.last && endLabel != null) endLabel!! else s.format(s.stops[i])

    override fun onDraw(canvas: Canvas) {
        val s = scale ?: return
        val d = ink.d
        val mid = width / 2f
        val half = width / 2f
        val pos = strip.value
        val tickBottom = TICK_BOTTOM * d
        val tickTop = tickBottom - MAJOR * d
        val hasEdgeLabels = edgeStartLabel != null || edgeEndLabel != null
        val fadeHalf = if (hasEdgeLabels) maxOf(1f, half - EDGE_LABEL_MARGIN * d) else half
        // Ticks and names fade toward the ends of the dial
        fun near(x: Float) = ((fadeHalf - abs(x - mid)) / (fadeHalf * 0.45f)).coerceIn(0f, 1f)
        fun xOf(i: Int) = mid + (i - pos) * pitch * sign

        val first = maxOf(0, floor(pos - half / pitch).toInt() - 1)
        val lastShown = minOf(s.last, ceil(pos + half / pitch).toInt() + 1)
        for (i in first..lastShown) {
            val x = xOf(i)
            val major = i in s.majors
            val a = near(x) * if (major) 0.95f else 0.55f
            if (a <= 0f) continue
            tick.color = ColorUtils.setAlphaComponent(ink.ink, (255 * a).roundToInt())
            canvas.drawLine(x, tickBottom - (if (major) MAJOR else MINOR) * d, x, tickBottom, tick)
        }

        // Turned text stands as tall as it was wide: its size along the strip and across it swap as it turns
        val turn = abs(sin(Math.toRadians(textAngle.toDouble()))).toFloat()
        fun along(p: Paint, text: String) = (1 - turn) * p.measureText(text) / 2f + turn * p.textSize * 0.36f
        fun across(p: Paint, text: String) = turn * p.measureText(text) / 2f + (1 - turn) * p.textSize * 0.36f

        // The readout: the stop under the mark while it moves, the camera's own reading once it rests
        val grown = (SMALL_SP + (BIG_SP - SMALL_SP) * settled.value) / BIG_SP
        val shown = if (moving()) nameAt(s, pos.roundToInt().coerceIn(0, s.last)) else valueText
        valuePaint.textSize = BIG_SP * ink.sp * grown
        valuePaint.color = ink.ink
        val readHalf = along(valuePaint, shown)
        // Upright on one line with the names; turned, each sits just above the ticks (the readout above the mark) by its own height
        val line = VALUE_CY * d
        val vy = minOf(line, tickBottom - (MARK + 5) * d - across(valuePaint, shown))
        canvas.uprightText(shown, mid, vy, valuePaint, textAngle)

        // The names of the full stops slide with their ticks and fade out before they reach the readout; long names that
        // would touch their neighbours are given to every second or third full stop instead
        val majors = s.majors.sorted()
        val gap = majors.zipWithNext { a, b -> b - a }.minOrNull()?.times(pitch) ?: Float.MAX_VALUE
        val widest = majors.maxOfOrNull { 2 * along(namePaint, nameAt(s, it)) } ?: 0f
        val stride = maxOf(1, ceil((widest + 8 * d) / gap).toInt())
        majors.forEachIndexed { n, i ->
            if (i < first || i > lastShown || n % stride != 0) return@forEachIndexed
            val x = xOf(i)
            val name = nameAt(s, i)
            val inner = readHalf + along(namePaint, name) + 2 * d
            val clear = ((abs(x - mid) - inner) / (6 * d)).coerceIn(0f, 1f)
            val a = near(x) * clear * 0.75f
            if (a <= 0f) return@forEachIndexed
            namePaint.color = ColorUtils.setAlphaComponent(ink.ink, (255 * a).roundToInt())
            val ny = minOf(line, tickTop - 6 * d - across(namePaint, name))
            canvas.uprightText(name, x, ny, namePaint, textAngle)
        }

        // The mark the stop under it is read against
        val quiet = following && !dragging
        markPaint.color = if (quiet) mix(ink.accent, ink.ink2, 0.45f) else ink.accent
        canvas.drawLine(mid, tickBottom - MARK * d, mid, tickBottom + 4 * d, markPaint)

        if (hasEdgeLabels) {
            val startEdgeX = if (reversed) width - EDGE_LABEL_X * d else EDGE_LABEL_X * d
            val endEdgeX = if (reversed) EDGE_LABEL_X * d else width - EDGE_LABEL_X * d
            endPaint.color = ink.ink2
            edgeStartLabel?.let { canvas.uprightText(it, startEdgeX, TICKS_CY * d, endPaint, textAngle) }
            edgeEndLabel?.let { canvas.uprightText(it, endEdgeX, TICKS_CY * d, endPaint, textAngle) }
        }
    }

    // A fling in flight stops where it is: its stops belong to the scale it started on
    private fun stopGlide() {
        if (!glide.active) return
        glide.cancel()
        strip.snap(strip.value)
    }

    /** The finger is done with the dial, however it got there (lifted, or the dial closed or stopped moving under it); a fling stops. */
    fun letGo() {
        velocity?.recycle()
        velocity = null
        doubleTap.clear()
        if (!dragging) { stopGlide(); return }
        dragging = false
        glideTo(picked.toFloat(), 0f)
        onHeld(false)
    }

    // Carries the strip from where it is to the stop [to], leaving at [speed] stops a second
    private fun glideTo(to: Float, speed: Float) {
        val from = strip.value
        if (!Motion.on() || !isAttachedToWindow || abs(to - from) < 0.002f) {
            strip.snap(to)
            pickAt(to)
            recentUntil = SystemClock.uptimeMillis() + RECENT_MS
            if (isAttachedToWindow) frames.start()
            invalidate()
            return
        }
        glide.start(from, to, speed)
        frames.start()
    }

    override fun onDetachedFromWindow() {
        letGo()
        super.onDetachedFromWindow()
    }

    @SuppressLint("ClickableViewAccessibility")
    override fun onTouchEvent(event: MotionEvent): Boolean = routeTouch(isEnabled, movable, scale) { s ->
        if (event.actionMasked != MotionEvent.ACTION_DOWN && !dragging) return@routeTouch
        when (event.actionMasked) {
            MotionEvent.ACTION_DOWN -> {
                // A finger on a dial still gliding catches it where it is
                glide.cancel()
                dragging = true
                moved = false
                downX = event.x
                downPos = strip.value
                strip.snap(strip.value)
                picked = strip.value.roundToInt()
                velocity = VelocityTracker.obtain().also { it.addMovement(event) }
                parent?.requestDisallowInterceptTouchEvent(true)
                onHeld(true)
                frames.start()
            }
            MotionEvent.ACTION_MOVE -> {
                velocity?.addMovement(event)
                if (!moved && abs(event.x - downX) > slop) { moved = true; doubleTap.clear() }
                if (moved) {
                    strip.snap((downPos - (event.x - downX) / (pitch * sign)).coerceIn(0f, s.last.toFloat()))
                    pickAt(strip.value)
                    invalidate()
                }
            }
            MotionEvent.ACTION_UP -> {
                val v = velocity
                v?.addMovement(event)
                v?.computeCurrentVelocity(1000)
                val speed = -(v?.xVelocity ?: 0f) / (pitch * sign)
                velocity?.recycle()
                velocity = null
                dragging = false
                onHeld(false)
                if (!moved) {
                    val reset = doubleTap.resetStop(event.x, event.y, event.eventTime, s, resetValue)
                    if (reset != null) {
                        // Force sending neutral even if the starting value rounded to that stop.
                        if (picked == reset) picked = -1
                        glideTo(reset.toFloat(), 0f)
                    } else {
                        // A tap beside the mark picks the stop that was tapped
                        val to = (downPos + (event.x - width / 2f) / (pitch * sign)).roundToInt().coerceIn(0, s.last)
                        glideTo(to.toFloat(), 0f)
                    }
                } else {
                    glideTo(DialFling.target(strip.value, speed, s.last).toFloat(), speed)
                }
            }
            MotionEvent.ACTION_CANCEL -> letGo()
        }
    }

    companion object {
        // A hold-only ruler still owns the gesture. A closing ruler gives way to the zoom pill.
        internal inline fun routeTouch(open: Boolean, movable: Boolean, scale: RulerScale?, turn: (RulerScale) -> Unit): Boolean {
            if (!open) return false
            if (movable && scale != null) turn(scale)
            return true
        }

        const val VALUE_CY = 14f
        const val TICK_BOTTOM = 52f
        /** The middle of the long ticks: the A button and zoom pill line up with it. */
        const val TICKS_CY = 42f
        const val HEIGHT = 80f
        private const val MAJOR = 20f
        private const val MINOR = 10f
        private const val MARK = 26f
        // Every stop gets a tick this far apart, so thin and thick ticks keep one rhythm
        const val TICK_PITCH = 11f
        private const val BIG_SP = 20f
        private const val SMALL_SP = 15f
        private const val SLIDE_MS = 200
        private const val SWELL_MS = 260
        private const val SHRINK_MS = 120
        private const val RECENT_MS = 200L
        private const val EDGE_LABEL_X = 8f
        private const val EDGE_LABEL_MARGIN = 16f
    }
}

// Recognises a double tap on a dial with a neutral value and returns its reset stop index.
internal class DialDoubleTap(
    private val timeoutMs: Long,
    private val maxDistancePx: Float,
) {
    private var lastUpMs = Long.MIN_VALUE / 2
    private var lastX = 0f
    private var lastY = 0f

    fun resetStop(x: Float, y: Float, nowMs: Long, scale: RulerScale, resetValue: Double?): Int? {
        if (resetValue == null) {
            clear()
            return null
        }
        val hit = nowMs - lastUpMs <= timeoutMs && hypot(x - lastX, y - lastY) <= maxDistancePx
        if (hit) {
            clear()
            return scale.position(resetValue).roundToInt().coerceIn(0, scale.last)
        }
        lastUpMs = nowMs
        lastX = x
        lastY = y
        return null
    }

    fun clear() {
        lastUpMs = Long.MIN_VALUE / 2
    }
}

/** A fling in flight: carries the strip from one place to a stop, slowing down, until it arrives or is cancelled. */
internal class DialGlide {
    var active = false
        private set
    private var from = 0f
    private var end = 0f
    private var tau = 0f
    private var time = 0f

    /** Leaves [from] for the stop [to] at [speed] stops a second. */
    fun start(from: Float, to: Float, speed: Float) {
        this.from = from
        end = to
        time = 0f
        tau = DialFling.tau(to - from, speed)
        active = true
    }

    /** The strip's place [dt] seconds on; arriving ends the fling. */
    fun step(dt: Float): Float {
        time += dt
        val p = end - (end - from) * exp(-time / tau)
        if (abs(end - p) >= 0.002f) return p
        active = false
        return end
    }

    /** Whoever moves the strip next (a finger, another scale) takes over from where it is. */
    fun cancel() {
        active = false
    }
}

/** Where a flung dial comes to rest: always on a stop. */
internal object DialFling {
    // How long a fling carries on, as the time constant of its slowing down
    private const val CARRY_S = 0.28f

    /** The stop a dial at [pos] leaving at [speed] stops a second settles on, inside 0..[last]. */
    fun target(pos: Float, speed: Float, last: Int): Int =
        (pos + speed * CARRY_S).roundToInt().coerceIn(0, last)

    /** The time constant that takes it [distance] stops while leaving at [speed]: a slow let-go just settles. */
    fun tau(distance: Float, speed: Float): Float {
        if (distance == 0f || speed == 0f || sign(distance) != sign(speed)) return SETTLE_S
        return (distance / speed).coerceIn(SETTLE_S, 0.6f)
    }

    private const val SETTLE_S = 0.06f
}

internal fun Context.lineIcon(id: Int): Drawable = ContextCompat.getDrawable(this, id)!!.mutate()
