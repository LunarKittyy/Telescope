package com.telescope

import android.content.Context
import android.graphics.Canvas
import android.graphics.Paint
import android.graphics.RectF
import android.os.Handler
import android.os.Looper
import android.util.AttributeSet
import android.view.View
import kotlin.math.abs
import kotlin.math.max

/**
 * Preview's light overlay: framing guides and the level, drawn over the picture's box like the desktop's Cinema tools (white
 * lines with a faint dark edge, the level turning green when level). It never takes a touch.
 *
 * Wiring: put it over the TextureView, same size. Call [setPictureBox] with `GuideGeometry.pictureBox(w, h, transform)` whenever
 * PreviewTransform is applied, [setGuides] from the cog panel, and for the level make a [LevelDriver] on it. Turning either on or
 * off fades over about 150 ms.
 */
class PreviewOverlayView @JvmOverloads constructor(context: Context, attrs: AttributeSet? = null) : View(context, attrs) {
    private val density = resources.displayMetrics.density
    private val dial = context.dialFormat()
    private var box: GuideGeometry.Box? = null
    private var transform: PreviewTransform.Result? = null
    private var guides: Set<Guide> = emptySet()
    private var segments = FloatArray(0)
    private var level: LevelMath.Shown? = null
    private var levelOn = false
    private var lastFocus: Pair<Float, Float>? = null
    private var label = ""
    private var labelTenths = Int.MIN_VALUE

    private val guideFade = Spring.settling(FADE_MS)
    private val levelFade = Spring.settling(FADE_MS)
    private val focusFade = Spring.settling(FADE_MS)
    private val frames = Frames(this, ::onFrame)

    private val line = Paint(Paint.ANTI_ALIAS_FLAG).apply { style = Paint.Style.STROKE; strokeCap = Paint.Cap.BUTT }
    private val text = Paint(Paint.ANTI_ALIAS_FLAG).apply { textSize = 11f * density; textAlign = Paint.Align.LEFT }
    private val plate = Paint(Paint.ANTI_ALIAS_FLAG).apply { color = BLACK }
    private val marks = FloatArray(12)
    private val plateRect = RectF()
    private val focusRect = RectF()

    init {
        importantForAccessibility = IMPORTANT_FOR_ACCESSIBILITY_NO
        isClickable = false
        isFocusable = false
    }

    private var sensorTurn = 0.0
    private var displayTurn = 0.0
    private var frontCamera = false

    /** How the camera's frame turns to the screen (sensor turn, display turn, and front lens mirror), for the level. */
    fun setPictureTurn(sensorOrientation: Int, displayDegrees: Float = 0f, front: Boolean = false) {
        sensorTurn = sensorOrientation.toDouble()
        displayTurn = displayDegrees.toDouble()
        frontCamera = front
        invalidate()
    }

    private var pinned: Int? = null
    private var pinnedLevel = false

    /** Preview's layout is pinned to a way up (anticlockwise from upright) instead of turning with the phone, or null for Auto. The gauge follows it. */
    fun setPinnedTurn(held: Int?) {
        pinned = held
        invalidate()
    }

    fun setPictureBox(box: GuideGeometry.Box?) {
        this.box = box
        segments = if (box == null) FloatArray(0) else GuideGeometry.segments(lastGuides, box)
        invalidate()
    }

    // Stores Preview's transform so the focus marker tracks rotation and fit changes.
    fun setPictureTransform(transform: PreviewTransform.Result?) {
        this.transform = transform
        invalidate()
    }

    // Held focus point (0..1) in the upright picture, or null when focus leaves point.
    fun setFocusPoint(point: Pair<Float, Float>?) {
        if (point != null) lastFocus = point
        focusFade.target = if (point != null) 1f else 0f
        if (!Motion.on()) focusFade.snap(focusFade.target)
        if (!focusFade.atRest) frames.start()
        invalidate()
    }

    private var lastGuides: Set<Guide> = emptySet()  // what fades out keeps drawing until it's gone

    fun setGuides(guides: Set<Guide>) {
        this.guides = guides
        if (guides.isNotEmpty()) lastGuides = guides
        segments = box?.let { GuideGeometry.segments(lastGuides, it) } ?: FloatArray(0)
        guideFade.target = if (guides.isEmpty()) 0f else 1f
        if (!Motion.on()) guideFade.snap(guideFade.target)
        frames.start()
        invalidate()
    }

    /** The level shows or hides; [LevelDriver] feeds it. */
    fun setLevelOn(on: Boolean) {
        levelOn = on
        levelFade.target = if (on && level != null) 1f else 0f
        if (!Motion.on()) levelFade.snap(levelFade.target)
        frames.start()
        invalidate()
    }

    /** The newest reading of the level, or null when there is none (no sensor, camera pointing up or down, readings gone quiet). */
    fun showLevel(shown: LevelMath.Shown?) {
        if (shown != null) level = shown
        levelFade.target = if (levelOn && shown != null) 1f else 0f
        if (!Motion.on()) levelFade.snap(levelFade.target)
        if (!levelFade.atRest) frames.start()
        invalidate()
    }

    private fun onFrame(seconds: Float): Boolean {
        guideFade.step(seconds)
        levelFade.step(seconds)
        focusFade.step(seconds)
        invalidate()
        return !(guideFade.atRest && levelFade.atRest && focusFade.atRest)
    }

    override fun onDraw(canvas: Canvas) {
        val box = box ?: return
        if (guideFade.value > 0f && segments.isNotEmpty()) drawGuides(canvas, guideFade.value)
        val shown = level
        if (levelFade.value > 0f && shown != null) drawLevel(canvas, box, shown, levelFade.value)
        val focus = lastFocus
        val t = transform
        if (focusFade.value > 0f && focus != null && t != null) drawFocusPoint(canvas, t, focus, focusFade.value)
    }

    private fun drawFocusPoint(canvas: Canvas, t: PreviewTransform.Result, point: Pair<Float, Float>, fade: Float) {
        val w = t.window
        if (point.first !in w.left..(w.left + w.scale) || point.second !in w.top..(w.top + w.scale)) return
        val (cx, cy) = PreviewTransform.toView(point.first, point.second, width.toFloat(), height.toFloat(), t)
        val half = FOCUS_HALF_DP * density
        val radius = FOCUS_RADIUS_DP * density
        focusRect.set(cx - half, cy - half, cx + half, cy + half)
        line.color = BLACK
        line.alpha = (110 * fade).toInt()
        line.strokeWidth = 3.5f * density
        canvas.drawRoundRect(focusRect, radius, radius, line)
        line.color = WHITE
        line.alpha = (225 * fade).toInt()
        line.strokeWidth = 1.5f * density
        canvas.drawRoundRect(focusRect, radius, radius, line)
    }

    private fun drawGuides(canvas: Canvas, fade: Float) {
        // A faint dark edge under a thin white line, like paint_guides
        line.color = BLACK
        line.alpha = (70 * fade).toInt()
        line.strokeWidth = 3f * density
        canvas.drawLines(segments, line)
        line.color = WHITE
        line.alpha = (150 * fade).toInt()
        line.strokeWidth = 1f * density
        canvas.drawLines(segments, line)
    }

    private fun drawLevel(canvas: Canvas, box: GuideGeometry.Box, shown: LevelMath.Shown, fade: Float) {
        // The gauge is drawn the way the phone is held: turned by the quarter the horizon sits at, so its ticks and number
        // run along the screen edges that are the person's left and right, and the line is level with the real horizon
        val onScreen = LevelMath.onScreen(shown.roll, sensorTurn, frontCamera, displayTurn)
        // Pinned, the gauge keeps its way up and the line shows the horizon's real tilt from it, level only near that way up
        val quarter = pinned ?: LevelMath.quarter(onScreen)
        val half = LevelMath.halfLine(box, quarter)
        val cx = box.centreX
        val cy = box.centreY
        val gap = 8f * density
        val mark = max(16f * density, half * 0.18f)
        val off = LevelMath.wrap(onScreen - quarter)
        val a = Math.toRadians(off)
        val dx = (half * Math.cos(a)).toFloat()
        val dy = (half * Math.sin(a)).toFloat()
        marks[0] = cx - half - gap - mark; marks[1] = cy; marks[2] = cx - half - gap; marks[3] = cy
        marks[4] = cx + half + gap; marks[5] = cy; marks[6] = cx + half + gap + mark; marks[7] = cy
        marks[8] = cx - dx; marks[9] = cy - dy; marks[10] = cx + dx; marks[11] = cy + dy
        canvas.save()
        canvas.rotate(quarter.toFloat(), cx, cy)
        val isLevel = if (pinned == null) shown.level else (abs(off) < if (pinnedLevel) LevelMath.LEAVE else LevelMath.SNAP).also { pinnedLevel = it }
        val colour = if (isLevel) GREEN else WHITE
        val colourAlpha = if (isLevel) 255 else 225
        // A dark edge under the colour, like paint_level
        line.color = BLACK
        line.alpha = (110 * fade).toInt()
        line.strokeWidth = 4f * density
        canvas.drawLines(marks, line)
        line.color = colour
        line.alpha = (colourAlpha * fade).toInt()
        line.strokeWidth = 2f * density
        canvas.drawLines(marks, line)
        val deviation = if (pinned == null) shown.deviation else off
        val tenths = Math.round(abs(deviation) * 10.0).toInt()
        if (tenths != labelTenths) { labelTenths = tenths; label = dial.degrees(tenths) }
        val x = cx + half + 8f * density
        val y = cy - 8f * density
        val w = text.measureText(label)
        val fm = text.fontMetrics
        plateRect.set(x - 4f * density, y + fm.ascent - 2f * density, x + w + 4f * density, y + fm.descent + 2f * density)
        plate.alpha = (130 * fade).toInt()
        canvas.drawRoundRect(plateRect, 3f * density, 3f * density, plate)
        text.color = colour
        text.alpha = (colourAlpha * fade).toInt()
        canvas.drawText(label, x, y, text)
        canvas.restore()
    }

    private companion object {
        const val WHITE = 0xFFFFFFFF.toInt()
        const val BLACK = 0xFF000000.toInt()
        const val GREEN = 0xFF5AE178.toInt()  // LEVEL_GREEN, 90 225 120
        const val FADE_MS = 150
        const val FOCUS_HALF_DP = 18f
        const val FOCUS_RADIUS_DP = 4f
    }
}

/**
 * Feeds the level from the phone's motion sensor, through the same [SensorFeed] /v1/sensors reads (PhoneSensors), so there is no
 * second listener. The sensor runs only between [start] and [stop], and is read about 30 times a second. Main thread only.
 *
 * Wiring: `CameraStreamService` exposes its `sensors` (the PhoneSensors it already makes); `LevelDriver(sensors, overlay)`;
 * [start] when Level goes on and [stop] when it goes off, and in `onStop`. Ask [available] first: it is false for an external
 * camera and on a phone with no motion sensor, and the toggle should say so.
 */
class LevelDriver(
    private val feed: SensorFeed,
    private val view: PreviewOverlayView,
    private val clock: () -> Long = System::nanoTime,
) {
    private val handler = Handler(Looper.getMainLooper())
    private val tracker = LevelTracker()
    private var handle: SensorHandle? = null

    val available: Boolean get() = SensorKinds.ORIENTATION in feed.available()

    val running: Boolean get() = handle != null

    fun start() {
        if (handle != null) return
        val started = feed.start(setOf(SensorKinds.ORIENTATION))
        if (started.kinds.isEmpty()) { feed.stop(started); return }
        handle = started
        view.setLevelOn(true)
        handler.post(poll)
    }

    fun stop() {
        handler.removeCallbacks(poll)
        handle?.let(feed::stop)
        handle = null
        tracker.reset()
        view.setLevelOn(false)
    }

    private val poll = object : Runnable {
        override fun run() {
            if (handle == null) return
            val reading = feed.latest()[SensorKinds.ORIENTATION]
            val roll = reading?.values?.getOrNull(0)?.takeIf { !it.isNaN() }?.toDouble()
            view.showLevel(tracker.poll(reading?.seq, roll, clock() / 1e9))
            handler.postDelayed(this, POLL_MS)
        }
    }

    private companion object {
        const val POLL_MS = 33L  // the sensor's own rate (PhoneSensors.MOTION_US)
    }
}
