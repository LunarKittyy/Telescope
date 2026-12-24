package com.telescope

import android.graphics.Rect
import android.os.Bundle
import android.view.KeyEvent
import android.view.View
import android.widget.Button
import android.widget.SeekBar
import android.widget.ToggleButton
import androidx.core.view.AccessibilityDelegateCompat
import androidx.core.view.ViewCompat
import androidx.core.view.accessibility.AccessibilityNodeInfoCompat
import androidx.core.view.accessibility.AccessibilityNodeInfoCompat.AccessibilityActionCompat

// What a hand-drawn control is to someone who can't see it or can't touch the screen: TalkBack only knows the stock widgets by itself

/** A button to TalkBack, or a toggle that says whether it's [on]. [box] is where it's drawn, in its own coordinates, when that isn't all of it. */
internal fun View.speaksAsButton(box: (() -> Rect)? = null, on: (() -> Boolean)? = null) = describe { info ->
    box?.invoke()?.let { drawn ->
        val at = IntArray(2).also(::getLocationOnScreen)
        info.setBoundsInScreen(drawn.apply { offset(at[0], at[1]) })
    }
    info.className = (if (on == null) Button::class.java else ToggleButton::class.java).name
    if (on != null) {
        info.isCheckable = true
        info.isChecked = on()
    }
}

/** A slider to TalkBack and to the arrow keys: [value] is read out, and [step] moves one stop up (1) or down (-1) and gives what it says then. */
internal fun View.speaksAsSlider(value: () -> CharSequence, movable: () -> Boolean, step: (Int) -> CharSequence?) {
    fun move(by: Int): Boolean {
        val said = (if (movable()) step(by) else null) ?: return false
        announceForAccessibility(said)
        return true
    }
    isFocusable = true
    describe(act = { action ->
        when (action) {
            AccessibilityNodeInfoCompat.ACTION_SCROLL_FORWARD -> move(1)
            AccessibilityNodeInfoCompat.ACTION_SCROLL_BACKWARD -> move(-1)
            else -> false
        }
    }) { info ->
        info.className = SeekBar::class.java.name
        info.stateDescription = value()
        if (movable()) {
            info.addAction(AccessibilityActionCompat.ACTION_SCROLL_FORWARD)
            info.addAction(AccessibilityActionCompat.ACTION_SCROLL_BACKWARD)
        }
    }
    setOnKeyListener { _, key, event ->
        val by = when (key) {
            KeyEvent.KEYCODE_DPAD_RIGHT, KeyEvent.KEYCODE_PLUS -> 1
            KeyEvent.KEYCODE_DPAD_LEFT, KeyEvent.KEYCODE_MINUS -> -1
            else -> return@setOnKeyListener false
        }
        movable() && (event.action != KeyEvent.ACTION_DOWN || move(by))
    }
}

private fun View.describe(act: (Int) -> Boolean = { false }, fill: (AccessibilityNodeInfoCompat) -> Unit) =
    ViewCompat.setAccessibilityDelegate(this, object : AccessibilityDelegateCompat() {
        override fun onInitializeAccessibilityNodeInfo(host: View, info: AccessibilityNodeInfoCompat) {
            super.onInitializeAccessibilityNodeInfo(host, info)
            fill(info)
        }

        override fun performAccessibilityAction(host: View, action: Int, args: Bundle?): Boolean =
            act(action) || super.performAccessibilityAction(host, action, args)
    })
