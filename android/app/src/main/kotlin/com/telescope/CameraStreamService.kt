package com.telescope

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.graphics.ImageFormat
import android.hardware.camera2.CameraCharacteristics
import android.hardware.camera2.CameraManager
import android.hardware.camera2.CaptureRequest
import android.hardware.camera2.params.RggbChannelVector
import android.os.BatteryManager
import android.os.Binder
import android.os.Build
import android.os.IBinder
import android.os.PowerManager
import android.os.SystemClock
import android.util.Range
import androidx.core.app.NotificationCompat
import androidx.core.content.ContextCompat
import android.view.Surface
import kotlin.math.abs
import kotlin.math.ln
import kotlin.math.sqrt
import kotlinx.serialization.json.Json

data class CameraEntry(
    val id: String,
    val logicalId: String?,
    val label: String,
    val hasOis: Boolean,
    val isoMin: Int,
    val isoMax: Int,
    val shutterMinNs: Long,
    val shutterMaxNs: Long,
    val supportsManualSensor: Boolean = false,
    val supportsManualWB: Boolean = false,
    val supportsManualFocus: Boolean = false,
    val supportsAeLock: Boolean = false,
    val supportsAwbLock: Boolean = false,
    val supportsAfLock: Boolean = false,
    val minFocusDistance: Float = 0f,
    val hwLevel: String = "UNKNOWN",
    val aeCompMin: Int = -8,
    val aeCompMax: Int = 8,
    val aeCompStep: Float = 0.167f,
    val supportsFlash: Boolean = false,
    val aeFpsRanges: List<Range<Int>> = emptyList(),
    val afModes: Set<Int> = emptySet(),
    val nrModes: Set<Int> = emptySet(),
    val edgeModes: Set<Int> = emptySet(),
    val supportedSizes: List<android.util.Size> = emptyList(),  // JPEG, which Heavy streams
    val videoSizes: List<android.util.Size> = emptyList(),  // into the H.264 encoder, often with smaller ones than JPEG has; empty = not said
    val maxAfRegions: Int = 0,
    val maxAeRegions: Int = 0,
    val activeArray: SensorBox? = null,
    val zoomRatioMax: Float = 1f,     // CONTROL_ZOOM_RATIO's upper end; 1 = can't (Android 10-, physical lenses)
    val cropZoomMax: Float = 1f,      // SCALER_CROP_REGION's max zoom; 1 = the crop can't be set on this camera
    val freeformCrop: Boolean = false, // the crop can sit off-centre
    val lensZooms: List<Float> = emptyList(), // a multi-lens camera's zoom ratios where another lens takes over
    val highSpeed: List<HighSpeedMode> = emptyList(),  // constrained high speed (slow motion) modes, as the lens lists them
    val overdrive: List<OverdriveSize> = emptyList(),  // what Overdrive adds with them; empty = nothing past the usual rates
    val facing: String = "",  // LensLabel.BACK, FRONT or EXTERNAL
    val focalMm: Int = 0,      // 35 mm equivalent; 0 = not known
    val lensKind: String = "", // LensLabel.PHYSICAL for one lens of a multi-lens camera, AUTO for the camera itself
    val sensorOrientation: Int = 0,  // SENSOR_ORIENTATION: the clockwise turn that makes the picture upright on the screen
    val capabilities: List<String> = emptyList(),  // REQUEST_AVAILABLE_CAPABILITIES by name, sorted
    val focusCalibration: String = "",  // LENS_INFO_FOCUS_DISTANCE_CALIBRATION: "uncalibrated", "approximate" or "calibrated"
    val hyperfocal: Float = 0f,  // LENS_INFO_HYPERFOCAL_DISTANCE in diopters; 0 = not said
    val postRawBoostMax: Int = 100,  // CONTROL_POST_RAW_SENSITIVITY_BOOST_RANGE's top in percent; 100 = no boost
) {
    // What the lens can stream with this codec
    fun sizesFor(codec: String): List<android.util.Size> =
        if (codec == H264Stream.CODEC_H264) videoSizes.ifEmpty { supportedSizes } else supportedSizes

    // The size to keep as picked for w x h: any the lens streams with one codec or the other
    fun pickSize(w: Int, h: Int): Pair<Int, Int> =
        CameraRequestSelection.closestSize(w, h, (supportedSizes + videoSizes).map { it.width to it.height }.distinct())
}

// The sensor's active pixel array (SENSOR_INFO_ACTIVE_ARRAY_SIZE), kept free of android.graphics.Rect so
// the metering math runs in JVM tests.
data class SensorBox(val left: Int, val top: Int, val width: Int, val height: Int)

// Pure Camera2 request-parameter selection logic; no device/service state for JVM testability
object CameraRequestSelection {
    /** Low light lets auto exposure slow the camera down to this when the phone has a range that stops there. */
    const val LOW_LIGHT_MIN_FPS = 10

    // Picks advertised FPS range closest to target; prefers ranges containing target.
    // lowLight: a range that tops out at the target but lets auto exposure stretch each frame in a dark room, instead
    // of the fixed one that holds the rate and darkens the picture. Falls back to the usual pick when there's none.
    fun pickAeFpsRange(available: List<Range<Int>>, target: Int, lowLight: Boolean = false): Range<Int>? =
        pickAeFpsIndex(available.map { it.lower to it.upper }, target, lowLight)?.let { available[it] }

    /** Whether the camera can be held to fps: a range that tops out there (see [pickAeFpsIndex]). */
    fun capsAt(ranges: List<Pair<Int, Int>>, fps: Int): Boolean = ranges.any { it.second == fps && it.first <= fps }

    /** [pickAeFpsRange] on (lower, upper) pairs, so it runs as a JVM test: the index of the range to use. */
    fun pickAeFpsIndex(ranges: List<Pair<Int, Int>>, target: Int, lowLight: Boolean = false): Int? {
        if (ranges.isEmpty()) return null
        val all = ranges.indices
        if (lowLight) {
            // Only ranges that top out at the target: one that goes past it would run faster than asked in bright light
            val stretch = all.filter { val (lo, hi) = ranges[it]; hi == target && lo < target }
            stretch.filter { ranges[it].first >= LOW_LIGHT_MIN_FPS }.minByOrNull { ranges[it].first }?.let { return it }
            // Many phones only offer one that goes lower (5 to 30, say): still better than holding the rate in the dark
            stretch.maxByOrNull { ranges[it].first }?.let { return it }
        }
        // One that tops out at the target first: a range going past it lets the camera run faster than asked
        all.filter { ranges[it].second == target && ranges[it].first <= target }
            .maxByOrNull { ranges[it].first }?.let { return it }
        val containing = all.filter { target in ranges[it].first..ranges[it].second }
        if (containing.isNotEmpty()) return containing.maxByOrNull { ranges[it].first }
        return all.minByOrNull { kotlin.math.abs(ranges[it].second - target) }
    }

    // Chooses AF mode; prefers CONTINUOUS_VIDEO, falls back to PICTURE, AUTO, OFF
    fun pickAfMode(available: Set<Int>, wantContinuousVideo: Boolean): Int {
        if (wantContinuousVideo && CaptureRequest.CONTROL_AF_MODE_CONTINUOUS_VIDEO in available)
            return CaptureRequest.CONTROL_AF_MODE_CONTINUOUS_VIDEO
        return when {
            CaptureRequest.CONTROL_AF_MODE_CONTINUOUS_PICTURE in available ->
                CaptureRequest.CONTROL_AF_MODE_CONTINUOUS_PICTURE
            CaptureRequest.CONTROL_AF_MODE_AUTO in available -> CaptureRequest.CONTROL_AF_MODE_AUTO
            else -> CaptureRequest.CONTROL_AF_MODE_OFF
        }
    }

    fun pickNrMode(available: Set<Int>, requested: Int): Int? = pickMode(
        available, requested,
        listOf(CaptureRequest.NOISE_REDUCTION_MODE_FAST, CaptureRequest.NOISE_REDUCTION_MODE_OFF)
    )

    fun pickEdgeMode(available: Set<Int>, requested: Int): Int? = pickMode(
        available, requested,
        listOf(CaptureRequest.EDGE_MODE_FAST, CaptureRequest.EDGE_MODE_OFF)
    )

    private fun pickMode(available: Set<Int>, requested: Int, fallbacks: List<Int>): Int? {
        if (available.isEmpty()) return null
        if (requested in available) return requested
        return fallbacks.firstOrNull { it in available }
    }

    // The metering region for a point picked in the stream frame (x, y in 0..1), as left, top, width,
    // height in request coordinates. The stream is the centre crop of `area` (the active array, or the
    // zoom crop) to the stream's aspect ratio (no JPEG rotation is applied), so points map through that
    // crop. size is the square's side as a fraction of the visible frame's shorter side.
    fun meteringRect(x: Float, y: Float, size: Float, area: SensorBox, streamW: Int, streamH: Int): IntArray {
        val (visLeft, visTop, visW, visH) = visibleFrame(area, streamW, streamH)
        val cx = visLeft + x.coerceIn(0f, 1f) * visW
        val cy = visTop + y.coerceIn(0f, 1f) * visH
        val side = (size.coerceIn(0.02f, 1f) * minOf(visW, visH)).coerceAtLeast(1f)
        // Kept inside what the stream shows, which is inside the array.
        val left = (cx - side / 2f).coerceIn(visLeft, visLeft + visW - side)
        val top = (cy - side / 2f).coerceIn(visTop, visTop + visH - side)
        return intArrayOf(left.toInt(), top.toInt(), side.toInt(), side.toInt())
    }

    // The lens whose own settings a request needs, as its crop goes there; only a request made for that lens has them
    fun physicalSettingsId(cam: CameraEntry): String? = if (cam.logicalId != null && cam.cropZoomMax > 1f) cam.id else null

    // The lens settings copy a control must also go into: it starts from the template and wins over the logical request for the keys the lens takes
    fun <K> physicalKeyTarget(cam: CameraEntry, lensKeys: Set<K>, key: K): String? =
        physicalSettingsId(cam)?.takeIf { key in lensKeys }

    // SCALER_CROP_REGION for phone-side zoom: 1/crop of the visible frame, centred on (cx, cy) in 0..1 of
    // it and kept inside it. Stream-shaped, so the camera crops nothing more to fit the output.
    fun cropRect(area: SensorBox, crop: Float, cx: Float, cy: Float, streamW: Int, streamH: Int): SensorBox {
        val (visLeft, visTop, visW, visH) = visibleFrame(area, streamW, streamH)
        val w = visW / crop.coerceAtLeast(1f)
        val h = visH / crop.coerceAtLeast(1f)
        val left = (visLeft + cx * visW - w / 2f).coerceIn(visLeft, visLeft + visW - w)
        val top = (visTop + cy * visH - h / 2f).coerceIn(visTop, visTop + visH - h)
        return SensorBox(left.toInt(), top.toInt(), w.toInt(), h.toInt())
    }

    // What a reported SCALER_CROP_REGION shows, as the `zoom` control's ratio, crop, x and y (cropRect undone): the stream-shaped
    // middle of `rect`, which is what the camera outputs, within that of `area`. A null rect is the whole view.
    fun shareOf(area: SensorBox, rect: SensorBox?, ratio: Float, streamW: Int, streamH: Int): FloatArray {
        val zoom = ratio.coerceAtLeast(1f)
        if (rect == null || rect.width <= 0 || rect.height <= 0) return floatArrayOf(zoom, 1f, 0.5f, 0.5f)
        val (visLeft, visTop, visW, visH) = visibleFrame(area, streamW, streamH)
        val (left, top, w, h) = visibleFrame(rect, streamW, streamH)
        val x = ((left + w / 2f - visLeft) / visW).coerceIn(0f, 1f)
        val y = ((top + h / 2f - visTop) / visH).coerceIn(0f, 1f)
        return floatArrayOf(zoom, (visW / w).coerceAtLeast(1f), x, y)
    }

    // The centre crop of `area` to the stream's aspect ratio: left, top, width, height.
    private fun visibleFrame(area: SensorBox, streamW: Int, streamH: Int): FloatArray {
        val areaAspect = area.width.toFloat() / area.height
        val streamAspect = if (streamW > 0 && streamH > 0) streamW.toFloat() / streamH else areaAspect
        val visW: Float
        val visH: Float
        if (streamAspect > areaAspect) { visW = area.width.toFloat(); visH = visW / streamAspect }
        else { visH = area.height.toFloat(); visW = visH * streamAspect }
        return floatArrayOf(area.left + (area.width - visW) / 2f, area.top + (area.height - visH) / 2f, visW, visH)
    }

    // 35 mm-equivalent focal length from the real one and the sensor's size (mm); 0 when unknown.
    fun equivalentFocal(focalMm: Float, sensorW: Float, sensorH: Float): Float {
        val diag = sqrt(sensorW * sensorW + sensorH * sensorH)
        return if (focalMm > 0f && diag > 0f) focalMm * 43.27f / diag else 0f
    }

    // The zoom ratios at which a multi-lens camera's other lenses take over: each lens's equivalent focal
    // length over the camera's own, above 1 (not the main lens or the ultra-wide) and reachable, sorted.
    fun lensZooms(ownFocal: Float, lensFocals: List<Float>, zoomRatioMax: Float): List<Float> {
        if (ownFocal <= 0f) return emptyList()
        return lensFocals.map { it / ownFocal }.filter { it > 1.05f && it <= zoomRatioMax }.distinct().sorted()
    }

    fun clamp(value: Int, min: Int, max: Int): Int =
        if (min > max) value else value.coerceIn(min, max)

    fun clamp(value: Long, min: Long, max: Long): Long =
        if (min > max) value else value.coerceIn(min, max)

    fun clamp(value: Float, min: Float, max: Float): Float =
        if (min > max) value else value.coerceIn(min, max)

    // A computer's control values fitted to the lens, so /v1/state reports what the camera really does. Null when a
    // value can't mean anything at all (an ISO or exposure time of zero or less), which is refused instead.
    fun fitIso(value: Int, cam: CameraEntry): Int? = if (value <= 0) null else clamp(value, cam.isoMin, cam.isoMax)

    // The post-RAW boost in percent that makes up what the sensitivity fell short of (wanted over got), within what the lens takes; null = none
    fun leftoverBoost(wanted: Int, got: Int, boostMax: Int): Int? {
        if (got <= 0 || wanted <= got || boostMax <= 100) return null
        return (wanted.toLong() * 100 / got).toInt().coerceIn(100, boostMax).takeIf { it > 100 }
    }

    fun fitShutter(ns: Long, cam: CameraEntry): Long? =
        if (ns <= 0L) null else clamp(ns, cam.shutterMinNs, cam.shutterMaxNs)

    fun fitAeComp(steps: Int, cam: CameraEntry): Int = clamp(steps, cam.aeCompMin, cam.aeCompMax)

    fun fitFocusDistance(diopters: Float, cam: CameraEntry): Float =
        clamp(diopters, 0f, cam.minFocusDistance.coerceAtLeast(0f))

    // The listed size nearest w x h, shape first and then pixel count; w x h itself when listed or nothing is listed.
    fun closestSize(w: Int, h: Int, sizes: List<Pair<Int, Int>>): Pair<Int, Int> {
        if (sizes.isEmpty() || (w to h) in sizes || w <= 0 || h <= 0) return w to h
        val aspect = w.toDouble() / h
        val pixels = w.toDouble() * h
        return sizes.filter { it.first > 0 && it.second > 0 }.minByOrNull { (sw, sh) ->
            abs(ln(sw.toDouble() / sh / aspect)) * 4 + abs(ln(sw.toDouble() * sh / pixels))
        } ?: (w to h)
    }
}

class CameraStreamService : Service() {

    companion object {
        private const val STILL_WAIT_MS = 2_000L       // how long a photo's status waits for news
        private const val STILL_FILE_WAIT_MS = 5_000L  // and a file that's still to come

        const val EXTRA_CAMERA_ID  = "camera_id"
        const val EXTRA_LOGICAL_ID = "logical_id"
        const val EXTRA_WIDTH      = "width"
        const val EXTRA_HEIGHT     = "height"
        const val EXTRA_OIS        = "ois"
        const val EXTRA_FPS        = "fps"
        const val EXTRA_OVERDRIVE  = "overdrive"
        // The phone restarts a stream that ran already.
        const val EXTRA_RESTARTED  = "restarted"
        const val EXTRA_LOCAL_ONLY = "local_only"
        const val EXTRA_REMOTE     = "remote"
        // Start with the camera off: the stream is just the mic until the computer turns the camera on.
        const val EXTRA_CAMERA_OFF = "camera_off"
        // The codec the computer's start said it will read, so the camera opens once with it.
        const val EXTRA_CODEC      = "codec"
        // Started as a plain service under WaitingService's foreground service (see StreamLauncher).
        const val EXTRA_COVERED    = "covered"
        // The id of the paired computer whose start this is; absent for a start on the phone.
        const val EXTRA_OWNER      = "owner"
        // Which start this is (SessionStartWindow), so a stop that came before it ran can cancel it.
        const val EXTRA_START_TICKET = "start_ticket"
        // Exclusive camera lease issued by StreamLauncher and adopted in onStartCommand.
        const val EXTRA_OWNERSHIP_LEASE = "ownership_lease"
        const val CHANNEL_ID       = "telescope_stream"
        const val NOTIF_ID         = 1
        private const val ACTION_STOP = "com.telescope.action.STOP_STREAMING"
        const val DEFAULT_PORT     = 8080
        private const val TAG      = "CameraStreamService"
        // Permission -> asked once already; also mic_wanted, set once the desktop asked for the mic without permission
        const val PREFS_SETUP      = "setup"
        const val KEY_MIC_WANTED   = "mic_wanted"

        // Fires when desktop is genuinely gone (no authorized /v1/state polls in this interval).
        private const val IDLE_STOP_MS = 60_000L
        private const val IDLE_CHECK_INTERVAL_MS = 5_000L
        // Opening or switching the camera takes a second or two; one that never answers mustn't leave the phone stuck.
        private const val BUSY_STUCK_MS = 20_000L
        private const val WAKE_LOCK_MS = 12 * 60 * 60 * 1000L

        // What the running stream's notification says
        fun streamingText(context: Context): String {
            val service = instance
            val note = streamingNote(service?.heatPaused == true, service?.cameraGone, service?.cameraOff == true, service?.audio?.recording == true)
            return note?.let(context::getString) ?: routeText(context) ?: context.getString(R.string.notif_camera_streaming)
        }

        // What it says in place of the computer it streams to, if anything
        fun streamingNote(tooHot: Boolean, gone: CameraGone?, cameraOff: Boolean, micOn: Boolean): Int? =
            pausedText(tooHot, gone) ?: when {
                cameraOff && micOn -> R.string.notif_mic_streaming
                cameraOff -> R.string.notif_camera_off
                else -> null
            }

        // Why a running stream has no picture, for the app and the notification
        fun pausedText(tooHot: Boolean, gone: CameraGone?): Int? = when {
            tooHot -> R.string.status_too_hot
            gone == CameraGone.OTHER_APP -> R.string.status_camera_taken
            gone == CameraGone.ACCESS_OFF -> R.string.status_camera_access_off
            gone == CameraGone.FAILED -> R.string.status_camera_failed
            else -> null
        }

        // "To newmoon over USB", once a computer is watching
        fun routeText(context: Context): String? {
            val to = viewer ?: return null
            return context.getString(if (to.second) R.string.notif_streaming_usb else R.string.notif_streaming_wifi, to.first)
        }

        // The computer watching the stream and whether it's over USB, once one is; null before that
        @Volatile
        var viewer: Pair<String, Boolean>? = null
            private set

        // When this run first reached Streaming (a recovery keeps it), or 0 while not streaming
        @Volatile
        var streamingSinceMs = 0L
            private set

        // Android 16+ shows the streaming notification as a Live Update: on the lock screen and as a status bar chip
        // counting the stream's time. Older versions ignore all of it except the time next to the notification.
        fun asLiveUpdate(context: Context, builder: NotificationCompat.Builder): NotificationCompat.Builder {
            builder.setRequestPromotedOngoing(true)
            val since = streamingSinceMs
            if (since > 0) builder.setWhen(since).setShowWhen(true).setUsesChronometer(true)
            val stop = PendingIntent.getService(context, 1,
                Intent(context, CameraStreamService::class.java).setAction(ACTION_STOP), PendingIntent.FLAG_IMMUTABLE)
            builder.addAction(0, context.getString(R.string.stop_streaming), stop)
            // A progress card is what a tap on the chip opens (with Stop streaming) instead of the app; a stream has no
            // progress, so the bar is one full segment in the app's colour
            builder.setStyle(NotificationCompat.ProgressStyle().setStyledByProgress(false)
                .setProgressSegments(listOf(NotificationCompat.ProgressStyle.Segment(100)
                    .setColor(context.lookColor(R.attr.tsAccent))))
                .setProgress(100))
            builder.setContentTitle(context.getString(R.string.notif_streaming_title))
            // The chip's text; without it the chip shows the app's name
            builder.setShortCriticalText(context.getString(R.string.notif_streaming_title))
            return builder
        }
        private val BUSY_STATES = setOf(
            StreamState.StartingServer, StreamState.OpeningCamera, StreamState.ConfiguringSession, StreamState.Recovering)

        // The live service, or null when none is running. Neither MainActivity (binds without BIND_AUTO_CREATE) nor SessionServer (unbound socket thread) has another way to reach it. Cleared in onDestroy, so this can't outlive the instance.
        @Volatile
        var instance: CameraStreamService? = null
            private set

        fun reportHeader(): String =
            "Telescope diagnostics\n" +
            "App version: ${BuildConfig.VERSION_NAME} (build ${BuildConfig.VERSION_CODE})\n" +
            "Device: ${Build.MANUFACTURER} ${Build.MODEL}, Android ${Build.VERSION.RELEASE} (SDK ${Build.VERSION.SDK_INT})\n"

        // One line per camera: what the hardware says it can do, for bug reports about a specific phone.
        fun cameraReport(
            cameras: List<CameraEntry>,
            raw: Map<String, Pair<Int, Int>?> = emptyMap(),
            encoders: List<EncoderEntry>? = null,
        ): String = buildString {
            appendLine("Cameras:")
            if (cameras.isEmpty()) appendLine("  (none found)")
            for (c in cameras) {
                append("  ${c.id}")
                c.logicalId?.let { append(" (in $it)") }
                append(" ${c.label}: ${c.hwLevel}, ISO ${c.isoMin}-${c.isoMax}")
                c.supportedSizes.firstOrNull()?.let { append(", max ${it.width}x${it.height}") }
                append(DiagnosticsExtras.rawNote(raw.containsKey(c.id), raw[c.id]))
                if (c.aeFpsRanges.isNotEmpty())
                    append(", fps ${c.aeFpsRanges.joinToString(" ") { "${it.lower}-${it.upper}" }}")
                if (c.zoomRatioMax > 1f) append(", zoom to ${"%.1f".format(c.zoomRatioMax)}x")
                if (c.cropZoomMax > 1f)
                    append(", crop to ${"%.1f".format(c.cropZoomMax)}x ${if (c.freeformCrop) "freeform" else "centred"}")
                if (c.lensZooms.isNotEmpty())
                    append(", lenses at ${c.lensZooms.joinToString { "%.1f".format(it) + "x" }}")
                val manual = listOfNotNull(
                    "exposure".takeIf { c.supportsManualSensor }, "WB".takeIf { c.supportsManualWB },
                    "focus".takeIf { c.supportsManualFocus })
                if (manual.isNotEmpty()) append(", manual ${manual.joinToString("/")}")
                if (c.maxAfRegions > 0) append(", AF regions ${c.maxAfRegions}")
                if (c.supportsFlash) append(", flash")
                appendLine()
                DiagnosticsExtras.sizesLine(c.supportedSizes.map { it.width to it.height }, c.videoSizes.map { it.width to it.height })
                    ?.let { appendLine("      $it") }
                // Sizes that share their rates go together, so the report stays a line per camera plus this one
                if (c.highSpeed.isNotEmpty()) appendLine("      high-speed only: " + c.highSpeed.groupBy { it.ranges }.entries.joinToString("; ") { (ranges, modes) ->
                    "${modes.joinToString { "${it.width}x${it.height}" }} at ${ranges.joinToString(" ") { "${it.first}-${it.second}" }}"
                })
            }
            if (encoders != null) appendLine(DiagnosticsExtras.encoderLine(encoders))
        }

        fun equivalentFocal(chars: CameraCharacteristics): Float {
            val focal = chars.get(CameraCharacteristics.LENS_INFO_AVAILABLE_FOCAL_LENGTHS)?.firstOrNull() ?: 0f
            val sensor = chars.get(CameraCharacteristics.SENSOR_INFO_PHYSICAL_SIZE) ?: return 0f
            return CameraRequestSelection.equivalentFocal(focal, sensor.width, sensor.height)
        }

        // Every camera and physical lens the phone exposes, with what each can do. Used for streaming and for
        // Copy diagnostics, so it takes the CameraManager rather than reaching into a service.
        fun enumerateCameras(manager: CameraManager): List<CameraEntry> = enumerateCatalogue(manager).cameras

        // The same list, plus whether every lens could be read (one that fails to read is left out of it)
        fun enumerateCatalogue(manager: CameraManager): CameraCatalogue {
            val result  = mutableListOf<CameraEntry>()
            var complete = true

            fun buildEntry(id: String, logicalParent: String?): CameraEntry? = runCatching {
                val chars  = manager.getCameraCharacteristics(id)
                val facing = when (chars.get(CameraCharacteristics.LENS_FACING)) {
                    CameraCharacteristics.LENS_FACING_BACK  -> LensLabel.BACK
                    CameraCharacteristics.LENS_FACING_FRONT -> LensLabel.FRONT
                    else -> LensLabel.EXTERNAL
                }
                val focalEq  = equivalentFocal(chars).toInt()

                val oisModes = chars.get(CameraCharacteristics.LENS_INFO_AVAILABLE_OPTICAL_STABILIZATION)
                val hasOis   = oisModes?.contains(1) == true

                val isoRange = chars.get(CameraCharacteristics.SENSOR_INFO_SENSITIVITY_RANGE)
                val isoMin   = isoRange?.lower ?: 50
                val isoMax   = isoRange?.upper ?: 3200

                val shtRange = chars.get(CameraCharacteristics.SENSOR_INFO_EXPOSURE_TIME_RANGE)
                val shtMinNs = shtRange?.lower ?: 100_000L
                val shtMaxNs = shtRange?.upper ?: 1_000_000_000L

                val caps = chars.get(CameraCharacteristics.REQUEST_AVAILABLE_CAPABILITIES)
                val supportsManualSensor = caps?.contains(
                    CameraCharacteristics.REQUEST_AVAILABLE_CAPABILITIES_MANUAL_SENSOR) == true
                val supportsManualWB = caps?.contains(
                    CameraCharacteristics.REQUEST_AVAILABLE_CAPABILITIES_MANUAL_POST_PROCESSING) == true
                // Manual focus: needs MANUAL_SENSOR and a non-zero minimum focus distance
                val minFocusDist = chars.get(CameraCharacteristics.LENS_INFO_MINIMUM_FOCUS_DISTANCE) ?: 0f
                val supportsManualFocus = supportsManualSensor && minFocusDist > 0f

                val aeCompRange = chars.get(CameraCharacteristics.CONTROL_AE_COMPENSATION_RANGE)
                val aeCompMin   = aeCompRange?.lower ?: -8
                val aeCompMax   = aeCompRange?.upper ?: 8
                val aeStepR     = chars.get(CameraCharacteristics.CONTROL_AE_COMPENSATION_STEP)
                val aeCompStep  = if (aeStepR != null && aeStepR.denominator != 0)
                                      aeStepR.numerator.toFloat() / aeStepR.denominator.toFloat()
                                  else 0.167f
                val supportsFlash = chars.get(CameraCharacteristics.FLASH_INFO_AVAILABLE) == true

                val aeFpsRanges = chars.get(CameraCharacteristics.CONTROL_AE_AVAILABLE_TARGET_FPS_RANGES)
                    ?.toList() ?: emptyList()
                val afModes   = chars.get(CameraCharacteristics.CONTROL_AF_AVAILABLE_MODES)?.toSet() ?: emptySet()
                val supportsAeLock = chars.get(CameraCharacteristics.CONTROL_AE_LOCK_AVAILABLE) == true
                val supportsAwbLock = chars.get(CameraCharacteristics.CONTROL_AWB_LOCK_AVAILABLE) == true
                val supportsAfLock = afModes.any {
                    it == CaptureRequest.CONTROL_AF_MODE_CONTINUOUS_VIDEO ||
                        it == CaptureRequest.CONTROL_AF_MODE_CONTINUOUS_PICTURE ||
                        it == CaptureRequest.CONTROL_AF_MODE_AUTO
                }
                val nrModes   = chars.get(CameraCharacteristics.NOISE_REDUCTION_AVAILABLE_NOISE_REDUCTION_MODES)
                    ?.toSet() ?: emptySet()
                val edgeModes = chars.get(CameraCharacteristics.EDGE_AVAILABLE_EDGE_MODES)?.toSet() ?: emptySet()
                val maxAfRegions = chars.get(CameraCharacteristics.CONTROL_MAX_REGIONS_AF) ?: 0
                val maxAeRegions = chars.get(CameraCharacteristics.CONTROL_MAX_REGIONS_AE) ?: 0
                val activeArray = chars.get(CameraCharacteristics.SENSOR_INFO_ACTIVE_ARRAY_SIZE)
                    ?.let { SensorBox(it.left, it.top, it.width(), it.height()) }

                // Phone-side zoom. A physical lens goes through its logical parent's request, which sets its
                // crop only if the parent says so, and has no zoom ratio of its own.
                val zoomRatioMax = if (logicalParent == null && Build.VERSION.SDK_INT >= Build.VERSION_CODES.R)
                    chars.get(CameraCharacteristics.CONTROL_ZOOM_RATIO_RANGE)?.upper ?: 1f else 1f
                val cropSettable = logicalParent == null || (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P &&
                    manager.getCameraCharacteristics(logicalParent).availablePhysicalCameraRequestKeys
                        ?.contains(CaptureRequest.SCALER_CROP_REGION) == true)
                val cropZoomMax = if (cropSettable && activeArray != null)
                    chars.get(CameraCharacteristics.SCALER_AVAILABLE_MAX_DIGITAL_ZOOM) ?: 1f else 1f
                val freeformCrop = chars.get(CameraCharacteristics.SCALER_CROPPING_TYPE) ==
                    CameraCharacteristics.SCALER_CROPPING_TYPE_FREEFORM
                val multiLens = caps?.contains(
                    CameraCharacteristics.REQUEST_AVAILABLE_CAPABILITIES_LOGICAL_MULTI_CAMERA) == true
                val lensZooms = if (multiLens && Build.VERSION.SDK_INT >= Build.VERSION_CODES.P)
                    CameraRequestSelection.lensZooms(equivalentFocal(chars),
                        // A child that can't be read (an unlisted one, before Android 10) is left out, not the whole entry
                        chars.physicalCameraIds.mapNotNull { runCatching { equivalentFocal(manager.getCameraCharacteristics(it)) }.getOrNull() },
                        zoomRatioMax)
                else emptyList()

                val streamMap = chars.get(CameraCharacteristics.SCALER_STREAM_CONFIGURATION_MAP)
                val supportedSizes = streamMap?.getOutputSizes(ImageFormat.JPEG)
                    ?.sortedByDescending { it.width * it.height }
                    ?.takeIf { it.isNotEmpty() }
                    ?.toList()
                    ?: listOf(android.util.Size(1920, 1080), android.util.Size(1280, 720))
                val videoSizes = runCatching { streamMap?.getOutputSizes(android.media.MediaCodec::class.java) }.getOrNull()
                    ?.sortedByDescending { it.width * it.height }.orEmpty()
                // Its own try: a camera that trips over this is still listed, just without it
                val highSpeed = if (streamMap != null && caps?.contains(
                        CameraCharacteristics.REQUEST_AVAILABLE_CAPABILITIES_CONSTRAINED_HIGH_SPEED_VIDEO) == true)
                    runCatching {
                        streamMap.highSpeedVideoSizes
                            .sortedByDescending { it.width * it.height }
                            .map { size -> HighSpeedMode(size.width, size.height, streamMap.getHighSpeedVideoFpsRangesFor(size).map { it.lower to it.upper }) }
                    }.getOrDefault(emptyList())
                else emptyList()
                // Not for one lens of a multi-lens camera: its session is the whole camera's, whose modes these aren't
                val overdrive = if (logicalParent != null || Build.VERSION.SDK_INT < Build.VERSION_CODES.P || !H264Encoder.isAvailable()) emptyList()
                    else Overdrive.offered(highSpeed, aeFpsRanges.maxOfOrNull { it.upper } ?: 0) { w, h, fps ->
                        H264Encoder.supportsSize(w, h) && H264Encoder.supportsRate(w, h, fps)
                    }

                val hwLevel = when (chars.get(CameraCharacteristics.INFO_SUPPORTED_HARDWARE_LEVEL)) {
                    CameraCharacteristics.INFO_SUPPORTED_HARDWARE_LEVEL_LEGACY   -> "LEGACY"
                    CameraCharacteristics.INFO_SUPPORTED_HARDWARE_LEVEL_LIMITED  -> "LIMITED"
                    CameraCharacteristics.INFO_SUPPORTED_HARDWARE_LEVEL_FULL     -> "FULL"
                    CameraCharacteristics.INFO_SUPPORTED_HARDWARE_LEVEL_3        -> "LEVEL_3"
                    CameraCharacteristics.INFO_SUPPORTED_HARDWARE_LEVEL_EXTERNAL -> "EXTERNAL"
                    else -> "UNKNOWN"
                }

                val kind = if (logicalParent != null) LensLabel.PHYSICAL else if (multiLens) LensLabel.AUTO else ""
                CameraEntry(id, logicalParent, LensLabel.english(facing, focalEq, hasOis, kind), hasOis,
                            isoMin, isoMax, shtMinNs, shtMaxNs,
                            supportsManualSensor, supportsManualWB, supportsManualFocus,
                            supportsAeLock, supportsAwbLock, supportsAfLock, minFocusDist, hwLevel,
                            aeCompMin, aeCompMax, aeCompStep, supportsFlash,
                            aeFpsRanges, afModes, nrModes, edgeModes, supportedSizes, videoSizes,
                            maxAfRegions, maxAeRegions, activeArray,
                            zoomRatioMax.coerceAtLeast(1f), cropZoomMax.coerceAtLeast(1f), freeformCrop, lensZooms,
                            highSpeed = highSpeed, overdrive = overdrive, facing = facing, focalMm = focalEq, lensKind = kind,
                            sensorOrientation = chars.get(CameraCharacteristics.SENSOR_ORIENTATION) ?: 0,
                            capabilities = caps?.sorted()?.map(::cameraCapabilityName).orEmpty(),
                            focusCalibration = when (chars.get(CameraCharacteristics.LENS_INFO_FOCUS_DISTANCE_CALIBRATION)) {
                                CameraCharacteristics.LENS_INFO_FOCUS_DISTANCE_CALIBRATION_CALIBRATED -> "calibrated"
                                CameraCharacteristics.LENS_INFO_FOCUS_DISTANCE_CALIBRATION_APPROXIMATE -> "approximate"
                                CameraCharacteristics.LENS_INFO_FOCUS_DISTANCE_CALIBRATION_UNCALIBRATED -> "uncalibrated"
                                else -> ""
                            },
                            hyperfocal = chars.get(CameraCharacteristics.LENS_INFO_HYPERFOCAL_DISTANCE) ?: 0f,
                            postRawBoostMax = chars.get(CameraCharacteristics.CONTROL_POST_RAW_SENSITIVITY_BOOST_RANGE)?.upper ?: 100)
            }.onFailure { complete = false }.getOrNull()

            manager.cameraIdList.forEach { id ->
                buildEntry(id, null)?.let { result += it }
            }
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
                manager.cameraIdList.forEach { logId ->
                    runCatching {
                        val chars = manager.getCameraCharacteristics(logId)
                        val caps  = chars.get(CameraCharacteristics.REQUEST_AVAILABLE_CAPABILITIES)
                        if (caps?.contains(CameraCharacteristics.REQUEST_AVAILABLE_CAPABILITIES_LOGICAL_MULTI_CAMERA) == true) {
                            chars.physicalCameraIds.forEach { physId ->
                                if (result.none { it.id == physId })
                                    buildEntry(physId, logId)?.let { result += it }
                            }
                        }
                    }.onFailure { complete = false }
                }
            }
            return CameraCatalogue(result, complete)
        }
    }

    inner class LocalBinder : Binder() {
        fun getService(): CameraStreamService = this@CameraStreamService
    }
    private val binder = LocalBinder()

    @Volatile private var controller: CameraSessionController? = null
    // The camera thread's state callbacks only count while their controller is the one running
    private val controllerGate = RunGate<CameraSessionController>()
    @Volatile private var stills: StillCapture? = null
    private val stillJobs by lazy { KeptPhotos.jobs(this) }
    // What each lens can do for photos, read once in the background when the stream starts (StillCatalog)
    private val stillCaps = java.util.concurrent.ConcurrentHashMap<String, StillCaps>()
    private val stillCapsRead = java.util.concurrent.ConcurrentHashMap.newKeySet<String>()  // lenses read, photos or not
    private var server: MjpegServer? = null
    private var audio: AudioStreamer? = null
    private val sensorsMade = lazy {
        PhoneSensors(this) {
            controller?.getCurrentCamera()?.let { PhoneSensors.Lens(it.id, it.facing, it.sensorOrientation) }
        }
    }
    private val sensors by sensorsMade
    // The phone's motion sensors as /v1/sensors reads them, for Preview's level
    val sensorFeed: SensorFeed get() = sensors
    @Volatile private var micForeground = false
    // In the foreground on its own; false while running under WaitingService.
    private var inForeground = false
    @Volatile private var covered = false
    // Whether WaitingService shows this stream's notification
    val coveredByWaiting get() = covered
    private var wakeLock: PowerManager.WakeLock? = null
    private val wifiLocks = mutableListOf<android.net.wifi.WifiManager.WifiLock>()
    private var thermalListener: Any? = null  // PowerManager.OnThermalStatusChangedListener, Android 10 and newer
    private var thermalStatus = 0  // Android's last thermal status
    private var thermalHeadroom = Float.NaN  // its last forecast, NaN where there's none
    private var heatSent = -1  // the status the controller was last told
    private var idleWatchdogThread: Thread? = null
    // One flag per watchdog thread, so a quick stop and start can't revive the old thread beside the new one
    private var idleWatchdogRunning = java.util.concurrent.atomic.AtomicBoolean(false)
    private val mainHandler = android.os.Handler(android.os.Looper.getMainLooper())
    private var started = false
    // Counts the streams this instance has run, so a preview can tell its stream from a newer one
    @Volatile var run = 0L
        private set
    private var ownershipLeaseId = 0L
    @Volatile private var busySinceMs = 0L

    // Stream config
    private var streamWidth  = 1920
    private var streamHeight = 1080
    private var initialFps   = 30  // what the computer asked for at start; fps_target changes it later
    private var bindAddr     = "0.0.0.0"

    // Camera catalogue
    private var allCameras: List<CameraEntry> = emptyList()
    private var keepSavedSelection = false  // a temporary fallback is streaming: the saved lens stays until the user picks one
    private var allCamerasComplete = true  // false when a lens was left out because reading it failed
    private val startedAt = System.currentTimeMillis()
    // Checked once: whether this phone has a hardware H.264 encoder at all.
    private val h264Available: Boolean by lazy { H264Encoder.isAvailable() }

    private val stateMachine = StreamStateMachine()
    val state: StreamState get() = stateMachine.state
    val isStreaming: Boolean get() = stateMachine.isStreaming
    // A computer is taking the video or the mic (not just the camera being on).
    // Local only just turned on: viewers already connected over Wi-Fi are dropped
    fun dropWifiViewers() { server?.closeNonUsbViewers() }

    val hasViewer: Boolean get() = server?.hasActiveViewer() == true
    // Streaming the mic with the camera closed.
    val cameraOff: Boolean get() = controller?.isCameraOff() == true
    // Why there's no camera for now; the stream waits for it.
    val cameraGone: CameraGone? get() = controller?.gone
    val heatPaused: Boolean get() = controller?.isHeatPaused() == true
    val port: Int get() = DEFAULT_PORT

    // True when this session was started by the desktop rather than the button on this phone; MainActivity uses it to tell the user where an unrequested stream came from.
    @Volatile
    var startedRemotely: Boolean = false
        private set

    // Whether MainActivity still has to toast about this remote start; kept here so a new MainActivity doesn't toast again
    val remoteStartNotice = RemoteStartNotice()

    // The paired computer this stream belongs to (StreamOwner): set by its start, or by the first computer to watch a
    // stream started on the phone. Another computer's start or stop is refused and its viewer can't switch the codec.
    @Volatile
    private var ownerId: String? = null

    // The id of the computer this stream belongs to, for a restart that has to keep it.
    val owner: String? get() = ownerId

    // How this stream runs now, for a restart that opens the camera once and like this. The size is the saved selection's.
    val reopening: StreamOpening get() = controller?.snapshot().let {
        StreamOpening(null, null, it?.phoneFps, cameraOff, it?.codec, controller?.overdriveOn == true)
    }

    // The paired computer that has this stream instead of caller, while there is a stream; null when caller may have it.
    fun otherOwner(caller: PairedComputer?): PairedComputer? {
        if (state == StreamState.Idle || state == StreamState.Failed) return null
        return StreamOwner.other(ownerId, caller, PairedComputers.list(this))
    }

    // Serialized control handler shared by HTTP /v1/control and phone UI; fresh per stream run.
    @Volatile private var phoneControls: PhoneControls? = null
    // The controller Preview's surface was attached to, until it is detached
    @Volatile private var previewOwner: CameraSessionController? = null
    // Controls API for PreviewActivity and future phone UI; null when no stream is active.
    val controls: PhoneControls? get() = phoneControls
    // Takes a stream nobody else has for caller; false when another computer has it.
    @Synchronized
    fun claim(caller: PairedComputer): Boolean {
        if (otherOwner(caller) != null) return false
        ownerId = caller.id
        return true
    }

    // Records a state transition with sanitized context (class name + message only, never a stack trace or request data); history for "Copy diagnostics" lives in stateMachine.
    private fun setState(newState: StreamState, op: String, error: Throwable? = null) {
        val old = state
        if (newState !in BUSY_STATES) busySinceMs = 0L
        else if (old != newState) busySinceMs = IntervalClock.nowMs()
        val transition = stateMachine.transition(newState, op, error)
        if (old == StreamState.StartingServer && newState != StreamState.StartingServer) SessionStartWindow.settle()
        if (newState == StreamState.Streaming) {
            if (streamingSinceMs == 0L) streamingSinceMs = System.currentTimeMillis()
            rememberSelection()
            mainHandler.post(::showStreamNotification)  // the camera may have gone off or come back on
            mainHandler.post(::showNotes)  // notes that came while Recovering or while Preview had the surface
        }
        android.util.Log.i(
            TAG,
            "StreamState $old -> $newState (op=$op, camera=${controller?.getCurrentCameraId()}, " +
                "generation=${controller?.currentGeneration()}${transition.error?.let { ", error=$it" } ?: ""})",
        )
    }

    // Records a non-fatal control-update failure (e.g. a live exposure/WB change that failed) into the same sanitized history, without changing state or tearing the session down.
    private fun recordControlError(op: String, error: Throwable) {
        val transition = stateMachine.record(op, error)
        android.util.Log.w(
            TAG,
            "Non-fatal control error (op=$op, camera=${controller?.getCurrentCameraId()}, " +
                "generation=${controller?.currentGeneration()}${transition.error?.let { ", error=$it" } ?: ""})",
        )
    }

    // Sanitized diagnostics report for "Copy diagnostics": app/device info, current state, cameras, recent transitions/errors. Never includes the pairing token, a URL, or raw config.
    fun buildDiagnosticsReport(): String = reportHeader() + buildRunReport()

    // This stream on its own, without the app/device header: what RecentRuns keeps.
    private fun buildRunReport(): String {
        val sb = StringBuilder()
        sb.appendLine("Stream started: ${timeText(startedAt)}")
        sb.appendLine("Current state: $state")
        val size = getStreamSize()
        val asked = controller?.getAskedSize() ?: size
        sb.appendLine("Stream: ${size.width}x${size.height}" + if (asked != size) " (asked ${asked.width}x${asked.height}, the heat)" else "")
        val cur = controller?.snapshot()?.currentCamera
        sb.appendLine("Current camera: ${cur?.id ?: "none"} (${cur?.label ?: "-"})")
        controller?.let { sb.append(it.frameReport()) }
        sb.appendLine("Recent transitions:")
        val snapshot = stateMachine.recentTransitions()
        if (snapshot.isEmpty()) {
            sb.appendLine("  (none)")
        } else {
            // A session rebuilt in place (a new FPS, the phone's preview) is Streaming -> Streaming: not worth a line
            for (t in snapshot.filter { it.from != it.to || it.error != null }) {
                sb.append("  ${t.from} -> ${t.to}  op=${t.op}")
                if (t.error != null) sb.append("  error=${t.error}")
                sb.appendLine()
            }
        }
        val manager = getSystemService(CAMERA_SERVICE) as CameraManager
        sb.append(cameraReport(allCameras, DiagnosticsExtras.readRaw(manager, allCameras.map { it.id }), DiagnosticsExtras.readEncoders()))
        return sb.toString()
    }

    private fun timeText(ms: Long): String =
        java.text.SimpleDateFormat("yyyy-MM-dd HH:mm:ss", java.util.Locale.ROOT).format(java.util.Date(ms))

    fun getCameras(): List<CameraEntry> = allCameras
    fun getCurrentCameraId(): String? = controller?.getCurrentCameraId()

    // The picture's short side (1080 for 1920x1080) and the rate the camera runs at now, Dynamic's or the heat's step
    // included; null with no camera running
    fun liveQuality(): Pair<Int, Int>? {
        val snap = controller?.snapshot() ?: return null
        val size = getStreamSize()
        val fps = listOf(snap.phoneFps, snap.dynamicFps, snap.heatFps).filter { it > 0 }.minOrNull() ?: return null
        return minOf(size.width, size.height) to fps
    }

    // The white balance as kelvin for Preview's ruler: the gains held, or what auto measured; null before a frame
    fun liveKelvin(): Double? {
        val snap = controller?.snapshot() ?: return null
        val gains = snap.wbGains ?: snap.measuredGains ?: return null
        return WbEstimate.kelvin(gains.red, gains.blue)
    }

    fun getStreamSize(): android.util.Size =
        controller?.getStreamSize() ?: android.util.Size(streamWidth, streamHeight)

    // A lens that doesn't list the current size gets the closest one it does, or its session would fail
    private fun selectCamera(ctrl: CameraSessionController, entry: CameraEntry) {
        keepSavedSelection = false
        val size = ctrl.getWantedSize()
        val (w, h) = entry.pickSize(size.width, size.height)
        ctrl.switchTo(entry)
        stills?.lensChanged()
        if (w != size.width || h != size.height) ctrl.switchResolution(w, h)
    }

    // Saved only once it streams, so a lens or size that can't work isn't reopened on every later start
    private fun rememberSelection() {
        if (keepSavedSelection) return
        val ctrl = controller ?: return
        val cam = ctrl.snapshot().currentCamera ?: return
        val size = ctrl.getPickedSize()
        StreamPrefs.updateSelection(this) {
            it.copy(cameraId = cam.id, logicalId = cam.logicalId ?: "", width = size.width, height = size.height)
        }
    }

    // sized: told (on the camera thread) the lens and stream size whenever the preview's session is set up; it may answer with
    // a surface to use instead of [surface]; refused: the session wouldn't take that one and used [surface] instead
    fun attachPreviewSurface(
        surface: Surface,
        sized: ((String, android.util.Size, Boolean) -> Surface?)? = null,
        refused: (() -> Unit)? = null,
    ) {
        controller?.let { previewOwner = it; it.attachPreviewSurface(surface, sized, refused) }
    }

    // Goes to the controller that took the surface, even after the stream stopped or another began: its captures are the ones that need it
    fun detachPreviewSurface(onDetached: (() -> Unit)? = null) {
        val owner = previewOwner
        previewOwner = null
        owner?.detachPreviewSurface(onDetached) ?: onDetached?.invoke()
    }

    override fun onBind(intent: Intent?): IBinder = binder

    override fun onCreate() {
        super.onCreate()
        RecentRuns.recordCrashes(this)
        instance = this
        KeptPhotos.tidy(this)
        KeptPhotos.onCancelled = { id -> stills?.cancel(id) }
        createNotificationChannel()
    }

    // The newest start this service has seen. A stop names it, so Android keeps the service for a start made since: without
    // it that start would be lost, and Android ends the app when a foreground start never gets its notification
    private var lastStartId = 0

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        lastStartId = startId
        val incomingLease = intent?.getLongExtra(EXTRA_OWNERSHIP_LEASE, 0L) ?: 0L
        if (intent?.action == ACTION_STOP) {
            // The notification's Stop streaming button
            if (controller != null) stopStreaming("notificationStop") else { releaseOwnership(); stopSelf(lastStartId) }
            return START_NOT_STICKY
        }
        if (controller != null) {
            // A second start raced the first: keep the running stream rather than rebind its port and fail both.
            if (incomingLease != 0L && incomingLease != ownershipLeaseId) CameraOwnership.release(incomingLease)
            if (inForeground) try { startForegroundCompat() } catch (_: Exception) {}
            stateMachine.record("duplicateStart")
            return START_NOT_STICKY
        }
        if (SessionStartWindow.aborted(intent?.getLongExtra(EXTRA_START_TICKET, 0L) ?: 0L)) {
            // The computer was told its stop worked before this start ran; Android still wants a foreground promotion first.
            if (incomingLease != 0L) CameraOwnership.release(incomingLease)
            stateMachine.record("startAborted")
            if (intent?.getBooleanExtra(EXTRA_COVERED, false) != true) promoteAndDrop()
            stopSelf(lastStartId)
            return START_NOT_STICKY
        }
        // Adopt the lease reserved by StreamLauncher, or acquire one if started directly; refuse if a probe now holds the camera.
        val adopted = if (incomingLease != 0L) {
            CameraOwnership.adopt(incomingLease, CameraOwner.STREAM).also { ok ->
                if (ok) ownershipLeaseId = incomingLease
            }
        } else {
            val fresh = CameraOwnership.tryAcquire(CameraOwner.STREAM, adopted = true)
            if (fresh != null) {
                ownershipLeaseId = fresh.id
                true
            } else {
                false
            }
        }
        if (!adopted) {
            stateMachine.record("ownershipRefused")
            if (intent?.getBooleanExtra(EXTRA_COVERED, false) != true) promoteAndDrop()
            stopSelf(lastStartId)
            return START_NOT_STICKY
        }
        started = true
        keepSavedSelection = false
        run++
        val cameraId  = intent?.getStringExtra(EXTRA_CAMERA_ID)  ?: "0"
        val logicalId = intent?.getStringExtra(EXTRA_LOGICAL_ID) ?: ""
        streamWidth   = intent?.getIntExtra(EXTRA_WIDTH,  1920)  ?: 1920
        streamHeight  = intent?.getIntExtra(EXTRA_HEIGHT, 1080)  ?: 1080
        val initialOis = intent?.getBooleanExtra(EXTRA_OIS,        true)  ?: true
        initialFps    = intent?.getIntExtra(EXTRA_FPS, 30)?.coerceIn(1, 120) ?: 30
        // The saved choice counts too: a start queued before the switch was flipped carries the old value
        val localOnly = (intent?.getBooleanExtra(EXTRA_LOCAL_ONLY, false) ?: false) || StreamPrefs.localOnly(this)
        bindAddr      = if (localOnly) "127.0.0.1" else "0.0.0.0"
        startedRemotely = intent?.getBooleanExtra(EXTRA_REMOTE, false) ?: false
        remoteStartNotice.started(startedRemotely)
        ownerId = intent?.getStringExtra(EXTRA_OWNER)
        phoneControls?.close()
        phoneControls = PhoneControls(ServiceControlTarget(),
            appliedBefore = StreamPrefs.applied(this), onApplied = { session, seq -> StreamPrefs.setApplied(this, session, seq) })
        sensors.watchDirection { deg -> phoneControls?.setOrientation(deg) }
        val startOff  = intent?.getBooleanExtra(EXTRA_CAMERA_OFF, false) ?: false
        covered = (intent?.getBooleanExtra(EXTRA_COVERED, false) ?: false) && WaitingService.covering

        // Busy before promoting, so a computer waiting on the start sees it fail straight away rather than time out.
        setState(StreamState.StartingServer, "onStartCommand")
        try {
            if (covered) {
                // WaitingService's foreground service already gives this app the camera (and the mic, if allowed).
                micForeground = WaitingService.hasMic
                WaitingService.showStreaming(this, true)
            } else {
                // Must be called early: Android kills app if foreground promotion doesn't happen soon
                startForegroundCompat()
            }
        } catch (e: Exception) {
            // Android 14+ refuses the camera to a service started while the app is in the background.
            SessionStartWindow.refuse(intent?.getLongExtra(EXTRA_START_TICKET, 0L) ?: 0L)
            setState(StreamState.Failed, "startForeground", e)
            releaseOwnership()
            stopSelf(lastStartId)
            return START_NOT_STICKY
        }
        // Keep session reachable after MainActivity loses focus (idempotent refcount)
        SessionEndpoint.acquire(this, SessionEndpoint.OWNER_SERVICE)

        var failedOp = "enumerateCameras"
        try {
            enumerateAllCameras()
            failedOp = "startServer"
            startServer()
        } catch (e: Exception) {
            // A start failure is e.g. EADDRINUSE if a just-stopped instance's port hasn't been released yet.
            sensors.stopAll()
            phoneControls?.close()
            phoneControls = null
            setState(StreamState.Failed, failedOp, e)
            stopForeground(STOP_FOREGROUND_REMOVE)
            // onDestroy can wait on a bound activity, so give back the endpoint and the waiting notification now
            SessionEndpoint.release(SessionEndpoint.OWNER_SERVICE)
            if (covered) WaitingService.showStreaming(this, false)
            releaseOwnership()
            stopSelf(lastStartId)
            return START_NOT_STICKY
        }
        acquireWakeLock()

        // A saved lens that's gone (unplugged, renumbered by an update) or a size it doesn't list would fail every start.
        val found = allCameras.find { it.id == cameraId }
        val initialEntry = found ?: allCameras.firstOrNull()
            ?: CameraEntry(cameraId, logicalId.ifEmpty { null }, "ID $cameraId",
                           initialOis, 50, 3200, 100_000L, 1_000_000_000L)
        val (fitW, fitH) = initialEntry.pickSize(streamWidth, streamHeight)
        if ((found == null && allCameras.isNotEmpty()) || fitW != streamWidth || fitH != streamHeight) {
            stateMachine.record("selectionReset", IllegalStateException(
                "camera $cameraId at ${streamWidth}x$streamHeight unavailable, using ${initialEntry.id} at ${fitW}x$fitH"))
            streamWidth = fitW; streamHeight = fitH
            // A lens missing from a list that couldn't read every lens may just have failed to read, so the saved choice stays
            keepSavedSelection = found == null && !allCamerasComplete
            if (found != null || allCamerasComplete) StreamPrefs.updateSelection(this) {
                it.copy(cameraId = initialEntry.id, logicalId = initialEntry.logicalId ?: "", width = fitW, height = fitH)
            }
        }
        val physId = if (initialEntry.logicalId != null) initialEntry.id else null
        val openId = initialEntry.logicalId ?: initialEntry.id

        lateinit var ctrl: CameraSessionController
        ctrl = CameraSessionController(
            context             = this,
            initialStreamWidth  = streamWidth,
            initialStreamHeight = streamHeight,
            initialPhoneFps     = initialFps,
            onFrame        = { bytes -> server?.sendFrame(bytes) },
            frameWanted    = { server?.wantsJpeg() ?: true },
            onFrameSkipped = { server?.countFrame() },
            // A callback from a controller that's been replaced or stopped only goes in the history.
            onStateChanged = { newState, op, error ->
                if (!controllerGate.ifCurrent(ctrl) { setState(newState, op, error) }) stateMachine.record(op, error)
            },
            // A full stop: stopSelf() alone leaves the server, wake lock and notification up while MainActivity is bound.
            onFatalError   = { mainHandler.post { if (controller === ctrl) stopStreaming("cameraLost") } },
            freeCamera     = { PreviewActivity.releaseStandaloneCamera() },
            onControlError = { op, error -> recordControlError(op, error) },
            onH264         = { bytes, key, config -> server?.sendH264(bytes, key, config) },
            onCodecFailed  = { server?.closeH264Clients() },
            overdriveDied      = StreamPrefs.overdriveTrial(this),
            onOverdriveTrial   = { trying -> StreamPrefs.setOverdriveTrial(this, trying) },
            onOverdriveChanged = { if (controller === ctrl) phoneControls?.lensChanged() },
            h265Taken      = { server?.h265Taken() ?: false },
        )
        if (intent?.getBooleanExtra(EXTRA_OVERDRIVE, false) == true) ctrl.presetOverdrive()
        if (intent?.getBooleanExtra(EXTRA_RESTARTED, false) == true) ctrl.presetStreamed()
        controller = ctrl
        ctrl.handoffRunner = { step -> phoneControls.takeIf { controller === ctrl }?.settleExposure(step) ?: step() }
        controllerGate.begin(ctrl)
        // Before the first open: the video request that follows then finds the codec it wants and doesn't reopen the camera
        intent?.getStringExtra(EXTRA_CODEC)?.takeIf { it == H264Stream.CODEC_H264 && h264Available }?.let { ctrl.presetCodec(it) }
        stills = StillCapture(this, ctrl, stillJobs,
            onBusy = { busy -> server?.holdViewers(busy) },
            onError = { op, error -> recordControlError(op, error) })
        watchThermalStatus()
        // Only now: a viewer answered before there is a camera to give it would get no picture
        server?.start()

        if (startOff) {
            ctrl.openOff(initialEntry, initialOis)
            setState(StreamState.Streaming, "cameraOffStart")
        } else {
            setState(StreamState.OpeningCamera, "onStartCommand")
            ctrl.open(openId, physId, initialEntry, initialOis)
        }
        return START_NOT_STICKY
    }

    override fun onDestroy() {
        if (started) {  // not for an instance Preview's bind created just to look for a stream
            stopStreaming()
            RecentRuns.save(this, "Stream ended: ${timeText(System.currentTimeMillis())}\n" + buildRunReport())
        }
        releaseOwnership()
        if (instance === this) {
            instance = null
            KeptPhotos.onCancelled = null
        }
        super.onDestroy()
    }

    private fun takeOwnershipLease(): Long {
        val lease = ownershipLeaseId
        ownershipLeaseId = 0L
        return lease
    }

    private fun releaseOwnership() {
        val lease = takeOwnershipLease()
        if (lease != 0L) CameraOwnership.release(lease)
    }

    private fun enumerateAllCameras() {
        val manager = getSystemService(CAMERA_SERVICE) as CameraManager
        val catalogue = CameraWarmup.catalogue(manager)
        allCameras = catalogue.cameras
        allCamerasComplete = catalogue.complete
        val cameras = allCameras
        // Reading the maker's modes can take a moment per lens; the state lists photos for each lens once it's read
        kotlin.concurrent.thread(name = "still-caps", isDaemon = true) {
            for (cam in cameras) {
                StillCatalog.read(manager, cam)?.let { stillCaps[cam.id] = it }
                stillCapsRead.add(cam.id)
            }
        }
    }

    private fun startServer() {
        lateinit var serving: MjpegServer
        serving = MjpegServer(
            port           = DEFAULT_PORT,
            getCamerasJson = ::buildCamerasJson,
            handleControl  = ::handleControlCommand,
            bindAddr       = bindAddr,
            localOnly      = { StreamPrefs.localOnly(this) },
            tokens         = { PairedComputers.tokens(this) },
            onVideoClient  = ::onVideoClient,
            requestKeyFrame = { controller?.requestKeyFrame() },
            onH264Link     = { controller?.onLinkSample(it) },
            dynamicBitrate = { controller?.dynamicBitrate ?: 0 },
            dynamicFull    = { controller?.dynamicFull ?: false },
            startAudio     = ::startAudio,
            stopAudio      = { audio?.stop(); mainHandler.post { showStreamNotification() } },
            sensors        = sensors,
            socketFactory  = PhoneTls.identity(this).serverSocketFactory(),
            udpNetwork     = UdpNetwork.of(this),
            onWifiViewersChanged = { watching -> mainHandler.post {
                if (server === serving) {
                    if (watching) acquireWifiLock() else releaseWifiLocks()
                }
            } },
            handleStill    = ::handleStill,
            stillStatus    = { id, token, rev, allowed -> KeptPhotos.owner(this, token)?.let { stillJobs.status(id, it, rev, STILL_WAIT_MS, allowed) }?.let { Json.encodeToString(StillStatus.serializer(), it) } },
            stillsWaiting  = { token -> Json.encodeToString(StillsWaiting.serializer(), StillsWaiting(KeptPhotos.owner(this, token)?.let(stillJobs::waiting).orEmpty())) },
            stillFile      = { id, token, n, wait, allowed -> KeptPhotos.owner(this, token)?.let { stillJobs.file(id, it, n, if (wait) STILL_FILE_WAIT_MS else 0L, allowed) }?.let { it to stillJobs.publicName(it) } },
            handleChanges  = ::handleChangesRequest,
            onAuthenticated = ::recordAuthenticatedContact,
        )
        server = serving
        serving.open()
        startIdleWatchdog()
    }

    private fun recordAuthenticatedContact(token: String, headers: Map<String, String>, address: String?) {
        PairedComputers.list(this).matchToken(token)?.let { computer ->
            PairedComputers.authenticatedContact(this, computer, headers, address)
        }
    }

    private fun handleChangesRequest(query: String, stillAllowed: () -> Boolean): String? {
        val result = phoneControls?.waitForChanges(query, stillAllowed = stillAllowed) ?: return null
        return Json.encodeToString(ChangesResult.serializer(), result)
    }

    // Null when the mic is recording; otherwise the reason the desktop shows.
    private fun startAudio(): MicProblem? {
        val mic = audio ?: AudioStreamer(this, { phoneControls?.setMicSilenced(it) }) { chunk -> server?.sendAudio(chunk) }.also { audio = it }
        if (!mic.permitted()) {
            // The setup card on the phone offers it from now on.
            getSharedPreferences(PREFS_SETUP, MODE_PRIVATE).edit().putBoolean(KEY_MIC_WANTED, true).apply()
            return MicProblem.PERMISSION
        }
        // Under WaitingService the mic type can arrive after the stream started, so read it fresh.
        if (!(if (covered) WaitingService.hasMic else micForeground)) {
            // Recording in the background needs the microphone service type, added now the permission is there.
            // Under WaitingService it can't be added from here; it picks the mic up the next time the app opens.
            try {
                if (covered) error("waiting without the microphone type")
                startForegroundCompat(withMic = true)
            } catch (_: Exception) {
                return MicProblem.OPEN_APP
            }
        }
        if (!mic.start()) return MicProblem.IN_USE
        mainHandler.post { showStreamNotification() }
        return null
    }

    // The newest viewer's route picks the codec; viewers of the other one lose their stream.
    private fun onVideoClient(codec: String, token: String?, usb: Boolean) {
        val ctrl = controller ?: return
        // Another computer watching this one's stream gets it as it is
        val caller = PairedComputers.list(this).matchToken(token)
        if (caller != null && !claim(caller)) return
        if (caller != null && viewer != caller.name to usb) {
            viewer = caller.name to usb
            mainHandler.post { showStreamNotification() }
        }
        if (codec == H264Stream.CODEC_H264 && !h264Available) return  // the reader sees no data and gives up
        if (codec == H264Stream.CODEC_H264) {
            ctrl.setViewerOnWifi(!usb)
            server?.dynamicH264 = ctrl.dynamicOn
        }
        // Failed once this stream: stay on MJPEG rather than reopen, fail and reopen as the reader reconnects.
        if (codec == H264Stream.CODEC_H264 && ctrl.snapshot().codecFailure != null) return
        if (ctrl.wantedCodec == codec) return
        if (codec == H264Stream.CODEC_MJPEG) server?.closeH264Clients() else server?.closeMjpegClients()
        ctrl.setCodec(codec)
    }

    private fun startIdleWatchdog() {
        idleWatchdogRunning.set(false)
        val running = java.util.concurrent.atomic.AtomicBoolean(true)
        idleWatchdogRunning = running
        idleWatchdogThread = kotlin.concurrent.thread(name = "idle-watchdog", isDaemon = true) {
            while (running.get()) {
                Thread.sleep(IDLE_CHECK_INTERVAL_MS)
                if (!running.get()) break
                val srv = server ?: continue
                val since = busySinceMs
                if (since != 0L && IntervalClock.nowMs() - since >= BUSY_STUCK_MS) {
                    mainHandler.post {
                        // A stream that stopped and restarted since this was posted has its own watchdog
                        if (running.get() && state in BUSY_STATES) {
                            setState(StreamState.Failed, "busyTimeout", java.util.concurrent.TimeoutException("stuck in $state"))
                            stopStreaming("busyTimeout")
                        }
                    }
                    continue  // if it settled before the post ran, keep watching; a stop ends this loop
                }
                // It lapses after 12 h on a long stream; on the main thread so it can't race stopStreaming's release
                mainHandler.post { if (running.get()) wakeLock?.let { if (!it.isHeld) it.acquire(WAKE_LOCK_MS) } }
                // A computer taking the video counts too: its status polls can go missing on a weak Wi-Fi link.
                val watched = controller?.hasPreviewSurface() == true || srv.hasActiveViewer()
                if (!watched && srv.idleForMs() >= IDLE_STOP_MS) {
                    android.util.Log.i(TAG, "No desktop activity for ${IDLE_STOP_MS / 1000}s - stopping to save battery")
                    mainHandler.post { if (running.get()) stopStreaming("idleWatchdog") }
                    break
                }
            }
        }
    }

    private fun stopIdleWatchdog() {
        idleWatchdogRunning.set(false)
    }

    private fun getBatteryInfo(): Triple<Int, Boolean, Double> {
        val bm     = getSystemService(BATTERY_SERVICE) as BatteryManager
        val level  = bm.getIntProperty(BatteryManager.BATTERY_PROPERTY_CAPACITY).coerceIn(0, 100)
        val intent = registerReceiver(null, IntentFilter(Intent.ACTION_BATTERY_CHANGED))
        val status = intent?.getIntExtra(BatteryManager.EXTRA_STATUS, -1) ?: -1
        val charging = status == BatteryManager.BATTERY_STATUS_CHARGING
                    || status == BatteryManager.BATTERY_STATUS_FULL
        val tempC  = (intent?.getIntExtra(BatteryManager.EXTRA_TEMPERATURE, 0) ?: 0) / 10.0
        return Triple(level, charging, tempC)
    }

    // What a lens can do doesn't change while the service runs (the encoder check alone costs a query per size), so
    // it's built once per catalogue; each state read fills in the current lens and the photo modes read so far.
    @Volatile private var capabilityCache: Pair<List<CameraEntry>, List<CameraCapability>>? = null

    private fun staticCapabilities(): List<CameraCapability> {
        val cameras = allCameras
        capabilityCache?.takeIf { it.first === cameras }?.let { return it.second }
        val built = cameras.map { e ->
            CameraCapability(
                id = e.id, logicalId = e.logicalId,
                facing = e.facing, focalMm = e.focalMm, lensKind = e.lensKind, sensorOrientation = e.sensorOrientation, current = false,
                hasOis = e.hasOis, isoMin = e.isoMin, isoMax = e.isoMax,
                shutterMinNs = e.shutterMinNs, shutterMaxNs = e.shutterMaxNs,
                supportsManualSensor = e.supportsManualSensor, supportsManualWB = e.supportsManualWB,
                supportsManualFocus = e.supportsManualFocus, supportsAeLock = e.supportsAeLock,
                supportsAwbLock = e.supportsAwbLock, supportsAfLock = e.supportsAfLock, minFocusDistance = e.minFocusDistance,
                aeCompMin = e.aeCompMin, aeCompMax = e.aeCompMax, aeCompStep = e.aeCompStep,
                supportsFlash = e.supportsFlash, hwLevel = e.hwLevel,
                supportedSizes = e.supportedSizes.map { CameraSize(it.width, it.height) },
                h264Sizes = if (h264Available) e.sizesFor(H264Stream.CODEC_H264).filter { H264Encoder.supportsSize(it.width, it.height) }
                    .map { CameraSize(it.width, it.height) } else null,
                supportsFocusPoint = e.maxAfRegions > 0 && e.activeArray != null &&
                    CaptureRequest.CONTROL_AF_MODE_AUTO in e.afModes,
                supportsMeterPoint = e.maxAeRegions > 0 && e.activeArray != null,
                zoomRatioMax = e.zoomRatioMax, cropZoomMax = e.cropZoomMax, freeformCrop = e.freeformCrop, cropTags = true,
                lensZooms = e.lensZooms,
                maxFps = e.aeFpsRanges.maxOfOrNull { it.upper } ?: 0,
                overdrive = e.overdrive.map { OverdriveMode(it.width, it.height, it.rates) },
                capabilities = e.capabilities, focusCalibration = e.focusCalibration, hyperfocal = e.hyperfocal,
            )
        }
        capabilityCache = cameras to built
        return built
    }

    private fun buildCamerasJson(): String {
        // Values and revisions from the same moment, or the computer adopts old values under a new revision
        val pc = phoneControls
        var applied: Pair<String, Long>? = null
        val (snap, changes) = if (pc != null) pc.consistent { applied = pc.applied(); controller?.snapshot() to pc.changesSnapshot() }
            else controller?.snapshot() to null
        val cams = staticCapabilities().map {
            val current = it.id == snap?.currentCamera?.id
            // What can be set on the open lens right now, which Overdrive takes some away from
            val now = if (current) snap?.currentCamera else null
            it.copy(current = current, stills = stillCaps[it.id]?.capability(),
                supportsManualSensor = now?.supportsManualSensor ?: it.supportsManualSensor,
                supportsManualWB = now?.supportsManualWB ?: it.supportsManualWB,
                supportsManualFocus = now?.supportsManualFocus ?: it.supportsManualFocus)
        }
        val (battLevel, battCharging, battTempC) = getBatteryInfo()
        // The size the computer asked for, even while the heat streams a smaller one (heat_width), so it keeps its pick
        val liveSize = controller?.getAskedSize() ?: android.util.Size(streamWidth, streamHeight)
        val wifi = WifiLink.current(this)
        val state = V1State(
            cameras = cams,
            auto = snap?.let { !it.manualExposure } ?: true,
            iso = snap?.iso,
            shutter_ns = snap?.shutterNs,
            wb_manual = snap?.wbGains != null,
            wb_mode = snap?.wbMode ?: PhoneControls.WB_MODE_AUTO,
            wb_kelvin = snap?.wbKelvin,
            wb_tint = snap?.wbTint,
            wb_r = snap?.measuredGains?.red, wb_ge = snap?.measuredGains?.greenEven,
            wb_go = snap?.measuredGains?.greenOdd, wb_b = snap?.measuredGains?.blue,
            ae_lock = snap?.aeLock ?: false,
            awb_lock = snap?.awbLock ?: false,
            af_lock = snap?.afLock ?: false,
            ois = snap?.ois ?: true,
            focus_mode = snap?.focusMode ?: "continuous",
            focus_distance = snap?.focusDistance ?: 0f,
            zoom_ratio = snap?.zoom?.ratio ?: 1f,
            zoom_crop = snap?.zoom?.crop ?: 1f,
            zoom_x = snap?.zoom?.x ?: 0.5f,
            zoom_y = snap?.zoom?.y ?: 0.5f,
            preview_crop = snap?.zoom?.preview?.zoom ?: 1f,
            revs = changes?.revs ?: ControlGroup.zeroRevsWire(),
            origin = changes?.origin ?: ControlGroup.defaultOriginWire(),
            orientation = changes?.orientation,
            applied_session = applied?.first,
            applied_seq = applied?.second,
            lens_focus = snap?.lensFocus,
            frame_iso = snap?.frameIso, frame_shutter_ns = snap?.frameShutterNs,
            af_state = snap?.afState, ae_state = snap?.aeState,
            nr_mode = snap?.nrMode ?: CaptureRequest.NOISE_REDUCTION_MODE_FAST,
            edge_mode = snap?.edgeMode ?: CaptureRequest.EDGE_MODE_FAST,
            ae_comp = snap?.aeComp ?: 0,
            black_level_lock = snap?.blackLevelLock ?: false,
            torch = snap?.torch ?: false,
            jpeg_quality = snap?.jpegQuality ?: 85,
            phone_fps = snap?.phoneFps ?: 30,
            overdrive = controller?.overdriveOn ?: false,
            overdrive_active = controller?.overdriveActive ?: false,
            overdrive_error_code = controller?.overdriveError,
            camera_fps = server?.frameRate?.fps() ?: 0.0,
            codecs = listOfNotNull(H264Stream.CODEC_MJPEG, H264Stream.CODEC_H264.takeIf { h264Available },
                H264Stream.CODEC_H265.takeIf { h264Available && H265Choice.available }),
            codec = snap?.codec ?: H264Stream.CODEC_MJPEG,
            bitrate = snap?.bitrate ?: 0,
            auto_bitrate = snap?.autoBitrate ?: 0,
            dynamic_fps = snap?.dynamicFps ?: 0,
            low_light = snap?.lowLight ?: false,
            h265 = controller?.h265?.running ?: false,
            h265_helps = H265Choice.available && controller?.h265?.helps == true,
            h265_error = controller?.h265?.failure,
            h264_profile = snap?.h264Profile,
            intra_refresh = snap?.intraRefresh == true,
            wifi_band = wifi?.band, wifi_rssi = wifi?.rssi, wifi_mbps = wifi?.mbps,
            heat_fps = snap?.heatFps ?: 0,
            heat_width = snap?.heatWidth ?: 0,
            heat_height = snap?.heatHeight ?: 0,
            heat_paused = controller?.isHeatPaused() ?: false,
            clean_video = controller?.cleanVideo ?: false,
            codec_error_code = snap?.codecFailure?.code,
            codec_error_width = snap?.codecFailure?.width ?: 0,
            codec_error_height = snap?.codecFailure?.height ?: 0,
            codec_unsupported = snap?.codecFailure?.unsupported ?: false,
            active_lens = snap?.activeLens,
            camera_off = controller?.isCameraOff() ?: false,
            camera_error_code = if (controller?.cameraFailed == true) "camera_in_use" else null,
            camera_gone = cameraGone?.name?.lowercase(),
            stats = PhoneStats.shared.report(
                controller?.encoderFps(),
                thermalStatus.takeIf { thermalListener != null },
                thermalHeadroom.takeIf { thermalListener != null },
            ),
            mic_silenced = changes?.mic_silenced ?: false,
            notes = NotesBoard.hasNotes,
            notes_shown = NotesBoard.hasNotes && NotesBoard.shown,
            notes_closed = NotesBoard.hasNotes && NotesBoard.dismissed,
            notes_preview = NotesBoard.wantsScreen && !NotesBoard.shown && controller?.hasPreviewSurface() == true,
            sensors = sensors.available(),
            stream_width = liveSize.width,
            stream_height = liveSize.height,
            battery = battLevel,
            charging = battCharging,
            battery_temp_c = battTempC,
        )
        return Json.encodeToString(V1State.serializer(), state)
    }

    private fun handleControlCommand(params: Map<String, String>): String {
        NotesCommand.parse(params)?.let { return notesControl(it) }
        // The desktop's Stats card is open (1, sent again every few seconds) or closed (0)
        if (params["action"] == "stats") {
            PhoneStats.shared.ask(params["value"] == "1")
            return ok()
        }
        if (controller == null) return err("camera not ready")
        val controls = phoneControls ?: return err("camera not ready")
        return Json.encodeToString(ControlResult.serializer(), controls.handleHttp(params))
    }

    private inner class ServiceControlTarget : ControlTarget {
        private fun requireCtrl(): CameraSessionController =
            controller ?: throw IllegalStateException("camera not ready")

        override fun cameras(): List<CameraEntry> = allCameras

        override fun snapshot(): TargetSnapshot {
            val snap = controller?.snapshot()
            return TargetSnapshot(
                camera = snap?.currentCamera,
                iso = snap?.iso,
                shutterNs = snap?.shutterNs,
                frameIso = snap?.frameIso,
                frameShutterNs = snap?.frameShutterNs,
                aeComp = snap?.aeComp ?: 0,
                aeLock = snap?.aeLock ?: false,
                wbMode = snap?.wbMode ?: PhoneControls.WB_MODE_AUTO,
                wbKelvin = snap?.wbKelvin,
                wbTint = snap?.wbTint,
                awbLock = snap?.awbLock ?: false,
                focusMode = snap?.focusMode ?: "continuous",
                focusDistance = snap?.focusDistance ?: 0f,
                lensFocus = snap?.lensFocus,
                afLock = snap?.afLock ?: false,
                hasMeterPoint = snap?.hasMeterPoint == true,
                focusPoint = snap?.focusPoint,
                zoom = snap?.zoom ?: ZoomRequest(),
                torch = snap?.torch ?: false,
                overdrive = controller?.overdriveActive ?: false,
            )
        }

        override fun switchCamera(entry: CameraEntry) {
            selectCamera(requireCtrl(), entry)
        }
        override fun noteSwitch(number: Long) { requireCtrl().noteSwitch(number) }
        override fun switchResolution(width: Int, height: Int) { requireCtrl().switchResolution(width, height) }
        override fun setIso(iso: Int) { requireCtrl().setIso(iso) }
        override fun setShutter(ns: Long) { requireCtrl().setShutter(ns) }
        override fun setExposure(iso: Int, ns: Long) { requireCtrl().setExposure(iso, ns) }
        override fun setAuto() { requireCtrl().setAuto() }
        override fun setAeComp(steps: Int) { requireCtrl().setAeComp(steps) }
        override fun setAeLock(on: Boolean) { requireCtrl().setAeLock(on) }
        override fun setMeterPoint(x: Float, y: Float, size: Float): Boolean = requireCtrl().setMeterPoint(x, y, size)
        override fun setWbAuto() { requireCtrl().setWbAuto() }
        override fun setWbKelvin(kelvin: Int, tint: Float, gains: FloatArray) {
            requireCtrl().setWbKelvin(kelvin, tint, RggbChannelVector(gains[0], gains[1], gains[2], gains[3]))
        }
        override fun holdWb(): Boolean = requireCtrl().holdWb()
        override fun holdExposure(): ExposureHold = requireCtrl().holdExposure()
        override fun setAwbLock(on: Boolean) { requireCtrl().setAwbLock(on) }
        override fun setFocusMode(mode: String) { requireCtrl().setFocusMode(mode) }
        override fun setFocusDistance(diopters: Float) { requireCtrl().setFocusDistance(diopters) }
        override fun setAfLock(on: Boolean) { requireCtrl().setAfLock(on) }
        override fun setFocusPoint(x: Float, y: Float, size: Float): Boolean =
            requireCtrl().setFocusPoint(x, y, size)
        override fun setZoom(zoom: ZoomRequest) { requireCtrl().setZoom(zoom) }
        override fun setLowLight(on: Boolean) { requireCtrl().setLowLight(on) }
        override fun setOis(on: Boolean) {
            requireCtrl().setOis(on)
            StreamPrefs.updateSelection(this@CameraStreamService) { it.copy(ois = on) }
        }
        override fun setJpegQuality(quality: Int) { requireCtrl().setJpegQuality(quality) }
        override fun setFpsTarget(fps: Int) { requireCtrl().setFpsTarget(fps) }
        override fun setOverdrive(on: Boolean, fps: Int?, size: Pair<Int, Int>?) { requireCtrl().setOverdrive(on, fps, size) }
        override fun setBitrate(bps: Int) {
            val ctrl = requireCtrl()
            ctrl.setBitrate(bps)
            server?.dynamicH264 = ctrl.dynamicOn
        }
        override fun setPictureSteps(list: StepList?) = requireCtrl().setPictureSteps(list)

        override fun setCleanVideo(on: Boolean) {
            val ctrl = requireCtrl()
            ctrl.setCleanVideo(on)
            server?.dynamicH264 = ctrl.dynamicOn
        }
        override fun takesH265(on: Boolean) { requireCtrl().takesH265(on) }
        override fun setNrMode(mode: Int) { requireCtrl().setNrMode(mode) }
        override fun setEdgeMode(mode: Int) { requireCtrl().setEdgeMode(mode) }
        override fun setBlackLevelLock(on: Boolean) { requireCtrl().setBlackLevelLock(on) }
        override fun setTorch(on: Boolean) { requireCtrl().setTorch(on) }
        override fun setCameraOn(on: Boolean) { requireCtrl().setCameraOn(on) }
        override fun requestKeyFrame() { requireCtrl().requestKeyFrame() }
    }

    // Notes don't touch the camera, so they work with it off too
    private fun notesControl(command: NotesCommand): String {
        if (command is NotesCommand.Refused) return err(command.error)
        if (NotesBoard.apply(command)) mainHandler.post { showNotes() }
        return ok()
    }

    // Runs on new text and on every return to Streaming (Preview closing ends in one too); MainActivity.onStart covers the app coming to the front
    private fun showNotes() {
        val info = android.app.ActivityManager.RunningAppProcessInfo()
        android.app.ActivityManager.getMyMemoryState(info)
        val inFront = info.importance <= android.app.ActivityManager.RunningAppProcessInfo.IMPORTANCE_FOREGROUND
        if (!NotesBoard.opensNow(isStreaming, controller?.hasPreviewSurface() == true, inFront)) return
        try {
            startActivity(NotesActivity.intent(this))
        } catch (e: Exception) {
            android.util.Log.w(TAG, "Couldn't open the notes", e)
        }
    }

    // POST /v1/still: {"action": "take", ...StillOptions} starts a photo, {"action": "forget", "id"} deletes its files and cancels it if it is still shooting
    private fun handleStill(params: Map<String, String>, token: String?): String {
        fun answer(started: StillStarted) = Json.encodeToString(StillStarted.serializer(), started)
        fun refuse(code: String, text: String) = answer(StillStarted(ok = false, error = text, code = code))
        val owner = KeptPhotos.owner(this, token) ?: return refuse("camera_off", "This computer isn't paired any more")
        when (params["action"] ?: "take") {
            "forget" -> {
                // One still shooting is cancelled: the camera stops taking the rest and what it already wrote is deleted
                params["id"]?.let { id -> if (stillJobs.forget(id, owner)) stills?.cancel(id) }
                return answer(StillStarted(ok = true))
            }
            "take" -> {}
            else -> return refuse("bad_option", "unknown action '${params["action"]}'")
        }
        val ctrl = controller ?: return refuse("camera_off", "The camera isn't running")
        val capture = stills ?: return refuse("camera_off", "The camera isn't running")
        if (ctrl.isCameraOff() || ctrl.gone != null) return refuse("camera_off", "The camera isn't running")
        val cam = ctrl.snapshot().currentCamera ?: return refuse("camera_off", "The camera isn't running")
        val caps = stillCaps[cam.id] ?: return if (cam.id in stillCapsRead) refuse("unsupported", "This lens can't take photos")
            else refuse("not_ready", "The phone is still finding out what this lens can do")
        val request = when (val parsed = StillOptions.parse(params, caps, ctrl.streamExposure(), ctrl.manualShutterNs())) {
            is StillOptions.Parsed.Refused -> return refuse(parsed.code, parsed.text)
            is StillOptions.Parsed.Ok -> parsed.request
        }
        val id = params["id"]?.takeIf(StillJobs::isId) ?: stillJobs.newId()
        when (stillJobs.start(id, owner, request.shots.size, request.timerMs, StillTiming.backstopMs(request), request.roughBytes(caps), StillTiming.exposureBudgetMs(request))) {
            StillJobs.Start.BUSY -> return refuse("busy", "The phone is already taking a photo")
            StillJobs.Start.FULL -> return refuse("full", "The phone has no room for the photo")
            StillJobs.Start.CANCELLED -> return refuse("interrupted", "The computer cancelled the photo")
            StillJobs.Start.KNOWN -> return answer(StillStarted(ok = true, id = id))
            StillJobs.Start.OK -> {}
        }
        // Removed while this came in: its photos are gone already, and this one mustn't stay behind
        if (KeptPhotos.owner(this, token) == null) {
            stillJobs.forgetOwner(owner)
            return refuse("camera_off", "This computer isn't paired any more")
        }
        capture.start(id, request, caps, cam.id)
        return answer(StillStarted(ok = true, id = id))
    }

    private fun ok()             = Json.encodeToString(ControlResult.serializer(), ControlResult(ok = true))
    private fun err(msg: String) = Json.encodeToString(ControlResult.serializer(), ControlResult(ok = false, error = msg))

    fun stopStreaming(op: String = "stopStreaming") {
        stopIdleWatchdog()
        setState(StreamState.Stopping, op)
        val ctrl = controller
        val leaseToRelease = takeOwnershipLease()
        stills?.stop()
        stills = null
        phoneControls?.close()
        phoneControls = null
        server?.stop()
        if (sensorsMade.isInitialized()) sensors.stopAll()
        audio?.stop()
        wakeLock?.let { if (it.isHeld) it.release() }
        releaseWifiLocks()
        stopWatchingThermalStatus()
        server = null
        NotesBoard.clear()
        streamingSinceMs = 0L
        viewer = null
        // One step with the camera thread's state callbacks, so a late one can't set Streaming after Idle
        controllerGate.end {
            controller = null
            setState(StreamState.Idle, op)
        }
        // Release camera ownership only after CameraSessionController.teardown() has closed the device on its own thread.
        if (ctrl != null) {
            ctrl.stop {
                if (leaseToRelease != 0L) CameraOwnership.release(leaseToRelease)
            }
        } else if (leaseToRelease != 0L) {
            CameraOwnership.release(leaseToRelease)
        }
        // Release session; endpoint stays bound if MainActivity holds a reference.
        SessionEndpoint.holdAfterStop(this)
        SessionEndpoint.release(SessionEndpoint.OWNER_SERVICE)
        if (inForeground) { stopForeground(STOP_FOREGROUND_REMOVE); inForeground = false }
        if (covered) WaitingService.showStreaming(this, false)
        stopSelf(lastStartId)
    }

    // WaitingService is going away. A stream running under it needs its own foreground service now, which Android only
    // allows while the app is on screen; otherwise it stops cleanly instead of losing the camera mid-stream.
    fun onCoverLost() {
        if (!covered) return
        covered = false
        if (state == StreamState.Idle || state == StreamState.Stopping) return
        try {
            startForegroundCompat()
        } catch (e: Exception) {
            android.util.Log.i(TAG, "Waiting stopped mid-stream and the app isn't on screen, stopping", e)
            stopStreaming("waitingStopped")
        }
    }

    private fun createNotificationChannel() {
        val ch = NotificationChannel(CHANNEL_ID, getString(R.string.notif_channel_streaming), NotificationManager.IMPORTANCE_LOW)
        (getSystemService(NOTIFICATION_SERVICE) as NotificationManager).createNotificationChannel(ch)
    }

    private fun buildNotification(): android.app.Notification {
        val pi = PendingIntent.getActivity(this, 0,
            Intent(this, MainActivity::class.java), PendingIntent.FLAG_IMMUTABLE)
        return asLiveUpdate(this, NotificationCompat.Builder(this, CHANNEL_ID)
            .setContentTitle("Telescope").setContentText(streamingText(this))
            .setSmallIcon(R.drawable.ic_notification)
            .setColor(lookColor(R.attr.tsAccent))
            .setColorized(false)
            .setContentIntent(pi).setOngoing(true)).build()
    }

    // Says whether the camera is on: only a notify, since startForeground again from the background is refused.
    @android.annotation.SuppressLint("MissingPermission")
    private fun showStreamNotification() {
        if (controller == null) return
        if (covered) { WaitingService.showStreaming(this, true); return }
        if (!inForeground) return
        (getSystemService(NOTIFICATION_SERVICE) as NotificationManager).notify(NOTIF_ID, buildNotification())
    }

    // The look changed: the running notification takes its colour again, with no restart
    fun refreshNotification() = showStreamNotification()

    private fun startForegroundCompat(withMic: Boolean = AudioStreamer.permitted(this)) {
        micForeground = Foreground.promote(this, NOTIF_ID, buildNotification(), withMic)
        inForeground = true
    }

    // Android wants a started foreground service promoted even when it's about to stop
    private fun promoteAndDrop() {
        try { startForegroundCompat(); stopForeground(STOP_FOREGROUND_REMOVE); inForeground = false } catch (_: Exception) {}
    }

    private fun acquireWakeLock() {
        val pm = getSystemService(POWER_SERVICE) as PowerManager
        wakeLock = pm.newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "telescope::stream")
        wakeLock?.acquire(WAKE_LOCK_MS)
    }

    // Android says it's getting hot before the battery does: the controller lowers the frame rate (called at once with the status now)
    private fun watchThermalStatus() {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.Q) return
        val pm = getSystemService(POWER_SERVICE) as PowerManager
        val listener = PowerManager.OnThermalStatusChangedListener { status ->
            thermalStatus = status
            applyHeat()
        }
        try {
            pm.addThermalStatusListener(ContextCompat.getMainExecutor(this), listener)
            thermalListener = listener
        } catch (e: Exception) {
            recordControlError("thermalStatus", e)
        }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) mainHandler.post(forecastHeat)
    }

    // Android 11 and newer forecast how close to throttling the phone will be: ease off before it gets there
    private val forecastHeat: Runnable = object : Runnable {
        override fun run() {
            if (thermalListener == null || Build.VERSION.SDK_INT < Build.VERSION_CODES.R) return
            val pm = getSystemService(POWER_SERVICE) as PowerManager
            val headroom = runCatching { pm.getThermalHeadroom(HeatStep.FORECAST_S) }.getOrDefault(Float.NaN)
            if (headroom.isFinite() || thermalHeadroom.isFinite()) {  // NaN: not offered, or asked too soon
                thermalHeadroom = headroom
                applyHeat()
            }
            mainHandler.postDelayed(this, HeatStep.FORECAST_EVERY_MS)
        }
    }

    // Only a change: the controller's cool-down starts over with every status it's told
    private fun applyHeat() {
        val status = HeatStep.status(thermalStatus, thermalHeadroom)
        if (status == heatSent) return
        heatSent = status
        controller?.setThermalStatus(status)
    }

    private fun stopWatchingThermalStatus() {
        mainHandler.removeCallbacks(forecastHeat)
        thermalHeadroom = Float.NaN
        thermalStatus = 0
        heatSent = -1
        val listener = thermalListener ?: return
        thermalListener = null
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.Q) return
        val pm = getSystemService(POWER_SERVICE) as PowerManager
        runCatching { pm.removeThermalStatusListener(listener as PowerManager.OnThermalStatusChangedListener) }
    }

    // Wi-Fi power saving with the screen off shows up as short latency spikes. Low latency only works with the screen
    // on and the app in front; high performance covers the rest up to Android 13 (from 14 it's low latency too)
    @Suppress("DEPRECATION")
    private fun acquireWifiLock() {
        if (wifiLocks.isNotEmpty()) return
        val wm = applicationContext.getSystemService(WIFI_SERVICE) as? android.net.wifi.WifiManager ?: return
        val modes = listOfNotNull(
            android.net.wifi.WifiManager.WIFI_MODE_FULL_HIGH_PERF,
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) android.net.wifi.WifiManager.WIFI_MODE_FULL_LOW_LATENCY else null,
        )
        for (mode in modes) {
            try {
                wifiLocks += wm.createWifiLock(mode, "telescope::stream").apply { setReferenceCounted(false); acquire() }
            } catch (e: Exception) {
                recordControlError("wifiLock", e)
            }
        }
    }

    private fun releaseWifiLocks() {
        wifiLocks.forEach { runCatching { if (it.isHeld) it.release() } }
        wifiLocks.clear()
    }
}

// The lenses a phone lists; complete is false when one was left out because reading it failed
class CameraCatalogue(val cameras: List<CameraEntry>, val complete: Boolean)

object CameraWarmup {
    // The list the screens read in the background while the app comes up, so a stream's start doesn't read every lens on the main thread
    private class Warm(val ids: List<String>, val readAtMs: Long, val catalogue: CameraCatalogue)
    @Volatile private var warm: Warm? = null
    @Volatile private var warming = false
    private const val WARM_FOR_MS = 120_000L  // older than this it's read again, whatever the ids say

    fun warmUp(context: Context) {
        val w = warm
        if (warming || (w != null && SystemClock.elapsedRealtime() - w.readAtMs < WARM_FOR_MS)) return
        warming = true
        val manager = context.applicationContext.getSystemService(Context.CAMERA_SERVICE) as CameraManager
        kotlin.concurrent.thread(name = "camera-warm", isDaemon = true) {
            try { enumerateNow(manager) } catch (_: Exception) {} finally { warming = false }
        }
    }

    // The warm list while it's recent and the phone still lists the same camera ids (a plugged-in camera changes them); read afresh otherwise
    fun cameras(manager: CameraManager): List<CameraEntry> = catalogue(manager).cameras

    fun catalogue(manager: CameraManager): CameraCatalogue =
        catalogue(manager.cameraIdList.toList(), SystemClock.elapsedRealtime()) { CameraStreamService.enumerateCatalogue(manager) }

    // Only a complete read is kept: a list missing a lens would send a stream's start to the wrong lens for two minutes
    internal fun catalogue(ids: List<String>, nowMs: Long, read: () -> CameraCatalogue): CameraCatalogue {
        val w = warm
        if (w != null && w.ids == ids && nowMs - w.readAtMs < WARM_FOR_MS) return w.catalogue
        val fresh = read()
        warm = if (fresh.complete) Warm(ids, nowMs, fresh) else null
        return fresh
    }

    internal fun forget() { warm = null }

    private fun enumerateNow(manager: CameraManager) {
        catalogue(manager.cameraIdList.toList(), SystemClock.elapsedRealtime()) { CameraStreamService.enumerateCatalogue(manager) }
    }
}
