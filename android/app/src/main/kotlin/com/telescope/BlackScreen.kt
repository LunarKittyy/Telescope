package com.telescope

import android.os.SystemClock
import android.view.MotionEvent
import android.view.View
import android.view.ViewGroup
import android.view.WindowManager
import android.view.accessibility.AccessibilityNodeInfo
import android.widget.TextView
import androidx.activity.OnBackPressedCallback
import androidx.appcompat.app.AppCompatActivity
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.WindowInsetsControllerCompat

// Covers the main screen in pure black while the stream keeps going, so the app stays in front with the screen on.
// Only the window changes (bars, brightness); the camera and encoder never hear about it.
class BlackScreen(private val activity: AppCompatActivity, private val status: () -> CharSequence) {
    private val state = BlackScreenState()
    private val content: ViewGroup = activity.findViewById(android.R.id.content)
    private val overlay: View = activity.layoutInflater.inflate(R.layout.black_screen, content, false)
    private val hint: View = overlay.findViewById(R.id.blackHint)
    private val hintStatus: TextView = overlay.findViewById(R.id.blackStatus)
    private val fadeHint = Runnable {
        state.hintGone()
        // Android raises this to the lowest brightness the screen allows; the screen stays on (FLAG_KEEP_SCREEN_ON)
        hint.animate().alpha(0f).setDuration(FADE_MS).withEndAction { setBrightness(WindowManager.LayoutParams.BRIGHTNESS_OVERRIDE_OFF) }
    }
    private val back = object : OnBackPressedCallback(false) {
        override fun handleOnBackPressed() = leave()
    }
    private var swallowing = false
    val black get() = state.black
    private val hidden = mutableMapOf<View, Int>()  // the main screen's views TalkBack skips while black

    init {
        // The surface is black in every look; only the hint's colour comes from the look (Light borrows Dark's, as its own would vanish on black)
        val hintColour = android.view.ContextThemeWrapper(activity, Look.current(activity).overVideo.theme).attrColor(R.attr.tsDis)
        overlay.findViewById<TextView>(R.id.blackHintText).setTextColor(hintColour)
        hintStatus.setTextColor(hintColour)
        overlay.visibility = View.GONE
        overlay.setOnClickListener {
            if (state.tap(SystemClock.uptimeMillis()) == BlackScreenState.Tap.Wake) leave() else showHint()
        }
        content.addView(overlay)
        activity.onBackPressedDispatcher.addCallback(activity, back)
    }

    fun enter() {
        if (state.black) return
        state.enter()
        overlay.visibility = View.VISIBLE
        back.isEnabled = true
        hideBars()
        hideUnderneath()
        showHint()
    }

    // The app is back in front (after Home or the power button): it is still black until tapped, with the bars hidden again and the hint to say so
    fun resume() {
        if (!state.black) return
        hideBars()
        showHint()
    }

    private fun hideBars() = bars().apply {
        systemBarsBehavior = WindowInsetsControllerCompat.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE
        hide(WindowInsetsCompat.Type.systemBars())
    }

    fun leave() {
        if (overlay.visibility == View.GONE) return
        state.leave()
        overlay.visibility = View.GONE
        overlay.removeCallbacks(fadeHint)
        hint.animate().cancel()
        back.isEnabled = false
        bars().show(WindowInsetsCompat.Type.systemBars())
        setBrightness(WindowManager.LayoutParams.BRIGHTNESS_OVERRIDE_NONE)
        hidden.forEach { (view, was) -> view.importantForAccessibility = was }
        hidden.clear()
    }


    // Whole gestures that start just after a double tap woke the screen are dropped, so a third tap can't press Stop
    fun swallow(ev: MotionEvent): Boolean {
        if (ev.actionMasked == MotionEvent.ACTION_DOWN) swallowing = state.justWoke(SystemClock.uptimeMillis())
        return swallowing
    }

    // After Android built the screen again the status only follows once the service answers
    fun showStatus() {
        if (state.black && hintStatus.text.toString() != status().toString()) hintStatus.text = status()
    }

    private fun showHint() {
        showStatus()
        hint.animate().cancel()
        hint.alpha = 1f
        setBrightness(WindowManager.LayoutParams.BRIGHTNESS_OVERRIDE_NONE)  // dims again once the hint has faded, so it stays readable
        overlay.removeCallbacks(fadeHint)
        overlay.postDelayed(fadeHint, BlackScreenState.HINT_MS)
    }

    // TalkBack would otherwise still reach Stop and the rest under the black, so it only finds the overlay
    private fun hideUnderneath() {
        for (i in 0 until content.childCount) {
            val view = content.getChildAt(i)
            if (view === overlay) continue
            hidden[view] = view.importantForAccessibility
            view.importantForAccessibility = View.IMPORTANT_FOR_ACCESSIBILITY_NO_HIDE_DESCENDANTS
        }
        overlay.performAccessibilityAction(AccessibilityNodeInfo.ACTION_ACCESSIBILITY_FOCUS, null)
    }

    private fun bars() = WindowCompat.getInsetsController(activity.window, activity.window.decorView)

    private fun setBrightness(value: Float) {
        val window = activity.window
        window.attributes = window.attributes.apply { screenBrightness = value }
    }

    companion object {
        private const val FADE_MS = 600L
    }
}
