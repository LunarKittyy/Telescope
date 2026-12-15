package com.telescope

import android.annotation.SuppressLint
import android.content.Context
import android.graphics.Canvas
import android.graphics.Paint
import android.graphics.Rect
import android.graphics.RectF
import android.graphics.drawable.Drawable
import android.view.HapticFeedbackConstants
import android.view.MotionEvent
import android.view.View
import androidx.core.content.ContextCompat
import androidx.core.content.res.ResourcesCompat
import androidx.core.graphics.ColorUtils
import androidx.core.graphics.withRotation
import kotlin.math.ceil
import kotlin.math.roundToInt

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
    val overlayEdge = context.attrColor(R.attr.tsOverlayEdge)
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
    private val boxText = with(ink) { text(9.5f, bold = true).shadowed() }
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

/**
 * A ruler of a control's stops with a violet needle at the value, written above it.
 * Dragging moves the needle by as much as the finger moves, a tick at each stop. Its texts turn in place by [textAngle].
 */
@SuppressLint("ViewConstructor")
internal class RulerView(context: Context, private val ink: Ink) : View(context) {
    var scale: RulerScale? = null
        set(v) { field = v; invalidate() }
    var reversed = false
        set(v) { if (field != v) { field = v; invalidate() } }
    var textAngle = 0f
        set(v) { if (field != v) { field = v; invalidate() } }
    var startLabel: String? = null
    var endLabel: String? = null
    /** Off on a lens that can only hold: the needle shows without moving. A finger still down lets go. */
    var movable = true
        set(v) { field = v; if (!v) letGo() }
    /** On auto the needle follows the camera, drawn quieter until a drag takes over. */
    var following = false
        set(v) { if (field != v) { field = v; invalidate() } }
    var valueText = ""
        set(v) { if (field != v) { field = v; invalidate() } }

    var onPick: (Int) -> Unit = {}
    var onHeld: (Boolean) -> Unit = {}

    private val needle = Spring.settling(180)
    private val frames = Frames(this) { dt -> needle.step(dt); invalidate(); !needle.atRest }
    private var dragging = false
    private var lastX = 0f
    private var picked = -1

    private val tick = with(ink) { stroke(1.5f).shadowed() }
    private val needlePaint = with(ink) { stroke(3f).shadowed() }
    private val valuePaint = with(ink) { text(17f, bold = true).shadowed() }
    private val endPaint = with(ink) { text(11f).shadowed() }

    // Room either side of the ends for the needle and the end labels
    val inset get() = 26 * ink.d

    /** Moves the needle to [value] (a spring unless it's the first placement). Ignored mid-drag. */
    fun show(value: Double, animate: Boolean) {
        val s = scale ?: return
        if (dragging) return
        needle.target = s.position(value)
        if (animate && Motion.on() && isAttachedToWindow) frames.start() else { needle.snap(needle.target); invalidate() }
    }

    private fun xAt(pos: Float): Float {
        val s = scale ?: return width / 2f
        val f = if (s.last == 0) 0.5f else pos / s.last
        val t = if (reversed) 1f - f else f
        return inset + t * (width - 2 * inset)
    }

    private fun spacing(): Float {
        val s = scale ?: return 1f
        return (width - 2 * inset) / maxOf(1, s.last)
    }

    override fun onDraw(canvas: Canvas) {
        val s = scale ?: return
        val d = ink.d
        val tickBottom = TICK_BOTTOM * d
        // Every stop gets a tick unless they'd crowd closer than 6 dp; long ticks mark full stops
        val every = maxOf(1, ceil(6 * d / spacing()).toInt())
        for (i in 0..s.last) {
            val major = i in s.majors
            if (!major && i % every != 0) continue
            val x = xAt(i.toFloat())
            tick.color = if (major) ink.ink else ColorUtils.setAlphaComponent(ink.ink, 150)
            canvas.drawLine(x, tickBottom - (if (major) 20 else 11) * d, x, tickBottom, tick)
        }
        val quiet = following && !dragging
        val nx = xAt(needle.value)
        needlePaint.color = if (quiet) mix(ink.accent, ink.ink2, 0.45f) else ink.accent
        canvas.drawLine(nx, tickBottom - 26 * d, nx, tickBottom + 4 * d, needlePaint)

        // Turned text stands as tall as it was wide: it keeps clear of the ticks by its turned size
        val turn = kotlin.math.abs(kotlin.math.sin(Math.toRadians(textAngle.toDouble()))).toFloat()
        val tickTop = tickBottom - 26 * d
        fun extent(p: Paint, text: String): Float {
            val half = p.measureText(text) / 2f
            return turn * half + (1 - turn) * p.textSize * 0.36f
        }

        // The value rides above the needle, kept inside the ruler
        valuePaint.color = if (quiet) ink.ink else ink.accent
        val half = valuePaint.measureText(valueText) / 2f
        val sideways = turn * valuePaint.textSize * 0.4f + (1 - turn) * half
        val vx = if (width > 2 * sideways) nx.coerceIn(sideways, width - sideways) else width / 2f
        val vy = minOf(VALUE_CY * d, tickTop - 6 * d - extent(valuePaint, valueText))
        canvas.uprightText(valueText, vx, vy, valuePaint, textAngle)

        // End labels sit under the ends upright; turned, they move above the ticks beside the value, giving way to it
        fun drawEnd(text: String, x: Float) {
            val below = tickBottom + 8 * d + extent(endPaint, text)
            val above = tickTop - 6 * d - extent(endPaint, text)
            val y = below + (above - below) * turn
            val clear = kotlin.math.abs(x - vx) - (sideways + endPaint.textSize)
            val fade = if (turn > 0f) (clear / (12 * d)).coerceIn(0f, 1f) else 1f
            endPaint.color = ColorUtils.setAlphaComponent(ink.ink2, (255 * (1f - turn * (1f - fade))).roundToInt())
            canvas.uprightText(text, x, y, endPaint, textAngle)
        }
        startLabel?.let { drawEnd(it, xAt(0f)) }
        endLabel?.let { drawEnd(it, xAt(s.last.toFloat())) }
    }

    /** The finger is done with the ruler, however it got there (lifted, or the ruler closed or stopped moving under it). */
    fun letGo() {
        if (!dragging) return
        dragging = false
        // Settle onto the stop that was sent
        needle.target = picked.toFloat()
        if (Motion.on() && isAttachedToWindow) frames.start() else needle.snap(needle.target)
        onHeld(false)
        invalidate()
    }

    override fun onDetachedFromWindow() {
        letGo()
        super.onDetachedFromWindow()
    }

    @SuppressLint("ClickableViewAccessibility")
    override fun onTouchEvent(event: MotionEvent): Boolean {
        val s = scale
        if (s == null || !movable || !isEnabled) {
            // The ruler stopped moving under a finger that is down: its lift never reaches here
            letGo()
            return false
        }
        when (event.actionMasked) {
            MotionEvent.ACTION_DOWN -> {
                dragging = true
                lastX = event.x
                picked = needle.value.roundToInt()
                needle.snap(needle.value)
                parent?.requestDisallowInterceptTouchEvent(true)
                onHeld(true)
                invalidate()
            }
            MotionEvent.ACTION_MOVE -> {
                val dx = event.x - lastX
                lastX = event.x
                val move = dx / spacing() * if (reversed) -1f else 1f
                needle.snap((needle.value + move).coerceIn(0f, s.last.toFloat()))
                val at = needle.value.roundToInt()
                if (at != picked) {
                    picked = at
                    performHapticFeedback(HapticFeedbackConstants.CLOCK_TICK)
                    onPick(at)
                }
                invalidate()
            }
            MotionEvent.ACTION_UP, MotionEvent.ACTION_CANCEL -> letGo()
        }
        return true
    }

    companion object {
        const val VALUE_CY = 14f
        const val TICK_BOTTOM = 52f
        /** The middle of the long ticks: the A button and zoom pill line up with it. */
        const val TICKS_CY = 42f
        const val HEIGHT = 80f
    }
}

internal fun Context.lineIcon(id: Int): Drawable = ContextCompat.getDrawable(this, id)!!.mutate()
