package com.telescope

import android.content.Context
import android.content.SharedPreferences

// Persists settings; the lens, size and OIS the computer last picked are what the next stream opens with.
object StreamPrefs {
    private const val FILE = "telescope"

    const val KEY_LOCAL_ONLY = "local_only"
    private const val KEY_WAIT_FOR_COMPUTER = "wait_for_computer"
    private const val KEY_CAMERA_ID = "last_camera_id"
    private const val KEY_LOGICAL_ID = "last_logical_id"
    private const val KEY_WIDTH = "last_width"
    private const val KEY_HEIGHT = "last_height"
    private const val KEY_OIS = "last_ois"
    private const val KEY_APPLIED_SEQ = "applied_seq"
    private const val KEY_APPLIED_SESSION = "applied_session"

    private const val KEY_OVERDRIVE_TRIAL = "overdrive_trial"

    val DEFAULT_SELECTION = Selection("0", "", 1920, 1080, true)

    // One remembered stream selection.
    data class Selection(
        val cameraId: String,
        val logicalId: String,
        val width: Int,
        val height: Int,
        val ois: Boolean,
    )

    fun of(context: Context): SharedPreferences =
        context.getSharedPreferences(FILE, Context.MODE_PRIVATE)

    // Outlives the stream and the app: the computer ignores lens and zoom until its last command is echoed
    fun applied(context: Context): Pair<String, Long> =
        of(context).let { (it.getString(KEY_APPLIED_SESSION, "") ?: "") to it.getLong(KEY_APPLIED_SEQ, 0L) }

    fun setApplied(context: Context, session: String, seq: Long) {
        of(context).edit().putString(KEY_APPLIED_SESSION, session).putLong(KEY_APPLIED_SEQ, seq).apply()
    }

    // Still set at the next start when the app went away while Overdrive was being tried, so that isn't tried again by itself
    fun overdriveTrial(context: Context): Boolean = of(context).getBoolean(KEY_OVERDRIVE_TRIAL, false)

    @android.annotation.SuppressLint("ApplySharedPref")  // on disk before the camera opens, which may be what takes the app down
    fun setOverdriveTrial(context: Context, trying: Boolean) {
        val edit = of(context).edit().putBoolean(KEY_OVERDRIVE_TRIAL, trying)
        if (trying) edit.commit() else edit.apply()
    }

    fun localOnly(context: Context): Boolean =
        of(context).getBoolean(KEY_LOCAL_ONLY, false)

    fun setLocalOnly(context: Context, value: Boolean) {
        of(context).edit().putBoolean(KEY_LOCAL_ONLY, value).apply()
    }

    // Off by default: a stream only ever starts while the app is on screen unless this is switched on.
    fun waitForComputer(context: Context): Boolean =
        of(context).getBoolean(KEY_WAIT_FOR_COMPUTER, false)

    // Whether a preference change is the waiting switch, so the screen can follow the notification's "Stop waiting".
    fun isWaitForComputerKey(key: String?): Boolean = key == KEY_WAIT_FOR_COMPUTER

    fun setWaitForComputer(context: Context, value: Boolean) {
        of(context).edit().putBoolean(KEY_WAIT_FOR_COMPUTER, value).apply()
    }

    fun register(context: Context, listener: android.content.SharedPreferences.OnSharedPreferenceChangeListener) =
        of(context).registerOnSharedPreferenceChangeListener(listener)

    fun unregister(context: Context, listener: android.content.SharedPreferences.OnSharedPreferenceChangeListener) =
        of(context).unregisterOnSharedPreferenceChangeListener(listener)

    fun saveSelection(context: Context, selection: Selection) {
        of(context).edit()
            .putString(KEY_CAMERA_ID, selection.cameraId)
            .putString(KEY_LOGICAL_ID, selection.logicalId)
            .putInt(KEY_WIDTH, selection.width)
            .putInt(KEY_HEIGHT, selection.height)
            .putBoolean(KEY_OIS, selection.ois)
            .apply()
    }

    // Applies one change from the computer to the remembered selection, starting from the service defaults.
    @Synchronized  // server threads and the camera thread both update it
    fun updateSelection(context: Context, change: (Selection) -> Selection) {
        val current = lastSelection(context) ?: DEFAULT_SELECTION
        saveSelection(context, change(current))
    }

    // Null until the computer first picks something; callers use CameraStreamService defaults.
    fun lastSelection(context: Context): Selection? {
        val p = of(context)
        val cameraId = p.getString(KEY_CAMERA_ID, null) ?: return null
        return Selection(
            cameraId = cameraId,
            logicalId = p.getString(KEY_LOGICAL_ID, "") ?: "",
            width = p.getInt(KEY_WIDTH, 1920),
            height = p.getInt(KEY_HEIGHT, 1080),
            ois = p.getBoolean(KEY_OIS, true),
        )
    }
}
