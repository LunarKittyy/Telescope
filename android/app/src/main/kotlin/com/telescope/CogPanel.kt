package com.telescope

import android.annotation.SuppressLint
import android.content.Context
import android.graphics.Canvas
import android.graphics.Path
import android.graphics.RectF
import android.text.TextUtils
import android.util.TypedValue
import android.view.Gravity
import android.view.MotionEvent
import android.view.View
import android.view.ViewGroup
import android.widget.FrameLayout
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.TextView
import androidx.core.graphics.withRotation
import kotlin.math.roundToInt

/**
 * The cog and the settings it opens. The cog's round button grows into the panel from its corner: size and
 * corners stretch, the cog turns a little as it fades, the rows fade in once it's mostly open. Closing runs the
 * same way back. A change of mind halfway turns back from where it is.
 */
@SuppressLint("ViewConstructor")
internal class CogPanel(
    context: Context,
    private val ink: Ink,
    private val options: PreviewOptions,
    private val streaming: Boolean,
    private val aspectLabels: List<String>,
    private val aspectPick: () -> Int,
    private val onAspect: (Int) -> Unit,
    private val onClosePreview: () -> Unit,
) : FrameLayout(context) {

    private val d = ink.d
    private val cog = context.lineIcon(R.drawable.ic_cog)
    private val progress = Spring.settling(OPEN_MS)
    private val frames = Frames(this) { dt ->
        progress.step(dt)
        applyProgress()
        !progress.atRest
    }
    private val surface = RectF()
    private val clip = Path()
    private val fill = ink.fill()
    private val edge = ink.stroke(1f).apply { strokeWidth = ink.popOutlineW }
    private val rows: LinearLayout
    private val scroller: ScrollView

    /** Grows from its own top right corner when true. Only changes while closed. */
    var fromEnd = true
        set(v) { if (field != v) { field = v; invalidate() } }

    /** The most height the parent can give it, before the rows tighten and then scroll. */
    var maxHeight = Int.MAX_VALUE

    // Turned sideways the panel's height runs along the screen's width: rows tighten so Close preview still shows
    private var compact = false
    private val rowViews = mutableListOf<Pair<View, Int>>()

    val isOpen get() = progress.target == 1f
    var onOpenChanged: (Boolean) -> Unit = {}

    init {
        setWillNotDraw(false)
        clipChildren = true
        contentDescription = context.getString(R.string.preview_settings)
        rows = LinearLayout(context).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(px(16), px(10), px(16), px(16))
        }
        scroller = ScrollView(context).apply {
            isVerticalScrollBarEnabled = false
            overScrollMode = View.OVER_SCROLL_NEVER
            addView(rows)
        }
        addView(scroller, LayoutParams(LayoutParams.MATCH_PARENT, LayoutParams.WRAP_CONTENT))
        buildRows()
        applyProgress()
    }

    private fun px(dp: Int) = (dp * d).roundToInt()

    private fun buildRows() {
        fun toggle(icon: Int, text: Int, which: PreviewOptions.Toggle) {
            val row = LookSwitch(context).apply {
                setText(text)
                setTextSize(TypedValue.COMPLEX_UNIT_SP, 14f)
                setTextColor(ink.ink)
                typeface = ink.medium
                includeFontPadding = false
                isChecked = options.isOn(which)
                compoundDrawablePadding = px(12)
                val glyph = context.lineIcon(icon).apply { setTint(ink.ink2); setBounds(0, 0, px(20), px(20)) }
                setCompoundDrawablesRelative(glyph, null, null, null)
                setOnCheckedChangeListener { _, on -> options.set(which, on) }
            }
            rows.addView(row, LinearLayout.LayoutParams(LinearLayout.LayoutParams.MATCH_PARENT, px(48)))
            rowViews += row to 48
        }
        fun choice(text: Int, labels: List<String>, pick: Int, onPick: (Int) -> Unit) {
            val row = LinearLayout(context).apply {
                orientation = LinearLayout.HORIZONTAL
                gravity = Gravity.CENTER_VERTICAL
            }
            row.addView(TextView(context).apply {
                setText(text)
                setTextSize(TypedValue.COMPLEX_UNIT_SP, 14f)
                setTextColor(ink.ink)
                typeface = ink.medium
                includeFontPadding = false
                maxLines = 1
                ellipsize = TextUtils.TruncateAt.END
                // The label lines up with the switch rows' text, past where their icons sit
                setPaddingRelative(px(32), 0, px(8), 0)
            }, LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f))
            row.addView(LookSegmented(context).apply {
                setChoices(labels, pick)
                this.onPicked = onPick
            }, LinearLayout.LayoutParams(px(132), ViewGroup.LayoutParams.WRAP_CONTENT))
            rows.addView(row, LinearLayout.LayoutParams(LinearLayout.LayoutParams.MATCH_PARENT, px(52)))
        }

        toggle(R.drawable.ic_peaking, R.string.preview_peaking, PreviewOptions.Toggle.PEAKING)
        if (streaming) toggle(R.drawable.ic_magnify, R.string.preview_magnify, PreviewOptions.Toggle.MAGNIFY)
        toggle(R.drawable.ic_guides, R.string.preview_guides, PreviewOptions.Toggle.GUIDES)
        toggle(R.drawable.ic_level, R.string.preview_level, PreviewOptions.Toggle.LEVEL)
        toggle(R.drawable.ic_zebra, R.string.preview_zebras, PreviewOptions.Toggle.ZEBRAS)
        if (streaming) {
            choice(R.string.preview_hand, listOf(context.getString(R.string.preview_hand_left), context.getString(R.string.preview_hand_right)),
                if (options.hand == PreviewOptions.Hand.LEFT) 0 else 1) { options.hand = if (it == 0) PreviewOptions.Hand.LEFT else PreviewOptions.Hand.RIGHT }
            choice(R.string.preview_picture, listOf(context.getString(R.string.preview_fit), context.getString(R.string.preview_fill)),
                if (options.fill) 1 else 0) { options.fill = it == 1 }
        } else {
            // Without a stream the picture keeps its old shape choice, now here instead of on the picture
            choice(R.string.preview_picture, aspectLabels, aspectPick(), onAspect)
        }
        rows.addView(LookButton(context).apply {
            setText(R.string.close_preview)
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 14f)
            includeFontPadding = false
            insetTop = 0
            insetBottom = 0
            minHeight = px(48)
            cornerRadius = px(8)
            setOnClickListener { onClosePreview() }
        }, LinearLayout.LayoutParams(LinearLayout.LayoutParams.MATCH_PARENT, px(48)).apply { topMargin = px(10) })
    }

    private fun tighten(on: Boolean) {
        if (compact == on) return
        compact = on
        // Toggles go from 48 to 40 dp, still a full row wide to hit; the choices keep their size
        rowViews.forEach { (v, tall) -> v.layoutParams.height = px(if (on) tall - 8 else tall) }
        if (on) rows.setPadding(px(16), px(4), px(16), px(10)) else rows.setPadding(px(16), px(10), px(16), px(16))
    }

    override fun onMeasure(widthMeasureSpec: Int, heightMeasureSpec: Int) {
        val w = px(WIDTH)
        tighten(false)
        scroller.measure(MeasureSpec.makeMeasureSpec(w, MeasureSpec.EXACTLY), MeasureSpec.makeMeasureSpec(0, MeasureSpec.UNSPECIFIED))
        if (scroller.measuredHeight > maxHeight) {
            tighten(true)
            scroller.measure(MeasureSpec.makeMeasureSpec(w, MeasureSpec.EXACTLY), MeasureSpec.makeMeasureSpec(0, MeasureSpec.UNSPECIFIED))
        }
        val h = minOf(scroller.measuredHeight, maxHeight)
        scroller.measure(MeasureSpec.makeMeasureSpec(w, MeasureSpec.EXACTLY), MeasureSpec.makeMeasureSpec(h, MeasureSpec.EXACTLY))
        setMeasuredDimension(w, h)
    }

    /** The cog's centre in the panel's own coordinates: the parent turns the panel about it. */
    val cogX get() = if (fromEnd) width - BUTTON * d / 2f else BUTTON * d / 2f
    val cogY get() = BUTTON * d / 2f

    fun open(open: Boolean, animate: Boolean = true) {
        val goal = if (open) 1f else 0f
        if (progress.target == goal) return
        progress.target = goal
        onOpenChanged(open)
        if (animate && Motion.on() && isAttachedToWindow) frames.start() else { progress.snap(goal); applyProgress() }
    }

    private fun applyProgress() {
        val p = progress.value.coerceIn(0f, 1f)
        scroller.alpha = ((p - 0.55f) / 0.4f).coerceIn(0f, 1f)
        scroller.visibility = if (p > 0.5f) VISIBLE else INVISIBLE
        invalidate()
    }

    // The surface between the closed button and the open panel, anchored at the cog's corner
    private fun surfaceAt(p: Float) {
        val b = BUTTON * d
        val l0 = if (fromEnd) width - b else 0f
        surface.set(l0 + (0f - l0) * p, 0f, l0 + b + (width - l0 - b) * p, b + (height - b) * p)
    }

    private fun radiusAt(p: Float) = (BUTTON / 2f + (RADIUS - BUTTON / 2f) * p) * d

    override fun dispatchDraw(canvas: Canvas) {
        val p = progress.value.coerceIn(0f, 1f)
        surfaceAt(p)
        val r = radiusAt(p)
        fill.color = mix(ink.overlay, ink.card, p)
        canvas.drawRoundRect(surface, r, r, fill)
        if (ink.popOutlineW > 0f && p > 0f) {
            edge.color = ink.popOutline
            edge.alpha = (255 * p).roundToInt()
            canvas.drawRoundRect(surface, r, r, edge)
        }
        canvas.save()
        clip.reset()
        clip.addRoundRect(surface, r, r, Path.Direction.CW)
        canvas.clipPath(clip)
        super.dispatchDraw(canvas)
        canvas.restore()

        // The cog turns a sixth of a circle while it fades into the opening panel
        val a = (1f - p * 2f).coerceIn(0f, 1f)
        if (a > 0f) {
            val s = px(24)
            canvas.withRotation(p * 60f, cogX, cogY) {
                cog.setBounds((cogX - s / 2f).roundToInt(), (cogY - s / 2f).roundToInt(), (cogX + s / 2f).roundToInt(), (cogY + s / 2f).roundToInt())
                cog.setTint(ink.ink)
                cog.alpha = (255 * a).roundToInt()
                cog.draw(canvas)
            }
        }
    }

    /** True when a point in the panel's own coordinates is on what's drawn now. */
    fun hits(x: Float, y: Float): Boolean {
        surfaceAt(progress.value.coerceIn(0f, 1f))
        return surface.contains(x, y)
    }

    override fun dispatchTouchEvent(ev: MotionEvent): Boolean {
        if (ev.actionMasked == MotionEvent.ACTION_DOWN && !hits(ev.x, ev.y)) return false
        // Closed (or closing), the whole thing is the cog button
        if (!isOpen) {
            if (ev.actionMasked == MotionEvent.ACTION_UP && hits(ev.x, ev.y)) { performClick(); open(true) }
            return true
        }
        return super.dispatchTouchEvent(ev)
    }

    override fun performClick(): Boolean = super.performClick()

    companion object {
        const val OPEN_MS = 250
        const val BUTTON = 44
        const val RADIUS = 16f
        const val WIDTH = 288
    }
}
