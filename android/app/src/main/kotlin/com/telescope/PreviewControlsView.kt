package com.telescope

import android.annotation.SuppressLint
import android.content.Context
import android.graphics.Canvas
import android.graphics.LinearGradient
import android.graphics.Matrix
import android.graphics.Paint
import android.graphics.Shader
import android.graphics.drawable.GradientDrawable
import android.util.TypedValue
import android.view.Gravity
import android.view.MotionEvent
import android.view.View
import android.view.ViewConfiguration
import android.view.ViewGroup
import android.widget.TextView
import androidx.core.graphics.ColorUtils
import kotlin.math.abs
import kotlin.math.roundToInt

/**
 * Preview's controls over the picture: the row (EV, ISO, S, WB, focus) on a soft fade, the ruler a control opens
 * with its A button, the zoom pill and its arc, the toast for the computer's changes, the cog and its panel.
 * Without a stream ([controls] null) only the cog shows. The layout never moves when the phone turns: icons and
 * text turn in place while the hand-dependent pieces glide to their side.
 */
@SuppressLint("ViewConstructor")
class PreviewControlsView(
    context: Context,
    private val controls: CameraControls?,
    private val options: PreviewOptions,
    aspectLabels: List<String>,
    aspectPick: () -> Int,
    onAspect: (Int) -> Unit,
    onClosePreview: () -> Unit,
) : ViewGroup(context) {

    private val dial = context.dialFormat()

    /** A tap on the picture at a point in this view; true when it focused there. */
    var onTapFocus: (Float, Float) -> Boolean = { _, _ -> false }
    /** A finger went down on (true) or left (false) the focus ruler: Magnify follows it. */
    var onFocusHeld: (Boolean) -> Unit = {}

    private val ink = Ink(context)
    private val d = ink.d
    private val streaming = controls != null
    private val hasFlip get() = controls?.canFlip == true

    private val cells = CameraControl.entries.associateWith { c ->
        when (c) {
            CameraControl.EV -> ControlCell(context, ink, context.lineIcon(R.drawable.ic_ev), null)
            CameraControl.ISO -> ControlCell(context, ink, null, context.getString(R.string.preview_iso))
            CameraControl.SHUTTER -> ControlCell(context, ink, null, context.getString(R.string.preview_shutter_short))
            CameraControl.WB -> ControlCell(context, ink, null, context.getString(R.string.preview_wb_short))
            CameraControl.FOCUS -> ControlCell(context, ink, context.lineIcon(R.drawable.ic_focus), null)
        }
    }
    private val cellAlpha = CameraControl.entries.associateWith { 1f }.toMutableMap()
    private val auto = AutoButton(context, ink)
    private val wbSwitch = WbSwitch(context, ink,
        context.getString(R.string.preview_wb_kelvin), context.getString(R.string.preview_wb_tint))
    private val ruler = RulerView(context, ink)
    private val pill = ZoomPill(context, ink)
    private val flip = FlipButton(context, ink)
    private val torch = TorchButton(context, ink)
    // The lens on has a flash: read when the controls change, since a frame asks it often
    private var hasTorch = false
    private val arc = ZoomArc(context, ink)
    private val toast = TextView(context)
    private val hint = TextView(context)
    private val panel = CogPanel(context, ink, options, streaming, hasFlip, aspectLabels, aspectPick, onAspect, onClosePreview)

    private var open: CameraControl? = null
    private var openScale: RulerScale? = null
    private var wbDial = WbDial.KELVIN
    private var wbSlot = false
    private var uiAngle = 0
    private var arcOpen = false

    // Every motion here is a spring a frame loop steps; a new target keeps the current speed
    private val angle = Spring.settling(ROTATE_MS)
    private val rulerShown = Spring.settling(SLOT_MS)
    private val arcShown = Spring.settling(SLOT_MS)
    private val toastShown = Spring.settling(SLOT_MS)
    private val hintShown = Spring.settling(Motion.FADE_IN_MS)
    private val cogX = Spring.settling(GLIDE_MS)
    private val autoGlide = Spring.settling(GLIDE_MS)
    private val wbSwitchGlide = Spring.settling(GLIDE_MS)
    private val rulerGlide = Spring.settling(GLIDE_MS)
    private val flipGlide = Spring.settling(GLIDE_MS)
    private val pillGlide = Spring.settling(GLIDE_MS)
    private val torchGlide = Spring.settling(GLIDE_MS)
    // The panel turns and moves only once it is back to the cog: an open panel closes first on a turn
    private val panelAngle = Spring.settling(ROTATE_MS)
    private val springs = listOf(angle, rulerShown, arcShown, toastShown, hintShown, cogX, autoGlide, wbSwitchGlide, rulerGlide, flipGlide, pillGlide, torchGlide, panelAngle)
    private val frames = Frames(this) { dt ->
        springs.forEach { it.step(dt) }
        apply()
        !springs.all { it.atRest }
    }
    private var cogPlaced = false
    private var cogGoal = 0f
    private var panelFromEnd = true

    private val fade = Paint()
    private var fadeTop = 0f
    private var fadeBottom = 0

    // The soft fade under the row, darkest at the bottom edge
    private fun gradient(top: Float, bottom: Float) = LinearGradient(0f, top, 0f, bottom,
        intArrayOf(0, ColorUtils.setAlphaComponent(ink.scrim, 120), ColorUtils.setAlphaComponent(ink.scrim, 190)),
        floatArrayOf(0f, 0.45f, 1f), Shader.TileMode.CLAMP)
    private val slop = ViewConfiguration.get(context).scaledTouchSlop
    private var downX = 0f
    private var downY = 0f
    private var swallow = false
    private val hideToast = Runnable { toastShown.target = 0f; animateOrSnap() }
    private val hideHint = Runnable { fadeHintOut() }
    // Auto's readings (ISO, shutter, white balance, focus) move with the scene: while a ruler is open they are read about 4 times a second
    private val liveTick = object : Runnable {
        override fun run() {
            val c = open ?: return
            val r = controls?.reading(c)
            if (r != null && (r.auto || r.point)) refresh()
            postDelayed(this, LIVE_MS)
        }
    }
    private val closeArc = Runnable { setArc(false) }

    private val listener = object : CameraControls.Listener {
        override fun changed(group: ControlGroup, origin: ControlOrigin) {
            post {
                refresh()
                if (origin == ControlOrigin.COMPUTER) say(toastFor(group))
            }
        }

        override fun torchChanged() {
            post { refresh() }
        }
    }
    private val optionsListener = PreviewOptions.Listener {
        flip.holdToFlip = options.holdToFlip
        requestLayout()
    }

    init {
        clipChildren = false
        setWillNotDraw(false)
        if (controls != null) {
            cells.forEach { (c, cell) ->
                cell.setOnClickListener { tapped(c) }
                addView(cell)
            }
            auto.setOnClickListener { autoTapped() }
            auto.contentDescription = context.getString(R.string.preview_auto)
            wbSwitch.onSelect = { i -> switchWbDial(if (i == 1) WbDial.TINT else WbDial.KELVIN) }
            ruler.onPick = { i -> open?.let { c -> openScale?.let { applyDialPick(controls, c, wbDial, it.valueAt(i)) } } }
            // A finger that goes down on the focus ruler holds it until it lifts, even if the ruler closes under it
            ruler.onHeld = { held ->
                if (held && open == CameraControl.FOCUS) { focusRulerHeld = true; onFocusHeld(true) }
                else if (!held && focusRulerHeld) { focusRulerHeld = false; onFocusHeld(false) }
            }
            pill.contentDescription = context.getString(R.string.preview_zoom)
            pill.onStop = { z -> if (controls.available) controls.setZoom(z) else say(R.string.preview_update_computer) }
            pill.onDragBegin = { if (controls.available) setArc(true) }
            pill.onDrag = { dx -> if (arcOpen) arc.drag(dx) }
            pill.onDragEnd = { arc.end(); removeCallbacks(closeArc); postDelayed(closeArc, ARC_LINGER_MS) }
            arc.onZoom = { z -> controls.setZoom(z) }
            arc.onGrab = { removeCallbacks(closeArc) }
            arc.onRelease = { removeCallbacks(closeArc); postDelayed(closeArc, ARC_LINGER_MS) }
            addView(arc)
            addView(ruler)
            addView(wbSwitch)
            addView(auto)
            addView(pill)
            toast.apply {
                setTextColor(ink.ink)
                typeface = ink.medium
                setTextSize(TypedValue.COMPLEX_UNIT_SP, 12f)
                includeFontPadding = false
                val h = (12 * d).roundToInt()
                setPadding(h, (7 * d).roundToInt(), h, (7 * d).roundToInt())
                background = GradientDrawable().apply {
                    cornerRadius = 100 * d
                    setColor(ColorUtils.setAlphaComponent(ink.scrim, 190))
                }
                alpha = 0f
                importantForAccessibility = IMPORTANT_FOR_ACCESSIBILITY_NO
            }
            addView(toast)
            hint.apply {
                setTextColor(ink.ink)
                typeface = ink.semibold
                setTextSize(TypedValue.COMPLEX_UNIT_SP, 22f)
                gravity = Gravity.CENTER
                includeFontPadding = false
                setShadowLayer(4f * d, 0f, 1f * d, 0xA0000000.toInt())
                alpha = 0f
                visibility = INVISIBLE
                importantForAccessibility = IMPORTANT_FOR_ACCESSIBILITY_NO
            }
            addView(hint)
            controls.addListener(listener)
        }
        torch.contentDescription = context.getString(R.string.preview_torch)
        torch.setOnClickListener {
            val src = controls ?: return@setOnClickListener
            if (!src.available) { say(R.string.preview_update_computer); return@setOnClickListener }
            val next = !src.torch()
            src.setTorch(next)
            torch.on = next
        }
        addView(torch)
        flip.contentDescription = context.getString(R.string.preview_flip_camera)
        flip.holdToFlip = options.holdToFlip
        flip.canAct = { controls?.available != false }
        flip.onBlocked = { say(R.string.preview_update_computer) }
        flip.onFlip = { controls?.flipCamera() }
        addView(flip)
        panel.onOpenChanged = { opened -> if (opened) { flip.cancelHold(); closeRuler(); fadeHintOut() } }
        panel.onShut = { placePanel() }
        addView(panel)
        options.addListener(optionsListener)
        refresh()
        apply()
    }

    private var focusRulerHeld = false

    fun release() {
        ruler.letGo()
        flip.cancelHold()
        controls?.removeListener(listener)
        options.removeListener(optionsListener)
        removeCallbacks(hideToast)
        removeCallbacks(hideHint)
        removeCallbacks(closeArc)
        removeCallbacks(liveTick)
    }

    private fun nameOf(c: CameraControl) = controlName(c)

    private fun toastFor(group: ControlGroup) = when (group) {
        ControlGroup.EXPOSURE -> R.string.preview_set_exposure
        ControlGroup.WB -> R.string.preview_set_wb
        ControlGroup.FOCUS -> R.string.preview_set_focus
        ControlGroup.ZOOM -> R.string.preview_set_zoom
        ControlGroup.LENS -> R.string.preview_set_lens
    }

    // --- What the controls say

    private fun rowText(c: CameraControl, r: ControlReading): String = when {
        c == CameraControl.FOCUS -> context.getString(focusRowString(r))
        c == CameraControl.EV -> dial.ev(if (r.value.isNaN()) 0.0 else r.value)
        r.auto -> context.getString(R.string.preview_auto)
        r.value.isNaN() -> context.getString(R.string.preview_hold)
        else -> format(c, r.value)
    }

    private fun format(c: CameraControl, v: Double): String = when (c) {
        CameraControl.EV -> dial.ev(v)
        CameraControl.ISO -> dial.iso(v)
        CameraControl.SHUTTER -> dial.shutter(v)
        CameraControl.WB -> dial.kelvin(v)
        CameraControl.FOCUS -> dial.focus(v)
    }

    private fun refresh() {
        val src = controls ?: return
        val usable = src.available
        cells.forEach { (c, cell) ->
            val r = src.reading(c)
            cell.value = rowText(c, r)
            cell.open = c == open
            cellAlpha[c] = if (usable && r.enabled) 1f else DISABLED_ALPHA
            cell.contentDescription = context.getString(nameOf(c)) + ", " + cell.value
        }
        if (src.canTorch != hasTorch) {
            hasTorch = src.canTorch
            requestLayout()
        }
        torch.on = hasTorch && src.torch()
        pill.reading = src.zoom()
        if (!arcOpen) arc.reading = src.zoom()
        val c = open
        if (c == null) {
            apply()
            return
        }
        if (c == CameraControl.WB) {
            val wbReading = src.reading(CameraControl.WB)
            wbSwitch.isEnabled = wbReading.manual && wbReading.enabled
            if (!wbReading.manual && wbDial == WbDial.TINT) {
                wbDial = WbDial.KELVIN
                wbSwitch.select(0, animate = false)
            }
        }
        apply()
        val tintActive = c == CameraControl.WB && wbDial == WbDial.TINT
        val r = if (tintActive) src.wbTint() else src.reading(c)
        if (!r.enabled) { closeRuler(); return }
        val fresh = if (tintActive) ControlScales.tint(r, dial) else ControlScales.of(c, r, dial)
        if (openScale?.stops != fresh.stops) {
            openScale = fresh
            ruler.scale = fresh
            ruler.show(r.value, animate = false)
        }
        ruler.endLabel = if (c == CameraControl.FOCUS) context.getString(R.string.preview_near) else null
        ruler.edgeStartLabel = if (tintActive) context.getString(R.string.preview_tint_green) else null
        ruler.edgeEndLabel = if (tintActive) context.getString(R.string.preview_tint_magenta) else null
        ruler.resetValue = dialResetValue(c, wbDial)
        ruler.following = (r.auto || r.point) && c != CameraControl.EV
        ruler.movable = r.manual && r.enabled
        ruler.valueText = when {
            tintActive -> dial.tint(if (r.value.isNaN()) 0.0 else r.value)
            !r.value.isNaN() -> format(c, r.value)
            r.point -> context.getString(R.string.preview_tap)
            else -> context.getString(R.string.preview_auto)
        }
        ruler.show(r.value, animate = true)
        auto.on = r.auto
        auto.isEnabled = r.canHold || !r.auto
        auto.label = context.getString(autoLabelString(r, c))
    }

    // --- Taps

    private fun tapped(c: CameraControl) {
        val src = controls ?: return
        if (!src.available) { say(R.string.preview_update_computer); return }
        if (!src.reading(c).enabled) return
        if (arcOpen) setArc(false)
        if (open == c) { closeRuler(); return }
        flip.cancelHold()
        ruler.letGo()
        open = c
        val nextWb = c == CameraControl.WB
        if (nextWb) {
            wbDial = WbDial.KELVIN
            wbSwitch.select(0, animate = false)
        }
        if (wbSlot != nextWb) {
            wbSlot = nextWb
            requestLayout()
        }
        openScale = null
        refresh()
        if (open != c) return
        removeCallbacks(liveTick)
        postDelayed(liveTick, LIVE_MS)
        rulerShown.target = 1f
        showHint(nameOf(c))
    }

    private fun switchWbDial(next: WbDial) {
        if (open != CameraControl.WB || wbDial == next) return
        ruler.letGo()
        wbDial = next
        openScale = null
        refresh()
        if (open == CameraControl.WB && wbDial == next) showHint(wbDialName(next))
    }

    private fun autoTapped() {
        val c = open ?: return
        val src = controls ?: return
        val r = src.reading(c)
        if (!r.canHold && r.auto) return
        src.setAuto(c, !r.auto)
    }

    private fun closeRuler() {
        if (open == null) return
        ruler.letGo()
        open = null
        removeCallbacks(liveTick)
        cells.values.forEach { it.open = false }
        rulerShown.target = 0f
        fadeHintOut()
        animateOrSnap()
    }

    private fun setArc(show: Boolean) {
        removeCallbacks(closeArc)
        if (show) {
            flip.cancelHold()
            closeRuler()
            fadeHintOut()
            arc.reading = controls?.zoom()
            arc.begin()
        } else {
            arc.end()
        }
        arcOpen = show
        arcShown.target = if (show) 1f else 0f
        animateOrSnap()
    }

    private fun say(text: Int) = say(context.getString(text))

    private fun say(text: String) {
        toast.text = text
        announceForAccessibility(text)
        toastShown.target = 1f
        removeCallbacks(hideToast)
        postDelayed(hideToast, TOAST_MS)
        requestLayout()
        animateOrSnap()
    }

    private fun showHint(text: Int) {
        val next = context.getString(text)
        if (hint.text != next) {
            hint.text = next
            requestLayout()
        }
        hintShown.settleIn(Motion.FADE_IN_MS)
        hintShown.target = 1f
        removeCallbacks(hideHint)
        postDelayed(hideHint, HINT_MS)
        animateOrSnap()
    }

    private fun fadeHintOut() {
        removeCallbacks(hideHint)
        if (hintShown.target == 0f) return
        hintShown.settleIn(SLOT_MS)
        hintShown.target = 0f
        animateOrSnap()
    }

    /** Back closes what's open first; false when nothing was. */
    fun handleBack(): Boolean = when {
        panel.isOpen -> { panel.open(false); true }
        arcOpen -> { setArc(false); true }
        open != null -> { closeRuler(); true }
        else -> false
    }

    // --- Turning with the phone

    /** The way the phone is held (0, 90, 180, 270 anticlockwise); Preview itself stays portrait. */
    fun setOrientation(orientation: Int, animate: Boolean = true) {
        val next = UiRotation.uiAngle(orientation, uiAngle)
        if (next == uiAngle) return
        uiAngle = next
        if (panel.isOpen) panel.open(false, animate)
        angle.target = next.toFloat()
        if (panel.isShut) panelAngle.target = next.toFloat()
        ruler.reversed = HandLayout.rulerReversed(next)
        arc.reversed = HandLayout.rulerReversed(next)
        requestLayout()
        if (animate) animateOrSnap() else { springs.forEach { it.snap(it.target) }; apply() }
    }

    private fun animateOrSnap() {
        if (Motion.on() && isAttachedToWindow) frames.start() else { springs.forEach { it.snap(it.target) }; apply() }
    }

    // --- Layout

    private fun cellCx(i: Int): Float {
        val cellW = (width - 2 * ROW_SIDE * d) / CameraControl.entries.size
        return ROW_SIDE * d + cellW * (i + 0.5f)
    }

    override fun onMeasure(widthMeasureSpec: Int, heightMeasureSpec: Int) {
        val w = MeasureSpec.getSize(widthMeasureSpec)
        val h = MeasureSpec.getSize(heightMeasureSpec)
        setMeasuredDimension(w, h)
        // Turned, the panel's height runs along the screen's width
        val above = h - (ROW_H + RULER_H + 2 * MARGIN) * d
        val room = if (uiAngle != 0) w.toFloat() else above
        panel.maxHeight = (room - 2 * MARGIN * d).roundToInt()
        panel.maxWidth = ((if (uiAngle != 0) above else w.toFloat()) - 2 * MARGIN * d).roundToInt()
        panel.measure(MeasureSpec.UNSPECIFIED, MeasureSpec.UNSPECIFIED)
        val f = (FlipButton.SIZE * d).roundToInt()
        flip.measure(exactly(f), exactly(f))
        torch.measure(exactly(f), exactly(f))
        if (!streaming) return
        val cellW = ((w - 2 * ROW_SIDE * d) / CameraControl.entries.size).roundToInt()
        cells.values.forEach { it.measure(exactly(cellW), exactly((ROW_H * d).roundToInt())) }
        auto.measure(exactly(cellW), exactly((AutoButton.HEIGHT * d).roundToInt()))
        val swMax = (cellW - 8 * d).roundToInt().coerceAtLeast(1)
        wbSwitch.measure(exactly(wbSwitch.wantedWidth(swMax)), exactly((WbSwitch.HEIGHT * d).roundToInt()))
        val dialCells = if (wbSlot) 2 else 3
        val dial = (cellW * dialCells + 2 * ruler.inset).roundToInt()
        ruler.measure(exactly(dial), exactly((RulerView.HEIGHT * d).roundToInt()))
        pill.measure(exactly(pill.wantedWidth.roundToInt()), exactly((ZoomPill.HEIGHT * d).roundToInt()))
        arc.measure(exactly(w), exactly((ZoomArc.HEIGHT * d).roundToInt()))
        // Clear of the cog, whichever side it is on
        val toastRoom = minOf(w * 0.8f, w - 2 * (MARGIN + CogPanel.BUTTON + ROW_GAP) * d).roundToInt().coerceAtLeast(1)
        toast.measure(MeasureSpec.makeMeasureSpec(toastRoom, MeasureSpec.AT_MOST), MeasureSpec.UNSPECIFIED)
        val hintSpan = minOf(w.toFloat(), above)
        hint.measure(MeasureSpec.makeMeasureSpec((hintSpan * 0.75f).roundToInt().coerceAtLeast(1), MeasureSpec.AT_MOST), MeasureSpec.UNSPECIFIED)
    }

    private fun exactly(px: Int) = MeasureSpec.makeMeasureSpec(px, MeasureSpec.EXACTLY)

    override fun onLayout(changed: Boolean, l: Int, t: Int, r: Int, b: Int) {
        val w = r - l
        val h = b - t
        val hand = options.hand
        val margin = MARGIN * d
        val button = CogPanel.BUTTON * d
        panelFromEnd = HandLayout.panelFromEnd(hand, uiAngle)
        cogGoal = if (HandLayout.cogAtEnd(hand, uiAngle)) w - margin - button / 2f else margin + button / 2f
        if (panel.isShut || !cogPlaced) placePanel()
        panel.layout(0, 0, panel.measuredWidth, panel.measuredHeight)
        val rowBottom = h - ROW_BOTTOM * d
        val rowTop = (rowBottom - ROW_H * d).roundToInt()
        val rulerTop = (rowTop - (ROW_GAP + RULER_H) * d).roundToInt()
        val ticksCy = rulerTop + RulerView.TICKS_CY * d
        val flipStart = HandLayout.flipAtStart(hand, uiAngle)
        if (!streaming) {
            val flipCx = if (flipStart) margin + FlipButton.BUBBLE * d / 2f else w - margin - FlipButton.BUBBLE * d / 2f
            glide(flip, flipGlide, (flipCx - flip.measuredWidth / 2f).roundToInt(), (ticksCy - flip.measuredHeight / 2f).roundToInt())
            apply()
            return
        }

        CameraControl.entries.forEachIndexed { i, c ->
            val cell = cells.getValue(c)
            val left = (cellCx(i) - cell.measuredWidth / 2f).roundToInt()
            cell.layout(left, rowTop, left + cell.measuredWidth, rowTop + cell.measuredHeight)
        }
        val autoStart = HandLayout.autoAtStart(hand, uiAngle)
        val autoCx = cellCx(if (autoStart) 0 else 4)
        glide(auto, autoGlide, (autoCx - auto.measuredWidth / 2f).roundToInt(), (ticksCy - AutoButton.CIRCLE_CY * d).roundToInt())
        val switchCx = cellCx(if (autoStart) 1 else 3)
        glide(wbSwitch, wbSwitchGlide, (switchCx - wbSwitch.measuredWidth / 2f).roundToInt(),
            (ticksCy - wbSwitch.measuredHeight / 2f).roundToInt(), animate = wbSlot && rulerShown.value > 0.05f)
        val dialStart = cellCx(if (autoStart) (if (wbSlot) 2 else 1) else 0) - ruler.inset
        glide(ruler, rulerGlide, dialStart.roundToInt(), rulerTop, animate = rulerShown.value > 0.05f)
        val pillW = pill.measuredWidth
        val flipOffset = (FLIP_GAP + FlipButton.BUBBLE / 2f) * d
        // The row is centred as a whole, counting only the bubbles that show
        val bubble = (FLIP_GAP + FlipButton.BUBBLE) * d
        val flipRoom = if (hasFlip) bubble else 0f
        val torchRoom = if (hasTorch) bubble else 0f
        val before = if (flipStart) flipRoom else torchRoom
        val after = if (flipStart) torchRoom else flipRoom
        val pillLeft = ((w - before - pillW - after) / 2f + before).roundToInt()
        val pillTop = (ticksCy - pill.measuredHeight / 2f).roundToInt()
        glide(pill, pillGlide, pillLeft, pillTop)
        val flipCx = if (flipStart) pillLeft - flipOffset else pillLeft + pillW + flipOffset
        glide(flip, flipGlide, (flipCx - flip.measuredWidth / 2f).roundToInt(), (ticksCy - flip.measuredHeight / 2f).roundToInt())
        val torchCx = if (flipStart) pillLeft + pillW + flipOffset else pillLeft - flipOffset
        glide(torch, torchGlide, (torchCx - torch.measuredWidth / 2f).roundToInt(), (ticksCy - torch.measuredHeight / 2f).roundToInt())
        arc.layout(0, h - arc.measuredHeight, w, h)
        val toastLeft = ((w - toast.measuredWidth) / 2f).roundToInt()
        val toastTop = (margin + maxOf(0f, (button - toast.measuredHeight) / 2f)).roundToInt()
        toast.layout(toastLeft, toastTop, toastLeft + toast.measuredWidth, toastTop + toast.measuredHeight)
        val hintLeft = ((w - hint.measuredWidth) / 2f).roundToInt()
        val hintTop = (((margin + button) + rulerTop - hint.measuredHeight) / 2f).roundToInt()
        hint.layout(hintLeft, hintTop, hintLeft + hint.measuredWidth, hintTop + hint.measuredHeight)
        val top = rulerTop - 48 * d
        if (top != fadeTop || fadeBottom != h) {
            fadeTop = top
            fadeBottom = h
            fade.shader = gradient(top, h.toFloat())
        }
        apply()
    }

    // Sends the cog to its corner and turn, gliding unless it is the first placement
    private fun placePanel() {
        panel.fromEnd = panelFromEnd
        panelAngle.target = angle.target
        if (!cogPlaced) { cogX.snap(cogGoal); panelAngle.snap(angle.target); cogPlaced = true }
        else cogX.target = cogGoal
        animateOrSnap()
    }

    // Lays a view out at its new place while starting it from where it was: a side swap slides instead of jumping
    private fun glide(v: View, spring: Spring, left: Int, top: Int, animate: Boolean = true) {
        val was = v.left
        val placed = v.width > 0
        v.layout(left, top, left + v.measuredWidth, top + v.measuredHeight)
        if (placed && was != left) {
            if (animate) {
                spring.snap(spring.value + (was - left))
                spring.target = 0f
                animateOrSnap()
            } else {
                spring.snap(0f)
            }
        }
    }

    // Puts every spring's value on screen
    private fun apply() {
        val a = angle.value
        val turn = a / 90f
        cells.values.forEach { it.rotation = a }
        auto.rotation = a
        wbSwitch.rotation = a
        ruler.textAngle = a
        pill.textAngle = a
        flip.textAngle = a
        torch.textAngle = a
        torch.rotation = 0f
        arc.textAngle = a

        val rs = rulerShown.value.coerceIn(0f, 1f)
        val arcs = arcShown.value.coerceIn(0f, 1f)
        val row = 1f - arcs
        auto.alpha = rs * row * (if (auto.isEnabled) 1f else DISABLED_ALPHA)
        ruler.alpha = rs * row
        auto.translationX = autoGlide.value
        ruler.translationX = rulerGlide.value
        val lift = (1f - rs) * SLOT_LIFT * d
        auto.translationY = lift
        ruler.translationY = lift
        val slot = if (open != null || rs > 0.01f && row > 0.5f) VISIBLE else INVISIBLE
        auto.visibility = slot
        ruler.visibility = slot
        ruler.isEnabled = open != null
        wbSwitch.alpha = if (wbSlot) rs * row * (if (wbSwitch.isEnabled) 1f else DISABLED_ALPHA) else 0f
        wbSwitch.translationX = wbSwitchGlide.value
        wbSwitch.translationY = lift
        wbSwitch.visibility = if (wbSlot && slot == VISIBLE) VISIBLE else INVISIBLE
        val usable = controls?.available != false
        // The pill and flip button overlap the dial until the crossfade finishes.
        pill.isEnabled = open == null
        flip.isEnabled = open == null
        pill.alpha = (1f - rs) * row * (if (usable) 1f else DISABLED_ALPHA)
        pill.translationX = pillGlide.value
        pill.translationY = -rs * SLOT_LIFT * d
        pill.visibility = if (rs < 0.99f && row > 0.5f) VISIBLE else INVISIBLE
        flip.alpha = (1f - rs) * row * (if (usable) 1f else DISABLED_ALPHA)
        torch.isEnabled = open == null
        torch.alpha = (1f - rs) * row * (if (usable) 1f else DISABLED_ALPHA)
        torch.translationX = torchGlide.value
        torch.translationY = -rs * SLOT_LIFT * d
        torch.visibility = when {
            !hasTorch -> GONE
            rs < 0.99f && row > 0.5f -> VISIBLE
            else -> INVISIBLE
        }
        flip.translationX = flipGlide.value
        flip.translationY = -rs * SLOT_LIFT * d
        flip.visibility = when {
            !hasFlip -> GONE
            rs < 0.99f && row > 0.5f -> VISIBLE
            else -> INVISIBLE
        }
        cells.forEach { (c, cell) ->
            cell.alpha = cellAlpha.getValue(c) * row
            cell.translationY = arcs * SLOT_LIFT * d
            cell.visibility = if (row > 0.02f) VISIBLE else INVISIBLE
        }
        arc.alpha = arcs
        arc.visibility = if (arcs > 0.01f) VISIBLE else INVISIBLE

        // The toast stays on the edge that's up for the person holding the phone
        toast.alpha = toastShown.value.coerceIn(0f, 1f)
        toast.rotation = a
        if (toast.width > 0) {
            val upX = if (turn >= 0f) width - MARGIN * d - toast.height / 2f else MARGIN * d + toast.height / 2f
            val portraitX = toast.left + toast.width / 2f
            val portraitY = toast.top + toast.height / 2f
            val f = abs(turn).coerceIn(0f, 1f)
            toast.translationX = (upX - portraitX) * f
            toast.translationY = (height * 0.42f - portraitY) * f
        }

        // Centered control label: turns at the same speed as the buttons
        val hs = hintShown.value.coerceIn(0f, 1f)
        hint.alpha = hs
        hint.visibility = if (hs > 0.01f) VISIBLE else INVISIBLE
        hint.rotation = a

        // The panel turns about its cog, which sits in the corner the layout rules pick
        panel.pivotX = panel.cogX
        panel.pivotY = panel.cogY
        panel.rotation = panelAngle.value
        panel.translationX = cogX.value - panel.cogX
        panel.translationY = MARGIN * d + CogPanel.BUTTON * d / 2f - panel.cogY
        invalidate()
    }

    override fun dispatchDraw(canvas: Canvas) {
        if (streaming && fade.shader != null) {
            fade.alpha = (255 * (1f - arcShown.value.coerceIn(0f, 1f))).roundToInt()
            canvas.drawRect(0f, fadeTop, width.toFloat(), height.toFloat(), fade)
        }
        super.dispatchDraw(canvas)
    }

    // The panel and zoom arc take an outside tap. An open ruler still allows picture taps.

    private val inverse = Matrix()
    private val point = FloatArray(2)

    private fun onPanel(x: Float, y: Float): Boolean {
        panel.matrix.invert(inverse)
        point[0] = x - panel.left
        point[1] = y - panel.top
        inverse.mapPoints(point)
        return panel.hits(point[0], point[1])
    }

    // With the panel open, a touch anywhere else only closes it
    override fun onInterceptTouchEvent(ev: MotionEvent): Boolean =
        ev.actionMasked == MotionEvent.ACTION_DOWN && panel.isOpen && !onPanel(ev.x, ev.y)

    @SuppressLint("ClickableViewAccessibility")
    override fun onTouchEvent(event: MotionEvent): Boolean {
        when (event.actionMasked) {
            MotionEvent.ACTION_DOWN -> {
                downX = event.x
                downY = event.y
                swallow = when {
                    panel.isOpen -> { panel.open(false); true }
                    arcOpen -> { setArc(false); true }
                    else -> false
                }
            }
            MotionEvent.ACTION_UP -> {
                val still = abs(event.x - downX) <= slop && abs(event.y - downY) <= slop
                if (!swallow && streaming && still) {
                    performClick()
                    if (onTapFocus(event.x, event.y)) closeRuler()
                }
            }
        }
        // Only a stream's picture takes taps; standalone Preview lets them through except to close the panel
        return streaming || swallow
    }

    override fun performClick(): Boolean = super.performClick()

    // --- The states, for screenshots in debug builds

    internal fun demo(state: String) {
        when {
            state.startsWith("ruler:") -> CameraControl.entries.firstOrNull { it.name == state.removePrefix("ruler:") }?.let { tapped(it) }
            state == "arc" -> { setArc(true); arc.drag(-60 * d) }
            state == "panel" -> panel.open(true)
            state == "toast" -> say(R.string.preview_set_exposure)
            state == "unavailable" -> say(R.string.preview_update_computer)
        }
    }

    companion object {
        private const val ROTATE_MS = 320
        private const val SLOT_MS = 200
        private const val GLIDE_MS = 280
        private const val TOAST_MS = 2500L
        private const val HINT_MS = 1000L
        private const val LIVE_MS = 250L
        private const val ARC_LINGER_MS = 1200L
        private const val DISABLED_ALPHA = 0.4f
        private const val ROW_H = 60f
        private const val ROW_BOTTOM = 12f
        private const val ROW_SIDE = 8f
        private const val ROW_GAP = 6f
        private const val RULER_H = RulerView.HEIGHT
        private const val MARGIN = 16f
        private const val FLIP_GAP = 10f
        private const val SLOT_LIFT = 8f

        internal fun controlName(control: CameraControl): Int = when (control) {
            CameraControl.EV -> R.string.preview_ev
            CameraControl.ISO -> R.string.preview_iso
            CameraControl.SHUTTER -> R.string.preview_shutter
            CameraControl.WB -> R.string.preview_wb
            CameraControl.FOCUS -> R.string.preview_focus
        }

        internal fun wbDialName(wbDial: WbDial): Int = when (wbDial) {
            WbDial.KELVIN -> R.string.preview_wb_temperature
            WbDial.TINT -> R.string.preview_wb_tint
        }

        internal fun focusRowString(r: ControlReading): Int = when {
            r.auto -> R.string.preview_af
            r.point -> R.string.preview_tap
            !r.manual -> R.string.preview_hold
            else -> R.string.preview_mf
        }

        internal fun autoLabelString(r: ControlReading, control: CameraControl? = null): Int = when {
            r.auto -> R.string.preview_auto
            control == CameraControl.EV -> R.string.preview_reset
            r.point -> R.string.preview_tap
            !r.manual -> R.string.preview_hold
            else -> R.string.preview_manual
        }

        // Neutral stop value a double tap glides back to (EV and WB tint only).
        internal fun dialResetValue(control: CameraControl, wbDial: WbDial = WbDial.KELVIN): Double? = when {
            control == CameraControl.EV -> 0.0
            control == CameraControl.WB && wbDial == WbDial.TINT -> 0.0
            else -> null
        }

        // Routes a ruler pick to tint when the WB ruler is switched to tint.
        internal fun applyDialPick(controls: CameraControls, control: CameraControl, wbDial: WbDial, value: Double) {
            if (control == CameraControl.WB && wbDial == WbDial.TINT) controls.setWbTint(value)
            else controls.set(control, value)
        }
    }

    internal enum class WbDial { KELVIN, TINT }
}
