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

    /** How Preview's own layout turns: with the phone (Auto), or pinned to one way up. [held] is the pinned turn, anticlockwise from upright. */
    enum class Turn(val held: Int?) { AUTO(null), PORTRAIT(0), LANDSCAPE_LEFT(90), LANDSCAPE_RIGHT(270) }

    /** Plain key-value storage, so tests need no Android. */
    interface Store {
        fun getBoolean(key: String, default: Boolean): Boolean
        fun putBoolean(key: String, value: Boolean)
        fun getInt(key: String, default: Int): Int
        fun putInt(key: String, value: Int)
    }

    fun interface Listener {
        /** Something in the panel changed; read the new values here. */
        fun changed(options: PreviewOptions)
    }

    private val listeners = mutableListOf<Listener>()

    fun isOn(toggle: Toggle): Boolean = store.getBoolean(toggle.key, false)
    fun set(toggle: Toggle, on: Boolean) = put(toggle.key, on)

    /** Which guides Guides draws; all on until turned off. */
    fun isGuideOn(guide: Guide): Boolean = store.getBoolean(guideKey(guide), true)
    fun setGuide(guide: Guide, on: Boolean) = put(guideKey(guide), on)

    /** The guides to draw now: none when Guides is off. */
    fun guides(): Set<Guide> = if (isOn(Toggle.GUIDES)) Guide.entries.filterTo(mutableSetOf(), ::isGuideOn) else emptySet()

    var hand: Hand
        get() = if (store.getBoolean(KEY_LEFT_HAND, false)) Hand.LEFT else Hand.RIGHT
        set(value) = put(KEY_LEFT_HAND, value == Hand.LEFT)

    var turn: Turn
        get() = Turn.entries.getOrElse(store.getInt(KEY_TURN, 0)) { Turn.AUTO }
        set(value) {
            if (value == turn) return
            store.putInt(KEY_TURN, value.ordinal)
            listeners.toList().forEach { it.changed(this) }
        }

    /** Fill crops the picture to the screen; Fit (the default) shows all of it. */
    var fill: Boolean
        get() = store.getBoolean(KEY_FILL, false)
        set(value) = put(KEY_FILL, value)

    var gpuPass: Boolean
        get() = BuildConfig.BUILD_TYPE != "dev" || store.getBoolean(KEY_GPU_PASS, true)
        set(value) {
            if (value != gpuPass && BuildConfig.BUILD_TYPE == "dev") put(KEY_GPU_PASS, value)
        }

    // Require a 2 s hold on the flip button before switching camera; on by default.
    var holdToFlip: Boolean
        get() = store.getBoolean(KEY_HOLD_TO_FLIP, true)
        set(value) {
            if (value == holdToFlip) return
            put(KEY_HOLD_TO_FLIP, value)
        }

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
        private const val KEY_TURN = "preview_turn"
        private const val KEY_GPU_PASS = "preview_gpu_pass"
        private const val KEY_HOLD_TO_FLIP = "preview_hold_to_flip"

        private fun guideKey(guide: Guide) = "preview_guide_" + guide.name.lowercase()

        fun of(prefs: SharedPreferences) = PreviewOptions(object : Store {
            override fun getBoolean(key: String, default: Boolean) = prefs.getBoolean(key, default)
            override fun putBoolean(key: String, value: Boolean) { prefs.edit { putBoolean(key, value) } }
            override fun getInt(key: String, default: Int) = prefs.getInt(key, default)
            override fun putInt(key: String, value: Int) { prefs.edit { putInt(key, value) } }
        })
    }
}
