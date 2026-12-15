package com.telescope

import android.content.SharedPreferences
import androidx.core.content.edit

// Preview's cog panel settings, remembered in the phone's prefs. Drawing peaking, guides and the rest listens here.
class PreviewOptions(private val store: Store) {

    enum class Toggle(val key: String) {
        PEAKING("preview_peaking"),
        MAGNIFY("preview_magnify"),
        GUIDES("preview_guides"),
        LEVEL("preview_level"),
        ZEBRAS("preview_zebras"),
    }

    enum class Hand { RIGHT, LEFT }

    /** Plain key-value storage, so tests need no Android. */
    interface Store {
        fun getBoolean(key: String, default: Boolean): Boolean
        fun putBoolean(key: String, value: Boolean)
    }

    fun interface Listener {
        /** Something in the panel changed; read the new values here. */
        fun changed(options: PreviewOptions)
    }

    private val listeners = mutableListOf<Listener>()

    fun isOn(toggle: Toggle): Boolean = store.getBoolean(toggle.key, false)
    fun set(toggle: Toggle, on: Boolean) = put(toggle.key, on)

    var hand: Hand
        get() = if (store.getBoolean(KEY_LEFT_HAND, false)) Hand.LEFT else Hand.RIGHT
        set(value) = put(KEY_LEFT_HAND, value == Hand.LEFT)

    /** Fill crops the picture to the screen; Fit (the default) shows all of it. */
    var fill: Boolean
        get() = store.getBoolean(KEY_FILL, false)
        set(value) = put(KEY_FILL, value)

    fun addListener(listener: Listener) { listeners += listener }
    fun removeListener(listener: Listener) { listeners -= listener }

    private fun put(key: String, value: Boolean) {
        if (store.getBoolean(key, false) == value && store.getBoolean(key, true) == value) return
        store.putBoolean(key, value)
        listeners.toList().forEach { it.changed(this) }
    }

    companion object {
        private const val KEY_LEFT_HAND = "preview_left_hand"
        private const val KEY_FILL = "preview_fill"

        fun of(prefs: SharedPreferences) = PreviewOptions(object : Store {
            override fun getBoolean(key: String, default: Boolean) = prefs.getBoolean(key, default)
            override fun putBoolean(key: String, value: Boolean) { prefs.edit { putBoolean(key, value) } }
        })
    }
}
