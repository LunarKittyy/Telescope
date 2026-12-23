package com.telescope

import android.annotation.SuppressLint
import android.content.Context
import android.graphics.Canvas
import android.graphics.Path
import android.graphics.Rect
import android.graphics.RectF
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
    private val canFlip: Boolean,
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
        // Shut, it can take the shape the room asked for while it was open
        if (progress.atRest && progress.value <= 0f) shut()
        !progress.atRest
    }
    private val surface = RectF()
    private val clip = Path()
    private val fill = ink.fill()
    private val edge = ink.stroke(1f).apply { strokeWidth = ink.popOutlineW }
    private val rows: LinearLayout
    private val scroller: ScrollView
    // The switches, then the choices and Close preview: one column upright, two side by side when turned
    private val toggles = mutableListOf<View>()
    private val tail = mutableListOf<View>()
    private val choiceLabels = mutableListOf<TextView>()
    private var turnBox: View? = null
    // Which guides to draw: slid in under Guides while it's on
    private val guideRows = mutableListOf<View>()
    private var guideBlock: Reveal? = null
    private val guideSlide = Spring.settling(OPEN_MS)
    private val slideFrames = Frames(this) { dt ->
        guideSlide.step(dt)
        guideBlock?.fraction = guideSlide.value
        !guideSlide.atRest
    }
    private val closeButton: LookButton

    /** Grows from its own top right corner when true. Only changes while closed. */
    var fromEnd = true
        set(v) { if (field != v) { field = v; invalidate() } }

    /** The most height the parent can give it, before it goes to two columns, then tightens, then scrolls. */
    var maxHeight = Int.MAX_VALUE
        // The parent measures it with the same specs every time, so a new room has to ask for a new measure itself
        set(v) { if (field != v) { field = v; forceLayout() } }

    /** The most width the parent can give it, which decides whether two columns fit. */
    var maxWidth = Int.MAX_VALUE
        set(v) { if (field != v) { field = v; forceLayout() } }

    /** Called once it has shrunk back to the cog, to put it where a turn moved it meanwhile. */
    var onShut: () -> Unit = {}

    // Shut, it takes the shape the room asked for while it was open, then the parent places it
    private fun shut() {
        if (pendingShape) requestLayout()
        onShut()
    }

    private var wide = false
    private var compact = false
    private var pendingShape = false
    private var room = 0 to 0

    val isOpen get() = progress.target == 1f
    /** Closed and back to the round cog, so it can move and turn without showing a tilted panel. */
    val isShut get() = progress.target == 0f && progress.value <= 0f
    var onOpenChanged: (Boolean) -> Unit = {}

    init {
        setWillNotDraw(false)
        clipChildren = true
        contentDescription = context.getString(R.string.preview_settings)
        rows = LinearLayout(context).apply { orientation = LinearLayout.VERTICAL }
        scroller = ScrollView(context).apply {
            isVerticalScrollBarEnabled = false
            overScrollMode = View.OVER_SCROLL_NEVER
            addView(rows)
        }
        addView(scroller, LayoutParams(LayoutParams.MATCH_PARENT, LayoutParams.WRAP_CONTENT))
        closeButton = LookButton(context).apply {
            setText(R.string.close_preview)
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 14f)
            includeFontPadding = false
            insetTop = 0
            insetBottom = 0
            minHeight = px(48)
            cornerRadius = px(8)
            setOnClickListener { onClosePreview() }
        }
        buildRows()
        arrange(wide = false, compact = false)
        applyProgress()
        speaksAsButton(::shownBox) { isOpen }
        buttonWhile(shut = true)
    }

    private fun px(dp: Int) = (dp * d).roundToInt()

    private fun buildRows() {
        fun switchRow(icon: Int, text: Int, checked: Boolean, onChange: (Boolean) -> Unit) {
            val row = LookSwitch(context).apply {
                setText(text)
                setTextSize(TypedValue.COMPLEX_UNIT_SP, 14f)
                setTextColor(ink.ink)
                typeface = ink.medium
                includeFontPadding = false
                isChecked = checked
                compoundDrawablePadding = px(12)
                val glyph = context.lineIcon(icon).apply { setTint(ink.ink2); setBounds(0, 0, px(20), px(20)) }
                setCompoundDrawablesRelative(glyph, null, null, null)
                setOnCheckedChangeListener { _, on -> onChange(on) }
            }
            toggles += row
        }
        fun toggle(icon: Int, text: Int, which: PreviewOptions.Toggle) {
            switchRow(icon, text, options.isOn(which)) { on ->
                options.set(which, on)
                if (which == PreviewOptions.Toggle.GUIDES) slideGuides()
            }
        }
        fun choice(text: Int, labels: List<String>, pick: Int, onPick: (Int) -> Unit) {
            // At a large font the choices go under their label
            val stacked = resources.configuration.fontScale >= LARGE_FONT
            val row = LinearLayout(context).apply {
                orientation = if (stacked) LinearLayout.VERTICAL else LinearLayout.HORIZONTAL
                gravity = if (stacked) Gravity.START else Gravity.CENTER_VERTICAL
            }
            val label = TextView(context).apply {
                setText(text)
                setTextSize(TypedValue.COMPLEX_UNIT_SP, 14f)
                setTextColor(ink.ink)
                typeface = ink.medium
                includeFontPadding = false
            }
            choiceLabels += label
            row.addView(label, if (stacked) LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT)
                else LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f))
            val choices = LookSegmented(context).apply {
                setChoices(labels, pick)
                this.onPicked = onPick
            }
            // The picked word is a little bolder, so there's a little room for another pick
            val wide = maxOf(px(132), choices.sideBySide() + px(8))
            row.addView(choices, LinearLayout.LayoutParams(if (stacked) ViewGroup.LayoutParams.MATCH_PARENT else wide, ViewGroup.LayoutParams.WRAP_CONTENT))
            tail += row
        }

        fun turnRow() {
            val box = LinearLayout(context).apply { orientation = LinearLayout.VERTICAL }
            val label = TextView(context).apply {
                setText(R.string.preview_turn)
                setTextSize(TypedValue.COMPLEX_UNIT_SP, 14f)
                setTextColor(ink.ink)
                typeface = ink.medium
                includeFontPadding = false
            }
            // Its buttons span the panel, so the title starts at the edge with them instead of under the toggles' labels
            label.setPaddingRelative(px(4), 0, px(8), 0)
            label.minHeight = px(28)
            box.addView(label, LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT).apply { topMargin = px(4) })
            box.addView(LookSegmented(context).apply {
                setChoices(listOf(R.string.preview_turn_auto, R.string.preview_turn_portrait, R.string.preview_turn_left, R.string.preview_turn_right).map(context::getString),
                    options.turn.ordinal, listOf(R.drawable.ic_turn_auto, R.drawable.ic_turn_portrait, R.drawable.ic_turn_left, R.drawable.ic_turn_right))
                onPicked = { options.turn = PreviewOptions.Turn.entries[it] }
            }, LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT))
            tail += box
            turnBox = box
        }

        // Standalone Preview draws none of these (the picture goes through no pass and carries no overlay), so only a stream gets the switches
        if (streaming) {
            toggle(R.drawable.ic_peaking, R.string.preview_peaking, PreviewOptions.Toggle.PEAKING)
            toggle(R.drawable.ic_magnify, R.string.preview_magnify, PreviewOptions.Toggle.MAGNIFY)
            toggle(R.drawable.ic_guides, R.string.preview_guides, PreviewOptions.Toggle.GUIDES)
            toggles += guideBlock()
            toggle(R.drawable.ic_level, R.string.preview_level, PreviewOptions.Toggle.LEVEL)
            toggle(R.drawable.ic_zebra, R.string.preview_zebras, PreviewOptions.Toggle.ZEBRAS)
            if (BuildConfig.BUILD_TYPE == "dev") {
                switchRow(R.drawable.ic_monitor, R.string.preview_gpu_pass, options.gpuPass) { options.gpuPass = it }
            }
        }
        if (canFlip) {
            switchRow(R.drawable.ic_flip_camera, R.string.preview_hold_to_flip, options.holdToFlip) { options.holdToFlip = it }
        }
        if (streaming) {
            choice(R.string.preview_hand, listOf(context.getString(R.string.preview_hand_left), context.getString(R.string.preview_hand_right)),
                if (options.hand == PreviewOptions.Hand.LEFT) 0 else 1) { options.hand = if (it == 0) PreviewOptions.Hand.LEFT else PreviewOptions.Hand.RIGHT }
            choice(R.string.preview_picture, listOf(context.getString(R.string.preview_fit), context.getString(R.string.preview_fill)),
                if (options.fill) 1 else 0) { options.fill = it == 1 }
        } else {
            // Without a stream the picture keeps its old shape choice, now here instead of on the picture
            choice(R.string.preview_picture, aspectLabels, aspectPick(), onAspect)
        }
        turnRow()
    }

    private fun guideBlock(): Reveal {
        val inner = LinearLayout(context).apply { orientation = LinearLayout.VERTICAL }
        fun sub(text: Int, guide: Guide) {
            val row = LookSwitch(context).apply {
                setText(text)
                setTextSize(TypedValue.COMPLEX_UNIT_SP, 13f)
                setTextColor(ink.ink2)
                typeface = ink.medium
                includeFontPadding = false
                minHeight = 0
                minimumHeight = 0
                isChecked = options.isGuideOn(guide)
                // The text lines up with Guides' own, past its icon
                setPaddingRelative(px(32), 0, paddingEnd, 0)
                setOnCheckedChangeListener { _, on -> options.setGuide(guide, on) }
            }
            guideRows += row
            inner.addView(row)
        }
        sub(R.string.preview_guide_thirds, Guide.THIRDS)
        sub(R.string.preview_guide_centre, Guide.CENTRE)
        sub(R.string.preview_guide_safe, Guide.SAFE_AREA)
        val on = options.isOn(PreviewOptions.Toggle.GUIDES)
        guideSlide.snap(if (on) 1f else 0f)
        return Reveal(context, inner).also { guideBlock = it; it.fraction = guideSlide.value }
    }

    /** Guides went on or off: the choices under it slide in or away. */
    private fun slideGuides() {
        val on = options.isOn(PreviewOptions.Toggle.GUIDES)
        guideSlide.target = if (on) 1f else 0f
        if (Motion.on() && isAttachedToWindow && progress.value > 0f) slideFrames.start() else {
            guideSlide.snap(guideSlide.target)
            guideBlock?.fraction = guideSlide.value
        }
    }

    // Puts the rows in one column, or the switches beside the choices with Close preview at the foot of the second
    private fun arrange(wide: Boolean, compact: Boolean) {
        if (this.wide == wide && this.compact == compact && rows.childCount > 0) return
        this.wide = wide
        this.compact = compact
        (toggles + tail + closeButton).forEach { (it.parent as? ViewGroup)?.removeView(it) }
        rows.removeAllViews()
        // Tightened, a switch row goes from 48 to 40 dp, still a full row wide to hit; the choices keep their size
        val toggleH = px(if (compact) 40 else 48)
        val subH = px(if (compact) 34 else 40)
        // Heights are the least a row takes: a large font or a long translation gets the lines it needs
        fun full() = LinearLayout.LayoutParams(LinearLayout.LayoutParams.MATCH_PARENT, LinearLayout.LayoutParams.WRAP_CONTENT)
        fun View.atLeast(tall: Int) { minimumHeight = tall; (this as? TextView)?.minHeight = tall }
        guideRows.forEach { it.atLeast(subH); it.layoutParams = full() }
        fun LinearLayout.rowsOf(views: List<View>, tall: Int) = views.forEach {
            if (it !is Reveal) it.atLeast(if (it === turnBox) px(TURN_H) else tall)
            addView(it, full())
        }
        val closeParams = full()
        // Beside the switches, the choices' labels need no room for icons; in one column they line up with the switches' text
        choiceLabels.forEach { it.setPaddingRelative(px(if (wide || toggles.isEmpty()) 4 else 32), 0, px(8), 0) }
        if (!wide) {
            rows.orientation = LinearLayout.VERTICAL
            rows.rowsOf(toggles, toggleH)
            rows.rowsOf(tail, px(CHOICE_H))
            rows.addView(closeButton, closeParams.apply { topMargin = px(10) })
            if (compact) rows.setPadding(px(16), px(4), px(16), px(10)) else rows.setPadding(px(16), px(10), px(16), px(16))
            return
        }
        rows.orientation = LinearLayout.HORIZONTAL
        if (compact) rows.setPadding(px(16), px(4), px(16), px(10)) else rows.setPadding(px(16), px(10), px(16), px(16))
        val first = LinearLayout(context).apply { orientation = LinearLayout.VERTICAL; rowsOf(toggles, toggleH) }
        val second = LinearLayout(context).apply {
            orientation = LinearLayout.VERTICAL
            rowsOf(tail, px(CHOICE_H))
            addView(View(context), LinearLayout.LayoutParams(0, 0, 1f))
            addView(closeButton, closeParams)
        }
        rows.addView(first, LinearLayout.LayoutParams(px(COLUMN), LinearLayout.LayoutParams.WRAP_CONTENT))
        rows.addView(second, LinearLayout.LayoutParams(px(COLUMN), LinearLayout.LayoutParams.MATCH_PARENT).apply { marginStart = px(COLUMN_GAP) })
    }

    // [allGuides] counts the guide choices at full height, so a shape picked for the room still fits once Guides is turned on
    private fun measureRows(w: Int, allGuides: Boolean = false): Int {
        guideBlock?.sized = if (allGuides) 1f else null
        scroller.measure(MeasureSpec.makeMeasureSpec(w, MeasureSpec.EXACTLY), MeasureSpec.makeMeasureSpec(0, MeasureSpec.UNSPECIFIED))
        val h = scroller.measuredHeight
        guideBlock?.sized = null
        return h
    }

    override fun onMeasure(widthMeasureSpec: Int, heightMeasureSpec: Int) {
        // Open or on its way, it keeps its shape: a turn closes it, and it takes the new room once shut
        if (progress.value > 0f && measuredWidth > 0) {
            pendingShape = true
            // The width and columns stay; the height follows the rows (the guides sliding in or away) up to what fits
            val w = measuredWidth
            val h = minOf(measureRows(w), maxHeight)
            scroller.measure(MeasureSpec.makeMeasureSpec(w, MeasureSpec.EXACTLY), MeasureSpec.makeMeasureSpec(h, MeasureSpec.EXACTLY))
            setMeasuredDimension(w, h)
            return
        }
        pendingShape = false
        val narrow = minOf(px(WIDTH), maxWidth)
        val twoColumns = px(2 * COLUMN + COLUMN_GAP + 32)
        var w = if (wide) twoColumns else narrow
        // The same room as last time keeps the same shape, so the rows aren't moved about on every layout
        val shape = maxWidth to maxHeight
        if (room != shape || rows.childCount == 0) {
            room = shape
            arrange(wide = false, compact = false)
            w = narrow
            if (measureRows(w, allGuides = true) > maxHeight) {
                if (twoColumns <= maxWidth && toggles.isNotEmpty()) {
                    // Turned sideways the panel's height runs along the screen's width, so the switches and the choices sit side by side,
                    // tightened before it gives in to scrolling (two columns are never taller than one)
                    arrange(wide = true, compact = false)
                    w = twoColumns
                    if (measureRows(w, allGuides = true) > maxHeight) arrange(wide = true, compact = true)
                } else {
                    arrange(wide = false, compact = true)
                }
            }
        }
        measureRows(w)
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
        buttonWhile(shut = !open)
        if (animate && Motion.on() && isAttachedToWindow) frames.start() else {
            progress.snap(goal)
            applyProgress()
            if (!open) shut()
        }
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

    // The room it takes is the open panel's, so a shut one tells TalkBack where the cog is
    private fun shownBox(): Rect {
        surfaceAt(if (isOpen) 1f else 0f)
        return Rect().also(surface::roundOut)
    }

    // Exploring by touch finds the cog on the cog only
    override fun dispatchHoverEvent(ev: MotionEvent): Boolean =
        (ev.actionMasked == MotionEvent.ACTION_HOVER_EXIT || hits(ev.x, ev.y)) && super.dispatchHoverEvent(ev)

    override fun dispatchTouchEvent(ev: MotionEvent): Boolean {
        if (ev.actionMasked == MotionEvent.ACTION_DOWN && !hits(ev.x, ev.y)) return false
        // Closed (or closing), the whole thing is the cog button
        if (!isOpen) {
            if (ev.actionMasked == MotionEvent.ACTION_UP && hits(ev.x, ev.y)) performClick()
            return true
        }
        return super.dispatchTouchEvent(ev)
    }

    override fun performClick(): Boolean {
        val handled = super.performClick()
        if (!isOpen) open(true)
        return handled
    }

    // Shut it is one button; open, the keyboard and TalkBack go on to what's in it
    private fun buttonWhile(shut: Boolean) {
        val focused = hasFocus()
        isClickable = shut
        isFocusable = shut
        if (!focused) return
        if (shut) requestFocus() else post { rows.requestFocus() }
    }

    /** Holds [inner] at [fraction] of its height, fading with it, so rows can slide in under the one above. */
    private class Reveal(context: Context, private val inner: View) : ViewGroup(context) {
        /** A height to measure at in place of [fraction], for a try at fitting. */
        var sized: Float? = null

        var fraction = 1f
            set(v) { if (field != v) { field = v; inner.alpha = v; visibility = if (v <= 0f) INVISIBLE else VISIBLE; requestLayout() } }

        init {
            addView(inner)
            clipChildren = true
            inner.alpha = fraction
            visibility = if (fraction <= 0f) INVISIBLE else VISIBLE
        }

        override fun onMeasure(widthMeasureSpec: Int, heightMeasureSpec: Int) {
            inner.measure(widthMeasureSpec, MeasureSpec.makeMeasureSpec(0, MeasureSpec.UNSPECIFIED))
            setMeasuredDimension(inner.measuredWidth, (inner.measuredHeight * (sized ?: fraction)).roundToInt())
        }

        override fun onLayout(changed: Boolean, l: Int, t: Int, r: Int, b: Int) {
            inner.layout(0, 0, inner.measuredWidth, inner.measuredHeight)
        }
    }

    companion object {
        const val OPEN_MS = 250
        const val BUTTON = 44
        const val RADIUS = 16f
        const val WIDTH = 288
        private const val COLUMN = 248
        private const val COLUMN_GAP = 24
        private const val CHOICE_H = 52
        private const val TURN_H = 84
    }
}
