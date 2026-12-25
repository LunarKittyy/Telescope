package com.telescope

import android.view.View
import android.view.ViewStub

// A part of a screen that's mostly not needed: made the first time it shows, so opening the screen doesn't wait for it
class LateView(private val stub: ViewStub, private val made: (View) -> Unit = {}) {
    private var view: View? = null

    val shown: Boolean get() = view?.visibility == View.VISIBLE

    /** The view while it shows, null when it doesn't. */
    fun <T : View> show(on: Boolean): T? {
        if (on && view == null) view = stub.inflate().also(made)
        view?.visibility = if (on) View.VISIBLE else View.GONE
        @Suppress("UNCHECKED_CAST")
        return if (on) view as T else null
    }
}
