package com.telescope

import android.app.AppOpsManager
import android.content.Context
import android.graphics.ImageFormat
import android.graphics.Rect
import android.hardware.camera2.*
import android.hardware.camera2.params.ColorSpaceTransform
import android.hardware.camera2.params.MeteringRectangle
import android.hardware.camera2.params.OutputConfiguration
import android.hardware.camera2.params.RggbChannelVector
import android.hardware.camera2.params.SessionConfiguration
import android.media.ImageReader
import android.os.Build
import android.os.Handler
import android.os.HandlerThread
import android.os.Looper
import android.os.Message
import android.os.Process
import android.os.SystemClock
import android.view.Surface
import java.util.concurrent.Executor

// Read-only snapshot of control state for /v1/state JSON response without exposing mutable fields
data class CameraControlSnapshot(
    val currentCamera:   CameraEntry?,
    val iso:              Int?,
    val shutterNs:        Long?,
    val ois:               Boolean,
    val wbGains:          RggbChannelVector?,
    val measuredGains:    RggbChannelVector?,
    val focusMode:        String,
    val focusDistance:    Float,
    val nrMode:            Int,
    val edgeMode:          Int,
    val aeComp:            Int,
    val blackLevelLock:    Boolean,
    val torch:             Boolean,
    val jpegQuality:       Int,
    val phoneFps:          Int,
    val streamWidth:       Int,
    val streamHeight:      Int,
    val codec:             String,
    val bitrate:           Int,
    val codecFailure:      CodecFailure?,
    val activeLens:        String?,
    val lensFocus:         Float? = null,  // diopters where the lens is focused now, on auto too; null = not known yet
    val frameIso:          Int? = null,  // what the last frame used, on auto exposure too
    val frameShutterNs:    Long? = null,
    val afState:           String? = null,  // CONTROL_AF_STATE and CONTROL_AE_STATE by name, see V1State
    val aeState:           String? = null,
    val autoBitrate:       Int = 0,  // Auto's whole bitrate while it follows the link; 0 = it doesn't
    val dynamicFps:        Int = 0,  // the rate Dynamic stepped down to for a slow link; 0 = the rate asked for
    val lowLight:          Boolean = false,
    val h264Profile:       String? = null,  // "high", "baseline" or "auto" while H.264 runs
    val intraRefresh:      Boolean = false,  // the encoder refreshes the picture gradually instead of with keyframes
    val heatFps:           Int = 0,  // the rate the phone's heat capped the camera at; 0 = not capped
    val heatWidth:         Int = 0,  // the size the phone's heat dropped the stream to; 0 = the size asked for
    val heatHeight:        Int = 0,
    val wbMode:            String = PhoneControls.WB_MODE_AUTO,
    val wbKelvin:          Int? = null,
    val wbTint:            Float? = null,
    val aeLock:            Boolean = false,
    val awbLock:           Boolean = false,
    val afLock:            Boolean = false,
    val zoom:              ZoomRequest = ZoomRequest(),
    val hasMeterPoint:     Boolean = false,
    val focusPoint:        Pair<Float, Float>? = null,
) {
    /** By hand only with both halves set on a lens that takes them; one half alone leaves AE running. */
    val manualExposure: Boolean get() = iso != null && shutterNs != null && currentCamera?.supportsManualSensor == true
}

// Phone-side zoom, as the desktop splits it: a centred CONTROL_ZOOM_RATIO, then a 1/crop SCALER_CROP_REGION
// around (x, y) in 0..1 of that view. Kept normalized, so it carries over a lens switch, clamped to the new lens.
data class ZoomRequest(
    val ratio: Float = 1f, val crop: Float = 1f, val x: Float = 0.5f, val y: Float = 0.5f,
    val preview: PreviewCrop = PreviewCrop(),
) {
    val shown get() = ratio * crop * preview.zoom
    fun forStill(wholePhoto: Boolean): ZoomRequest = if (wholePhoto) copy(crop = 1f, x = 0.5f, y = 0.5f) else this
}

// Only the camera thread consumes changes, once per frame or as part of another control's request.
internal class FrameZoom {
    @Volatile var latest = ZoomRequest()
    private var submitted = latest

    fun pending(): Boolean {
        val z = latest
        return z.ratio != submitted.ratio || z.crop != submitted.crop || z.x != submitted.x || z.y != submitted.y
    }

    fun forRequest(): ZoomRequest = latest.also { submitted = it }
}

// A photo output next to the stream's (StillCapture), never in the repeating request; maxRes: a full resolution mode size
class StillOutput(val surface: Surface, val maxRes: Boolean)

// Owns the Camera2 session lifecycle (device/session/reader) and control state; CameraStreamService owns the HTTP server, notification, and everything outside the camera itself. onFatalError tears the whole session down (camera/session lost); onControlError reports a single failed control change (e.g. exposure) while the stream keeps running on its previous request.
class CameraSessionController(
    private val context: Context,
    initialStreamWidth: Int,
    initialStreamHeight: Int,
    initialPhoneFps: Int = 30,
    private val onFrame: (ByteArray) -> Unit,
    // False while nobody reads the JPEGs: the frame is counted (onFrameSkipped) but not copied out of the reader
    private val frameWanted: () -> Boolean = { true },
    private val onFrameSkipped: () -> Unit = {},
    private val onStateChanged: (StreamState, String, Throwable?) -> Unit,
    private val onFatalError: () -> Unit,
    private val onControlError: (String, Throwable) -> Unit = { _, _ -> },
    private val onH264: (bytes: ByteArray, key: Boolean, config: Boolean) -> Unit = { _, _, _ -> },
    // The encoder failed and the stream went back to MJPEG; the message says why.
    private val onCodecFailed: () -> Unit = {},
    // Called on the camera thread before the camera is opened: false when something else in the app still holds one
    private val freeCamera: () -> Boolean = { true },
    // The app went away in the middle of the last Overdrive try
    overdriveDied: Boolean = false,
    // An Overdrive session is being tried out (true), or it has shown it works or ended (false)
    private val onOverdriveTrial: (Boolean) -> Unit = {},
    // Overdrive took over or let go, so what the lens can do changed
    private val onOverdriveChanged: () -> Unit = {},
    // Whether every computer that watches said it takes H.265
    private val h265Taken: () -> Boolean = { true },
) {
    companion object {
        private const val TAG = "CameraSessionController"
        private const val REOPEN_TRIES = 8        // after the camera failed: up to about 4 s for it to come back
        private const val REOPEN_RETRY_MS = 500L
        private const val ACCESS_LOOK_MS = 2_000L
        private const val OPEN_SETTLE_MS = 5_000L  // how long stop() waits for an open to answer
        private const val CLOSE_WAIT_MS = 1_000L  // how long a session rebuild waits for the old one to say it closed
        private const val ENCODER_CAP_CHECK_MS = 3_000L
        // A new encoder with nothing out this long after the session started, while the camera ran at least this many frames, is silent
        private const val ENCODER_SILENT_MS = 3_000L
        private const val ENCODER_SILENT_RESULTS = 10
        private const val COOL_DOWN_MS = 30_000L
        // Of the time a picture has, the most that drawing for the computer may take
        private const val STEPS_SHARE = 0.4
        private const val STEPS_CHECK_MS = 30_000L
        // False once this phone's encoder was caught ignoring KEY_MAX_FPS_TO_ENCODER; every step is checked until then
        @Volatile var encoderCapWorks: Boolean? = null
        // True once a FrameGate failed here: steps restart the camera from then on, until the app restarts
        @Volatile var gateBroken = false
        // The encoder ignored the cap it was set up with for Overdrive's 60 fps, until the app restarts
        @Volatile private var overdriveNeedsGate = false
    }

    private var cameraDevice: CameraDevice? = null
    private var captureSession: CameraCaptureSession? = null
    private var imageReader: ImageReader? = null
    private val previewRecovery = PreviewRecovery()
    private val torchSettle = TorchSettle()
    private var encoder: H264Encoder? = null
    /** Frames per second the H.264 encoder puts out, null with no encoder running. */
    fun encoderFps(): Double? = encoder?.outputRate?.fps()
    // Light's other format: when to use it, and the surface both encoders take turns on once it has run (until the outputs go)
    val h265 = H265Choice()
    private var lasting: Surface? = null
    // What the stream moved off, let go once the camera has
    private var outgoing: (() -> Unit)? = null
    private var checkingH265 = false
    private var gate: FrameGate? = null  // drops frames for an encoder that ignores the cap; between camera and encoder
    private var handlerThread: HandlerThread? = null
    private var handler: Handler? = null
    @Volatile private var previewSurface: Surface? = null
    // The surface Preview gave: previewSurface is this or what previewSized swapped it for (Preview's GL pass in front of it)
    @Volatile private var previewBase: Surface? = null
    // Told the lens and stream size each time a session is set up with the preview, so its buffer is the right size first.
    // It may answer with a surface to use in place of the one given; null keeps the given one.
    @Volatile private var previewSized: ((String, android.util.Size, Boolean) -> Surface?)? = null
    // Told when the session refused what previewSized gave (Preview's GL pass): Preview then lets it go and draws plain
    @Volatile private var previewRefused: (() -> Unit)? = null
    // Set once a session refused Preview sharing the encoder's output: Preview then gets an output of its own
    @Volatile private var previewUnshared = false

    private data class MeasuredWb(val gains: RggbChannelVector, val ccm: ColorSpaceTransform)

    @Volatile private var currentIso:       Int?  = null  // null = auto AE
    @Volatile private var currentShutterNs: Long? = null  // null = auto AE
    @Volatile private var currentAeLock:    Boolean = false
    // What auto exposure used beyond the sensor's sensitivity range, kept with a manual exposure taken from a frame (null = none)
    @Volatile private var currentPostRawBoost: Int? = null
    private val aeHandoff = AeHandoff()
    // Runs a handoff step (frame or timer) under the phone controls' lock, so the exposure and its revision change together
    @Volatile var handoffRunner: ((() -> AeEnd) -> Unit)? = null
    @Volatile private var currentAwbLock:   Boolean = false
    @Volatile private var currentAfLock:    Boolean = false
    @Volatile private var currentOis:       Boolean = true
    @Volatile private var currentWbGains: RggbChannelVector? = null  // null = auto AWB
    @Volatile private var currentWbMode:  String = PhoneControls.WB_MODE_AUTO
    @Volatile private var currentWbKelvin: Int? = null
    @Volatile private var currentWbTint:  Float? = null
    @Volatile private var heldCCM:        ColorSpaceTransform? = null  // frozen by wb_hold from the same frame as currentWbGains
    @Volatile private var lastCCM:        ColorSpaceTransform? = null
    @Volatile private var lastMeasuredGains: RggbChannelVector? = null
    @Volatile private var lastMeasuredWb: MeasuredWb? = null
    // From capture results, for diagnostics: what the camera really did, as opposed to what it was asked for.
    private val frameDurations = ArrayDeque<Long>()  // SENSOR_FRAME_DURATION of the last frames, guarded by itself
    @Volatile private var appliedFpsRange: android.util.Range<Int>? = null
    // The last frame's ISO and shutter, from one capture result: read apart they could come from two frames
    private class FrameExposure(val iso: Int?, val shutterNs: Long?, val boostPercent: Int?) {
        val held: HeldExposure? get() = if (iso != null && shutterNs != null) HeldExposure(iso, shutterNs, boostPercent ?: 100) else null
        // What the picture really got: the sensor's sensitivity times the boost
        val effectiveIso: Int? get() = held?.effectiveIso ?: iso
    }
    @Volatile private var frameExposure: FrameExposure? = null
    @Volatile private var activeLens: String? = null  // which lens a multi-lens camera is using (capture results)
    @Volatile private var lensFocus: Float? = null  // where the lens is focused (capture results), kept while it moves
    @Volatile private var afState: String? = null
    @Volatile private var aeState: String? = null
    @Volatile private var currentFocusMode:     String = "continuous"
    @Volatile private var currentFocusDistance: Float  = 0f  // diopters; 0 = infinity
    // Set in "point" mode: x, y and size in the stream frame; mapped onto the sensor per request, through the zoom.
    @Volatile private var focusPoint: FloatArray? = null
    // Set by meter_point: like focusPoint, but only metering goes there and focus stays as it is
    @Volatile private var meterPoint: FloatArray? = null
    private val frameZoom = FrameZoom()
    private val zoom get() = frameZoom.latest
    @Volatile private var currentNrMode:         Int     = CaptureRequest.NOISE_REDUCTION_MODE_FAST
    @Volatile private var currentEdgeMode:       Int     = CaptureRequest.EDGE_MODE_FAST
    @Volatile private var currentAeComp:         Int     = 0
    @Volatile private var currentBlackLevelLock: Boolean = false
    // Low light: auto exposure may slow the camera down (to LOW_LIGHT_MIN_FPS where the phone has that) and noise
    // reduction runs at its best, for a dark room
    @Volatile private var currentLowLight: Boolean = false
    @Volatile private var currentTorch:          Boolean = false
    @Volatile private var currentJpegQuality: Int = 85
    @Volatile private var currentPhoneFps:    Int = initialPhoneFps
    // Mutable so switchResolution() can change live; sized by openCamera(). What the camera and encoder run at, which
    // is the asked size unless the phone's heat dropped it (effectiveSize)
    @Volatile private var streamWidth:  Int = initialStreamWidth
    @Volatile private var streamHeight: Int = initialStreamHeight
    // The size the computer asked for, which the state keeps reporting so a hot spell doesn't change its pick
    @Volatile private var askedWidth:   Int = initialStreamWidth
    @Volatile private var askedHeight:  Int = initialStreamHeight
    @Volatile private var codec: String = H264Stream.CODEC_MJPEG
    // The last one asked for, which the camera thread may not have got to yet
    @Volatile var wantedCodec: String = H264Stream.CODEC_MJPEG
        private set
    @Volatile private var requestedBitrate: Int = 0  // 0 = sized from resolution and fps (Auto), H264Stream.DYNAMIC = dynamic, H264Stream.STEADY = Auto that stays put
    // Cleaner video for a run that stacks frames: Dynamic with the encoder's whole range, whatever the bitrate asked for
    @Volatile var cleanVideo: Boolean = false
        private set
    // Whether the H.264 viewer came over Wi-Fi rather than USB: Auto then follows the link too, up to its own bitrate
    @Volatile private var viewerOnWifi = false
    private val autoFollows: Boolean get() = requestedBitrate == 0 && viewerOnWifi && !cleanVideo
    private val bitrateMode: Int get() = if (cleanVideo || autoFollows) H264Stream.DYNAMIC else requestedBitrate
    /** Whether the bitrate follows the link now (Dynamic asked for, Auto over Wi-Fi, or cleaner video). */
    val dynamicOn: Boolean get() = bitrateMode == H264Stream.DYNAMIC
    @Volatile private var dynamic: DynamicBitrate? = null
    // Dynamic's frame rate step, alongside its bitrate: only while Dynamic runs the H.264 stream
    @Volatile private var frameRate: DynamicFrameRate? = null
    @Volatile private var codecFailure: CodecFailure? = null
    // Photo outputs the session carries besides the stream's (StillCapture); dropped when they make it fail
    @Volatile private var stillOutputs: List<StillOutput> = emptyList()
    // StillCapture closed the session to run its own; rebuilds wait for resumeAfterStill, which takes in every change
    @Volatile private var stillPaused = false
    // StillCapture's: the lens changed or the camera reopened or stopped, which ends a photo in flight (camera thread)
    var onStillInterrupted: ((StillRebuild.Cause) -> Unit)? = null
    // StillCapture's: the stream's session is up again after a rebuild, with the photo outputs it kept (camera thread)
    var onStillSessionReady: (() -> Unit)? = null
    // useStillOutputs' answer, given once a session is up or the photo can't go on
    private var stillSetup: ((Boolean) -> Unit)? = null
    // Automatic changes waiting for the photo under way to end (camera thread)
    private val photoHold = PhotoHold<() -> Unit>()
    // The newest result of the repeating request: what auto exposure and focus settled on, for photos
    @Volatile private var lastResult: TotalCaptureResult? = null

    @Volatile private var currentCamera: CameraEntry? = null

    // Set by stop(): work already queued on the camera thread (a switch, a reopen) must not reopen the camera.
    @Volatile private var stopped = false

    // Camera off: device and outputs closed, every setting kept, so turning it back on carries on where it was.
    @Volatile private var cameraOff = false
    // Turning back on: a failure now leaves the camera off rather than ending the stream (and the mic with it).
    @Volatile private var turningOn = false
    // Why the camera is gone mid-stream, while waiting to open it again (cameraGone).
    @Volatile var gone: CameraGone? = null
        private set
    // Too hot: the camera is closed (the stream and mic carry on) until the phone has cooled; see HeatStep.paused.
    @Volatile private var heatPaused = false
    // The camera has made frames for this stream at least once; a camera taken before then fails the start instead.
    @Volatile private var streamedOnce = false
    // The camera didn't come back on; cleared on the next try.
    @Volatile var cameraFailed = false
        private set

    // Guards against stale onOpened/onConfigured callbacks after a new open.
    @Volatile private var cameraGeneration = 0

    // Opens the camera service hasn't answered yet; stop() waits for them so a device that arrives late is closed.
    private val opens = OpensInFlight()

    // Guards against stale onConfigured callbacks from rapid reconfigureSession() calls.
    @Volatile private var sessionGeneration = 0

    fun getCurrentCameraId(): String? = getCurrentCamera()?.id
    fun getCurrentCamera(): CameraEntry? = wantedLens ?: currentCamera
    fun isCameraOff(): Boolean = cameraOff
    fun isHeatPaused(): Boolean = heatPaused
    fun getStreamSize(): android.util.Size = android.util.Size(streamWidth, streamHeight)
    // What the computer picked, which the heat may have dropped the stream below
    fun getAskedSize(): android.util.Size = askedSize().let { (w, h) -> android.util.Size(w, h) }
    // The size picked, even while this codec streams another because the camera only has it for the other one
    fun getPickedSize(): android.util.Size = android.util.Size(askedWidth, askedHeight)
    // The same, or one asked for since that the camera thread hasn't got to yet
    fun getWantedSize(): android.util.Size = wantedSize?.let { (w, h) -> android.util.Size(w, h) } ?: getPickedSize()

    // True while PreviewActivity has a surface attached - the idle watchdog must not stop this.
    fun hasPreviewSurface(): Boolean = previewSurface != null

    /** For diagnostics/logging only - the service logs this alongside every
     *  state transition it's told about via [onStateChanged]. */
    fun currentGeneration(): Int = cameraGeneration

    fun snapshot(): CameraControlSnapshot {
        val frame = frameExposure  // read once: its ISO and shutter belong to one frame
        return snapshotOf(frame)
    }

    private fun snapshotOf(frame: FrameExposure?): CameraControlSnapshot {
        val fp = focusPoint
        val asked = askedSize()
        val masked = overdriveActive
        return CameraControlSnapshot(
            currentCamera   = controlledLens(),
            iso             = currentIso,
            shutterNs       = currentShutterNs,
            ois             = currentOis,
            wbGains         = currentWbGains.takeUnless { masked },
            measuredGains   = lastMeasuredGains,
            focusMode       = if (masked && currentFocusMode == "manual") "continuous" else currentFocusMode,
            focusDistance   = currentFocusDistance,
            nrMode          = currentNrMode,
            edgeMode        = currentEdgeMode,
            aeComp          = currentAeComp,
            blackLevelLock  = currentBlackLevelLock,
            torch           = currentTorch,
            jpegQuality     = currentJpegQuality,
            phoneFps        = currentPhoneFps,
            streamWidth     = asked.first,
            streamHeight    = asked.second,
            codec           = codec,
            bitrate         = currentBitrate(),
            codecFailure    = codecFailure,
            activeLens      = activeLens,
            lensFocus       = lensFocus,
            frameIso        = frame?.effectiveIso,
            frameShutterNs  = frame?.shutterNs,
            afState         = afState,
            aeState         = aeState,
            autoBitrate     = if (autoFollows && codec == H264Stream.CODEC_H264) H264Stream.defaultBitrate(streamWidth, streamHeight, coolFps()) else 0,  // in both of Light's formats
            dynamicFps      = frameRate?.cap ?: 0,
            lowLight        = currentLowLight,
            h264Profile     = encoder?.profile?.wire,
            intraRefresh    = encoder?.intraRefresh == true,
            heatFps         = heatCap()?.takeIf { it < (frameRate?.cap ?: currentPhoneFps) } ?: restFps(),
            heatWidth       = if (heated()) streamWidth else 0,
            heatHeight      = if (heated()) streamHeight else 0,
            wbMode          = if (masked) PhoneControls.WB_MODE_AUTO else currentWbMode,
            wbKelvin        = currentWbKelvin.takeUnless { masked },
            wbTint          = currentWbTint.takeUnless { masked },
            aeLock          = currentAeLock,
            awbLock         = currentAwbLock,
            afLock          = currentAfLock,
            zoom            = zoom,
            hasMeterPoint   = meterPoint != null,
            focusPoint      = if (currentFocusMode == "point" && fp != null) fp[0] to fp[1] else null,
        )
    }

    // The usual rate while Overdrive waits for the phone to stay cool; 0 when it doesn't
    private fun restFps(): Int =
        if (overdrive.allowed && overdriveRest.resting(SystemClock.elapsedRealtime())) usualFps().takeIf { it < currentPhoneFps } ?: 0 else 0

    private fun heated() = (streamWidth to streamHeight) != askedSize()

    // The size picked, or the nearest one this lens has for the codec
    private fun askedSize(): Pair<Int, Int> = CameraRequestSelection.closestSize(askedWidth, askedHeight, codecSizes())

    // With Overdrive on, the sizes that have the rate, or all of its sizes when Dynamic stepped down: the rate can then change without the size
    private fun codecSizes(): List<Pair<Int, Int>> {
        val cam = currentCamera ?: return emptyList()
        if (overdrive.allowed && codec == H264Stream.CODEC_H264 && cam.overdrive.isNotEmpty()) {
            return cam.overdrive.filter { currentPhoneFps in it.rates }.ifEmpty { cam.overdrive }.map { it.width to it.height }
        }
        return cam.sizesFor(codec).map { it.width to it.height }
    }

    private val overdrive = OverdriveSwitch(overdriveDied)
    // The outputs and session are made for Overdrive. Decided in adoptOverdrive only; whatever would change it reopens the camera
    @Volatile var overdriveActive = false
        private set
    val overdriveOn: Boolean get() = overdrive.on
    val overdriveError: String? get() = overdrive.error

    // It has put out pictures at its rate since the outputs were made
    private var overdriveProven = false
    private val overdriveRest = OverdriveRest()

    private fun overdriveRuns(): Boolean = overdrive.allowed && codec == H264Stream.CODEC_H264 && heatCap() == null &&
        !overdriveRest.resting(SystemClock.elapsedRealtime()) &&
        Overdrive.runs(currentCamera?.overdrive.orEmpty(), streamWidth, streamHeight, streamFps())

    // The fastest this lens goes without Overdrive
    private fun usualFps(): Int = currentCamera?.aeFpsRanges?.maxOfOrNull { it.upper } ?: 0

    // The open lens with what can be set on it now
    private fun controlledLens(): CameraEntry? = getCurrentCamera()?.let { if (overdriveActive) Overdrive.lens(it) else it }

    private fun adoptOverdrive() {
        val runs = overdriveRuns()
        if (runs == overdriveActive) return
        overdriveActive = runs
        if (!runs) {
            onOverdriveTrial(false)  // ended by something else before it had shown it works
            // What was set by hand before is back, and a hold made meanwhile gives way to it
            if (manualExposure(currentCamera)) currentAeLock = false
            if (currentWbGains != null) currentAwbLock = false
            if (currentFocusMode == "manual") currentAfLock = false
        }
        onOverdriveChanged()
    }

    /** Overdrive on or off, with the rate and size that go with it in one step so the camera opens once; null leaves one as it is. */
    fun setOverdrive(on: Boolean, fps: Int?, size: Pair<Int, Int>?) {
        val switched = overdrive.set(on)
        if (switched && !on) onOverdriveTrial(false)
        val rate = fps ?: currentPhoneFps
        val rated = rate != currentPhoneFps
        currentPhoneFps = rate
        if (rated || switched) forgetFrameRate()
        if (size != null) wantedSize = size
        post {
            if (switched) overdriveRest.clear()
            // A size asked for after it has its own turn
            size?.takeIf { wantedSize === it }?.let { askedWidth = it.first; askedHeight = it.second }
            val (w, h) = effectiveSize()
            val resized = w != streamWidth || h != streamHeight
            streamWidth = w
            streamHeight = h
            if (resized || rated || overdriveRuns() != overdriveActive) reopen("overdrive")
            else if (switched) onOverdriveChanged()
        }
    }

    // The phone wouldn't, or stopped: back to the usual mode, and not tried again until the switch is turned off and on
    private fun overdriveFailed(code: String, e: Throwable?, tries: Int = REOPEN_TRIES): Boolean {
        if (!overdriveActive) return false
        overdrive.failed(code)
        onOverdriveTrial(false)
        onControlError("overdrive.$code", e ?: IllegalStateException("overdrive $code"))
        forgetFrameRate()
        fitToCodec()
        reopen("overdriveFailed", tries)
        return true
    }

    // Every few seconds: whether the mode gives what it's there for
    private fun watchOverdrive(enc: H264Encoder, watch: OverdriveWatch) {
        handler?.postDelayed({
            if (stopped || encoder !== enc || !overdriveActive) return@postDelayed
            // During a photo there's nothing to judge
            val seen = if (stillPaused || previewRecovery.holding || captureSession == null) watch.skip() else watch.look(enc.encoded, enc.outputRate.fps())
            when (seen) {
                OverdriveWatch.Seen.FINE -> if (!overdriveProven) { overdriveProven = true; onOverdriveTrial(false) }
                OverdriveWatch.Seen.UNSURE -> {}
                OverdriveWatch.Seen.NOT_THINNED -> {
                    // The camera holds the encoder's surface, so a FrameGate comes with a fresh encoder
                    if (gate != null || gateBroken) overdriveFailed(Overdrive.REFUSED, IllegalStateException("can't thin out ${Overdrive.CAMERA_FPS} fps"))
                    else { overdriveNeedsGate = true; reopen("addFrameGate") }
                    return@postDelayed
                }
                OverdriveWatch.Seen.SLOW, OverdriveWatch.Seen.STOPPED -> {
                    overdriveFailed(if (seen == OverdriveWatch.Seen.SLOW) Overdrive.SLOW else Overdrive.STOPPED,
                        IllegalStateException("%.1f fps came out, %d asked for".format(java.util.Locale.ROOT, enc.outputRate.fps(), streamFps())))
                    return@postDelayed
                }
            }
            watchOverdrive(enc, watch)
        }, ENCODER_SILENT_MS)
    }

    // Overdrive ran well before Preview came along: then that's what the phone won't do in it
    private fun refusal(): String = if (overdriveProven && previewSurface != null) Overdrive.PREVIEW else Overdrive.REFUSED

    private fun fitToCodec() {
        val (w, h) = effectiveSize()
        streamWidth = w
        streamHeight = h
    }

    // The size to stream at on this lens: the asked size, or the smaller one the heat calls for
    private fun effectiveSize(): Pair<Int, Int> {
        val asked = askedSize()
        val sizes = codecSizes().ifEmpty { return asked }
        val fpsLeft = heatCap()?.let { it < (frameRate?.cap ?: currentPhoneFps) } == true
        return HeatStep.effective(thermalStatus, asked, sizes, fpsLeft) { w, h ->
            codec != H264Stream.CODEC_H264 || H264Encoder.supportsSize(w, h)
        }
    }

    // The rate the camera and encoder run at: the one asked for, unless Dynamic stepped it down for a slow link
    // or the phone is running hot.
    private fun streamFps(): Int {
        val rate = frameRate?.cap ?: currentPhoneFps
        return heatCap()?.let { minOf(it, rate) } ?: rate
    }

    // The rate asked for, or what the heat leaves of it: what the bitrate is sized for, whatever a slow link does to the rate
    private fun coolFps(): Int = minOf(currentPhoneFps, heatCap() ?: currentPhoneFps)

    // The rate the camera runs at: the stream's, unless the encoder is the one dropping frames for Dynamic's step
    private fun cameraFps(): Int {
        if (overdriveActive) return Overdrive.CAMERA_FPS
        val rate = if (capInEncoder) currentPhoneFps else frameRate?.cap ?: currentPhoneFps
        return heatCap()?.let { minOf(it, rate) } ?: rate
    }

    // Dynamic's step is the encoder dropping frames rather than the camera's session being rebuilt for it
    @Volatile private var capInEncoder = false
    @Volatile private var sessionFps = 0  // the rate the camera's last repeating request was built for
    private var capCheckGeneration = 0
    private var silenceWatched: H264Encoder? = null  // the encoder watched for its first frame
    private var resultsSinceWatch = 0  // camera frames since that watch began

    private fun canCapInEncoder(): Boolean = encoder != null && heatCap() == null &&
        (gate != null || (encoderCapWorks != false && Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q))

    // On the camera thread, after Dynamic stepped: the encoder takes the new rate, or the session is rebuilt for it
    private fun applyFrameRate() {
        if (photoHold.hold("frameRate") { applyFrameRate() }) { encoder?.setBitrate(currentBitrate()); return }
        if (overdriveActive || overdriveRuns()) { reopen("overdriveStep"); return }
        val cap = frameRate?.cap
        val enc = encoder
        // Only from a camera already at the rate asked for: one an earlier step slowed down needs the session rebuilt anyway
        val g = gate
        if (enc != null && g != null && (capInEncoder || (cap != null && sessionFps == currentPhoneFps)) && canCapInEncoder()) {
            g.maxFps = cap  // ours: no need to check it took
            capInEncoder = cap != null
        } else if (enc != null && (capInEncoder || (cap != null && sessionFps == currentPhoneFps)) && canCapInEncoder() &&
            enc.setMaxFps(cap, currentPhoneFps)) {
            capInEncoder = cap != null
            if (cap != null) checkEncoderCap(enc, cap)
        } else {
            uncapEncoder()
            reconfigureSession()
        }
        encoder?.setBitrate(currentBitrate())
    }

    // The session made again for a new rate; Overdrive's encoder is set up for one, so there the camera opens again
    private fun rebuildForRate() { if (overdriveActive || overdriveRuns()) reopen("overdriveRate") else reconfigureSession() }

    // Some encoders take KEY_MAX_FPS_TO_ENCODER and ignore it: a few seconds on, what came out says whether it worked
    private fun checkEncoderCap(enc: H264Encoder, cap: Int) {
        val generation = ++capCheckGeneration
        handler?.postDelayed({ runCapCheck(enc, cap, generation) }, ENCODER_CAP_CHECK_MS)
    }

    private fun runCapCheck(enc: H264Encoder, cap: Int, generation: Int) {
        if (generation != capCheckGeneration || encoder !== enc || !capInEncoder || frameRate?.cap != cap) return
        // A photo's hitch skews what came out, and the fix restarts the camera: checked afresh once it's over
        if (photoHold.hold("capCheck") { checkEncoderCap(enc, cap) }) return
        val out = enc.outputRate.fps()
        // Working, it puts out the cap give or take a frame; ignoring it, the camera's rate (a rung or more above)
        if (out > cap + maxOf(2.0, cap * 0.1)) {
            android.util.Log.i(TAG, "The encoder didn't drop frames for $cap fps ($out came out): restarting the camera instead")
            encoderCapWorks = false
            uncapEncoder()
            // The camera holds the encoder's surface, so a FrameGate comes with a fresh encoder: one reopen, then no more restarts
            if (!gateBroken) { reopen("addFrameGate"); return }
            reconfigureSession()
            encoder?.setBitrate(currentBitrate())
        }
    }

    private fun uncapEncoder() {
        if (!capInEncoder) return
        capInEncoder = false
        capCheckGeneration++
        gate?.maxFps = null
        if (gate == null) encoder?.setMaxFps(null, currentPhoneFps)
    }

    // A FrameGate in front of the encoder; the session has to be rebuilt to send the camera into it
    private fun addGate(first: Boolean = true): Boolean {
        val enc = encoder ?: return false
        if (gate != null) return true
        if (gateBroken) return false
        return try {
            if (first) drew.clear()  // the encoder before still looks up what was drawn into its last pictures
            gate = FrameGate(streamWidth, streamHeight, enc.inputSurface, drew::put) { e -> post { gateFailed(e) } }.also {
                it.budgetMs = stepsBudgetMs()
                it.mayDraw = stepsAllowed
                it.setSteps(pictureSteps)
            }
            true
        } catch (e: Exception) {
            gateBroken = true
            onControlError("frameGate", e)
            false
        }
    }

    // What the computer wants drawn into the pictures, and whether this phone has room for it (looked at when it warms or cools and every half minute)
    private var pictureSteps: StepList? = null
    private val drew = DrewLog()  // one for good: the encoder keeps hold of it
    private var stepsAllowed = true
    private val checkSteps = object : Runnable {
        override fun run() {
            handler?.removeCallbacks(this)
            if (pictureSteps == null) return
            val battery = context.getSystemService(Context.BATTERY_SERVICE) as android.os.BatteryManager
            val level = battery.getIntProperty(android.os.BatteryManager.BATTERY_PROPERTY_CAPACITY)
            val was = stepsAllowed
            stepsAllowed = StepList.allowed(thermalStatus, level, battery.isCharging, was)
            if (was != stepsAllowed) android.util.Log.i(TAG, "Drawing for the computer: $stepsAllowed (thermal status $thermalStatus, battery $level%)")
            gate?.mayDraw = stepsAllowed
            gate?.budgetMs = stepsBudgetMs()
            handler?.postDelayed(this, STEPS_CHECK_MS)
        }
    }

    private fun stepsBudgetMs() = STEPS_SHARE * 1000 / currentPhoneFps.coerceAtLeast(1)

    /** Draw these steps into the pictures for the computer, null for none. The first time puts the gate in, which reopens the camera; it stays in for the run after that. */
    fun setPictureSteps(list: StepList?) = post { applyPictureSteps(list) }

    private fun applyPictureSteps(list: StepList?) {
        if (photoHold.hold("pictureSteps") { applyPictureSteps(list) }) return
        pictureSteps = list
        checkSteps.run()
        val running = gate
        if (running != null) running.setSteps(list)
        else if (list != null && encoder != null && !gateBroken && stepsAllowed && Overdrive.takesGate(overdriveActive, streamFps())) reopen("pictureSteps")
    }

    private fun gateFailed(e: Throwable) {
        if (gate == null) return
        gateBroken = true
        onControlError("frameGate", e)
        reopen("frameGate")  // without it: steps restart the camera again
    }

    // Back to no Dynamic step; the encoder lets every frame through again
    private fun forgetFrameRate() {
        frameRate = null
        if (capInEncoder) post { uncapEncoder() }
    }

    @Volatile private var thermalStatus = 0

    private fun heatCap(): Int? {
        val ranges = currentCamera?.aeFpsRanges?.map { it.lower to it.upper }
        return HeatStep.cap(thermalStatus, currentPhoneFps) { ranges == null || CameraRequestSelection.capsAt(ranges, it) }
    }

    /** Android's thermal status (PowerManager.THERMAL_STATUS_*): severe and up lower the frame rate until it cools. */
    fun setThermalStatus(status: Int) {
        // Hotter applies at once; cooler only once it has held a while, so a status flickering at the edge doesn't
        // rebuild the session every time
        if (status < thermalStatus) {
            val seen = ++thermalSeen
            handler?.postDelayed({ if (seen == thermalSeen) applyThermalStatus(status) }, COOL_DOWN_MS)
        } else {
            thermalSeen++
            post { applyThermalStatus(status) }
        }
    }

    @Volatile private var thermalSeen = 0  // bumped by every status, so a cool-down that waited sees a newer one

    private fun overdriveRested() {
        if (photoHold.hold("overdriveRested", ::overdriveRested)) return
        if (!stopped && overdriveRuns() != overdriveActive) reopen("overdriveRested")
    }

    private fun applyThermalStatus(status: Int) {
        if (photoHold.hold("thermal") { applyThermalStatus(status) }) return
        val before = cameraFps() to streamFps()
        thermalStatus = status
        checkSteps.run()
        overdriveRest.heat(overdriveActive, heatCap() != null, SystemClock.elapsedRealtime())?.let { rest ->
            handler?.postDelayed(::overdriveRested, rest)
        }
        val pause = HeatStep.paused(status, heatPaused)
        if (pause != heatPaused) {
            heatPaused = pause
            android.util.Log.i(TAG, "Thermal status $status: ${if (pause) "paused" else "resumed"}")
            if (pause) {
                if (cameraOff) return  // already closed
                gone = null
                unwatchAvailability()
                teardown()
                onStateChanged(StreamState.Streaming, "heatPause", null)
            } else {
                val (rw, rh) = effectiveSize()
                streamWidth = rw
                streamHeight = rh
                reopen("heatResume")
            }
            return
        }
        if (heatPaused) return  // the size and rate are worked out when it resumes
        // A new size needs a new reader or encoder, so the camera reopens, which picks up the new rate too
        val (w, h) = effectiveSize()
        if (w != streamWidth || h != streamHeight) {
            android.util.Log.i(TAG, "Thermal status $status: ${w}x$h at ${streamFps()} fps")
            streamWidth = w
            streamHeight = h
            reopen("heatSize")
            return
        }
        if (overdriveRuns() != overdriveActive) { reopen("heatOverdrive"); return }
        val after = cameraFps() to streamFps()
        if (after == before) return
        android.util.Log.i(TAG, "Thermal status $status: $after fps")
        reconfigureSession()
        encoder?.setBitrate(currentBitrate())
    }

    private fun currentBitrate(): Int {
        if (bitrateMode != H264Stream.DYNAMIC) {
            return H264Stream.bitrateFor(requestedBitrate, streamWidth, streamHeight, currentPhoneFps)
        }
        val ceiling = when {
            cleanVideo -> H264Stream.cleanCeiling(H264Encoder.maxBitrate)
            // Auto over Wi-Fi: never more than Auto, only less while the link can't carry it
            autoFollows -> H264Stream.defaultBitrate(streamWidth, streamHeight, streamFps())
            else -> H264Stream.dynamicCeiling(streamWidth, streamHeight, streamFps(), H264Encoder.maxBitrate)
        }
        // Kept across a new size or rate: the link is the same one.
        val start = H264Stream.defaultBitrate(streamWidth, streamHeight, currentPhoneFps)
        val d = dynamic?.also { it.rebound(ceiling, start) }
            ?: DynamicBitrate(start, ceiling)
                .also { dynamic = it }
        return d.bitrate
    }

    // The codec a start asked for, set before the first open so there's no second one when the video request arrives.
    fun presetCodec(value: String) {
        wantedCodec = value
        codec = value
    }

    // Overdrive a start asked for, likewise before the first open
    fun presetOverdrive() { overdrive.set(true) }

    // This stream carries on one that ran, so a camera that's gone right now is waited for rather than the end of it
    fun presetStreamed() { streamedOnce = true }

    // Which route the viewer connected to decides the codec; switching rebuilds the output (a reopen).
    fun setCodec(value: String) {
        wantedCodec = value
        post {
            if (value != wantedCodec || value == codec) return@post
            codec = value
            codecFailure = null
            forgetFrameRate()  // the reopen below picks the rate up again
            reopen("setCodec")
        }
    }

    fun setBitrate(bps: Int) {
        if (bps == requestedBitrate) return
        if ((bps == H264Stream.DYNAMIC || bps == 0) && !cleanVideo) dynamic = null  // starts again from the default, like a new stream
        requestedBitrate = bps
        if (cleanVideo) return  // cleaner video holds the encoder; this applies once it ends
        val capped = dropFrameRate()
        post { if (capped) rebuildForRate(); encoder?.setBitrate(currentBitrate()) }
    }

    /** The H.264 viewer came over Wi-Fi (true) or USB: on Auto that decides whether the bitrate follows the link. */
    fun setViewerOnWifi(on: Boolean) {
        if (on == viewerOnWifi) return
        val was = dynamicOn
        viewerOnWifi = on
        if (was == dynamicOn) return
        if (!cleanVideo) dynamic = null  // starts again from Auto's bitrate
        android.util.Log.i(TAG, "Auto ${if (dynamicOn) "follows the Wi-Fi link" else "keeps its bitrate"}")
        val capped = !dynamicOn && dropFrameRate()
        post { if (capped) rebuildForRate(); encoder?.setBitrate(currentBitrate()) }
    }

    // Cleaner video on or off. Dynamic already running keeps what it learnt about the link; one starting begins at the default.
    fun setCleanVideo(on: Boolean) {
        if (on == cleanVideo) return
        val wasDynamic = dynamicOn
        cleanVideo = on
        if (!wasDynamic && dynamicOn) dynamic = null
        android.util.Log.i(TAG, "Cleaner video ${if (on) "on" else "off"}")
        val capped = !dynamicOn && dropFrameRate()
        post { if (capped) rebuildForRate(); encoder?.setBitrate(currentBitrate()) }
    }

    // Back to the rate asked for; true if Dynamic had stepped it down, so the session needs the rate again.
    private fun dropFrameRate(): Boolean {
        val capped = frameRate?.cap != null && !capInEncoder
        forgetFrameRate()
        return capped
    }

    /** The bitrate Dynamic set, or 0 when it's off. */
    val dynamicBitrate: Int get() = if (dynamicOn) dynamic?.bitrate ?: 0 else 0

    /** Whether Dynamic found where the link fills up lately (DynamicBitrate.full). */
    val dynamicFull: Boolean get() = dynamicOn && dynamic?.full == true

    /** How the link did lately (MjpegServer, on the encoder's thread); Dynamic moves the bitrate to match, and the
     *  frame rate too once the bitrate alone can't keep it sharp. */
    fun onLinkSample(sample: DynamicBitrate.Sample) {
        if (!dynamicOn || codec != H264Stream.CODEC_H264) return
        val d = dynamic ?: return
        d.update(sample)?.let {
            android.util.Log.i(TAG, "Dynamic: ${it / 1000} kbps (queue ${sample.queueMs} ms, on the way ${sample.routerMs} ms, " +
                "lost ${"%.1f".format(sample.loss * 100)}%, through ${sample.sentBytes * 8 / 250} kbps)")
            encoder?.setBitrate(it)
        }
        // A sample racing setFpsTarget or a lens switch could put back rungs for the rate or lens before; those are
        // rebuilt here
        val camera = currentCamera
        val old = frameRate
        val rate = old?.takeIf { it.askedFps == currentPhoneFps && it.lens === camera } ?: newFrameRate(camera).also {
            frameRate = it
            if (old?.cap != null) post { applyFrameRate() }  // uncapped
        }
        val stepped = rate.update(sample.nowMs, d.bitrate, streamWidth, streamHeight, d.lastStallCutMs, d.output) ?: return
        android.util.Log.i(TAG, "Dynamic: ${stepped} fps for a ${d.bitrate / 1000} kbps link, ${d.output / 1000} used")
        // The encoder drops frames for it where it can; otherwise the session is rebuilt, as the rate is part of
        // its setup (see createSession)
        post { applyFrameRate() }
    }

    private fun newFrameRate(camera: CameraEntry?): DynamicFrameRate {
        val ranges = camera?.aeFpsRanges?.map { it.lower to it.upper }
        return DynamicFrameRate(currentPhoneFps, camera) {
            ranges == null || CameraRequestSelection.capsAt(ranges, it) ||
                (overdrive.allowed && Overdrive.runs(camera.overdrive, streamWidth, streamHeight, it))
        }
    }

    fun requestKeyFrame() { encoder?.requestKeyFrame() }

    /** The computer that streams takes H.265 (its graphics card decodes it), or doesn't (any more). */
    fun takesH265(on: Boolean) = h265.allow(on)

    // Exposure is by hand only with both halves set on a lens that takes them; one half alone leaves AE running
    private fun manualExposure(cam: CameraEntry?): Boolean =
        currentIso != null && currentShutterNs != null && cam?.supportsManualSensor == true

    // Each of these ends an AE handoff in progress in the same step, so a frame can't settle over the new setting
    fun setIso(iso: Int)                    { aeHandoff.override { currentAeLock = false; currentIso = iso; currentPostRawBoost = null }; post { applyExposure() } }
    fun setShutter(ns: Long)                { aeHandoff.override { currentAeLock = false; currentShutterNs = ns };            post { applyExposure() } }
    fun setExposure(iso: Int, ns: Long)     { aeHandoff.override { currentAeLock = false; currentIso = iso; currentShutterNs = ns; currentPostRawBoost = null }; post { applyExposure() } }
    fun setAuto()                           { aeHandoff.override { currentAeLock = false; currentIso = null; currentShutterNs = null; currentPostRawBoost = null }; post { applyExposure() } }
    fun setAeLock(on: Boolean) {
        val cam = getCurrentCamera()
        aeHandoff.override {
            if (on && cam?.supportsAeLock == true) {
                if (!overdriveActive) {
                    currentIso = null
                    currentShutterNs = null
                    currentPostRawBoost = null
                }
                currentAeLock = true
            } else {
                currentAeLock = false
            }
        }
        post { applyExposure() }
    }

    // A off for exposure without a jump: AE locks, and the manual exposure comes from the first frame that reports it locked (see AeHandoff).
    // PENDING answers before that; handoffRunner's step says when it is in, or that AE was left running. A lens with no AE lock takes the current frame at once.
    fun holdExposure(): ExposureHold {
        val cam = controlledLens()
        val frame = frameExposure?.held
        if (cam == null || !cam.supportsManualSensor || frame == null) return ExposureHold.FAILED
        if (!cam.supportsAeLock) {
            aeHandoff.override { settleHandoff(frame) }
            post { applyExposure() }
            return ExposureHold.DONE
        }
        val id = aeHandoff.begin(android.os.SystemClock.elapsedRealtime()) ?: return ExposureHold.PENDING
        post { applyExposure() }
        handler?.postDelayed({
            if (stopped) return@postDelayed
            endHandoff { aeHandoff.onTimeout(id, ::holdAfterGiveUp) }
        }, AeHandoff.TIMEOUT_MS)
        return ExposureHold.PENDING
    }

    // Runs inside AeHandoff's step: the frame's exposure becomes the manual one and the lock is let go with it.
    // The boost folds into the ISO where the lens takes it; what is left over rides on the post-RAW boost.
    private fun settleHandoff(frame: HeldExposure) {
        val cam = getCurrentCamera()
        val wanted = frame.effectiveIso
        val iso = cam?.let { CameraRequestSelection.fitIso(wanted, it) } ?: wanted
        currentIso = iso
        currentShutterNs = cam?.let { CameraRequestSelection.fitShutter(frame.shutterNs, it) } ?: frame.shutterNs
        currentPostRawBoost = CameraRequestSelection.leftoverBoost(wanted, iso, cam?.postRawBoostMax ?: 100)
        currentAeLock = false
    }

    // No locked frame came: the lock the wait had on stays on, as on a lens with no manual exposure, so A off is Hold and the picture doesn't move
    private fun holdAfterGiveUp() {
        currentAeLock = true
    }

    // One handoff step run under the phone controls' lock; a step that ended the wait gets one request with the manual exposure and no lock, or with the lock held
    private fun endHandoff(step: () -> AeEnd) {
        var end = AeEnd.NONE
        val run = handoffRunner
        val tracked = { step().also { end = it } }
        if (run != null) run(tracked) else tracked()
        if (end != AeEnd.NONE) applyExposure()
    }
    fun setOis(on: Boolean)                 { currentOis = on;                  post { applyExposure() } }
    private fun clearManualWb() {
        currentWbGains = null
        currentWbMode = PhoneControls.WB_MODE_AUTO
        currentWbKelvin = null
        currentWbTint = null
        heldCCM = null
    }
    fun setWbKelvin(kelvin: Int, tint: Float, gains: RggbChannelVector) {
        currentAwbLock = false
        currentWbGains = gains
        currentWbMode = PhoneControls.WB_MODE_KELVIN
        currentWbKelvin = kelvin
        currentWbTint = tint
        heldCCM = null
        post { applyExposure() }
    }
    // Freeze the measured gains and colour matrix from the same frame; false until a frame has reported both.
    fun holdWb(): Boolean {
        if (overdriveActive) return false
        val measured = lastMeasuredWb ?: return false
        currentAwbLock = false
        currentWbGains = measured.gains
        heldCCM = measured.ccm
        currentWbMode = PhoneControls.WB_MODE_HOLD
        currentWbKelvin = null
        currentWbTint = null
        post { applyExposure() }
        return true
    }
    fun setWbAuto()                         { currentAwbLock = false; clearManualWb();                  post { applyExposure() } }
    fun setAwbLock(on: Boolean) {
        val cam = getCurrentCamera()
        if (on && cam?.supportsAwbLock == true) {
            if (!overdriveActive) clearManualWb()
            currentAwbLock = true
        } else {
            currentAwbLock = false
        }
        post { applyExposure() }
    }
    fun setJpegQuality(q: Int)              { currentJpegQuality = q;           post { applyExposure() } }
    fun setFpsTarget(fps: Int) {
        val changed = fps != currentPhoneFps || frameRate?.cap != null
        currentPhoneFps = fps
        forgetFrameRate()  // a new rate asked for: Dynamic starts from it
        // A new rate goes in the session's own setup too (see createSession), so the session is rebuilt for it
        post {
            gate?.budgetMs = stepsBudgetMs()
            if (changed) rebuildForRate() else applyExposure()
            encoder?.setBitrate(currentBitrate())
        }
    }
    fun setFocusMode(mode: String) {
        val wasAfLock = currentAfLock
        currentAfLock = false
        currentFocusMode = mode
        focusPoint = null
        meterPoint = null
        post { if (wasAfLock && mode == "continuous") applyAfLock(false) else applyExposure() }
    }
    fun setAfLock(on: Boolean) {
        val cam = getCurrentCamera()
        if (on && cam?.supportsAfLock == true) {
            if (currentFocusMode == "point") {
                currentFocusMode = "continuous"
                focusPoint = null
                meterPoint = null
            } else if (currentFocusMode == "manual" && !overdriveActive) {
                currentFocusMode = "continuous"
            }
            currentAfLock = true
            post { applyAfLock(true) }
        } else {
            val wasAfLock = currentAfLock
            currentAfLock = false
            post { if (wasAfLock) applyAfLock(false) else applyExposure() }
        }
    }
    fun setZoom(z: ZoomRequest) {
        frameZoom.latest = z
    }

    // Focus (and meter, when exposure is automatic) on a point of the stream frame. False if this lens
    // can't: no AF regions, no single-shot AF, or no known active array.
    fun setFocusPoint(x: Float, y: Float, size: Float): Boolean {
        val cam = getCurrentCamera() ?: return false
        if (cam.activeArray == null) return false
        if (cam.maxAfRegions <= 0 || CaptureRequest.CONTROL_AF_MODE_AUTO !in cam.afModes) return false
        currentAfLock = false
        focusPoint = floatArrayOf(x, y, size)
        meterPoint = if (cam.maxAeRegions > 0 && !manualExposure(controlledLens())) floatArrayOf(x, y, size) else null
        currentFocusMode = "point"
        post { triggerFocus() }
        return true
    }

    // Meters on a point while exposure is automatic and leaves focus alone; false without AE regions or an active array
    fun setMeterPoint(x: Float, y: Float, size: Float): Boolean {
        val cam = getCurrentCamera() ?: return false
        if (cam.activeArray == null || cam.maxAeRegions <= 0) return false
        meterPoint = floatArrayOf(x, y, size)
        post { applyExposure() }
        return true
    }

    // Overdrive's session only takes the lists it makes from a request
    private fun repeat(session: CameraCaptureSession, request: CaptureRequest) {
        if (session is CameraConstrainedHighSpeedCaptureSession)
            session.setRepeatingBurst(session.createHighSpeedRequestList(request), ccmCaptureCallback, handler)
        else session.setRepeatingRequest(request, ccmCaptureCallback, handler)
    }

    private fun once(session: CameraCaptureSession, request: CaptureRequest) {
        if (session is CameraConstrainedHighSpeedCaptureSession) session.captureBurst(session.createHighSpeedRequestList(request), null, handler)
        else session.capture(request, null, handler)
    }

    private fun sendAfTrigger(camera: CameraDevice, session: CameraCaptureSession, triggerMode: Int) {
        val trigger = newRequest(camera, requestTemplate()).apply {
            addTarget(outputSurface()!!)
            if (!previewRecovery.holding) previewSurface?.let { addTarget(it) }
            applyControls(this, cameraFps())
            set(CaptureRequest.CONTROL_AF_TRIGGER, triggerMode)
        }.build()
        once(session, trigger)
    }

    private fun applyAfLock(lock: Boolean) {
        val s = captureSession ?: return
        val c = cameraDevice ?: return
        try {
            repeat(s, buildRequest(c))
            sendAfTrigger(
                c,
                s,
                if (lock) CaptureRequest.CONTROL_AF_TRIGGER_START else CaptureRequest.CONTROL_AF_TRIGGER_CANCEL,
            )
        } catch (e: Exception) {
            onControlError("applyAfLock", e)
        }
    }

    // AUTO mode holds focus once it locks, so the repeating request keeps it; the trigger starts the sweep.
    // A session being rebuilt can't take the trigger: it goes out once the next one is running (startRepeating)
    private var focusTriggerWaiting = false

    private fun triggerFocus() {
        val s = captureSession
        val c = cameraDevice
        if (s == null || c == null) { focusTriggerWaiting = true; return }
        focusTriggerWaiting = false
        sendFocusTrigger(c, s)
    }

    private fun sendFocusTrigger(c: CameraDevice, s: CameraCaptureSession) {
        try {
            repeat(s, buildRequest(c))
            // Focus runs by itself in Overdrive and follows the region; a trigger would only stop it where it is
            if (overdriveActive) return
            // Built from every current setting: this frame reaches the stream, so template exposure or white balance would flash it
            val trigger = newRequest(c, requestTemplate()).apply {
                addTarget(outputSurface()!!)
                if (!previewRecovery.holding) previewSurface?.let { addTarget(it) }
                applyControls(this, cameraFps())
                set(CaptureRequest.CONTROL_AF_TRIGGER, CaptureRequest.CONTROL_AF_TRIGGER_START)
            }.build()
            once(s, trigger)
        } catch (e: Exception) {
            onControlError("triggerFocus", e)
        }
    }

    private fun applyFocusRegion(builder: CaptureRequest.Builder): Boolean {
        val point = focusPoint ?: return false
        val cam = currentCamera ?: return false
        val rect = meteringRect(point, cam) ?: return false
        setControl(builder, CaptureRequest.CONTROL_MODE, CaptureRequest.CONTROL_MODE_AUTO)
        setControl(builder, CaptureRequest.CONTROL_AF_MODE,
            if (overdriveActive) CaptureRequest.CONTROL_AF_MODE_CONTINUOUS_VIDEO else CaptureRequest.CONTROL_AF_MODE_AUTO)
        setControl(builder, CaptureRequest.CONTROL_AF_REGIONS, arrayOf(rect))
        return true
    }

    private fun applyMeterRegion(builder: CaptureRequest.Builder, manual: Boolean) {
        val point = meterPoint ?: return
        val cam = currentCamera ?: return
        if (cam.maxAeRegions <= 0 || manual) return
        setControl(builder, CaptureRequest.CONTROL_AE_REGIONS, arrayOf(meteringRect(point, cam) ?: return))
    }

    // point: x, y and size in the stream frame, mapped onto the sensor through the zoom
    private fun meteringRect(point: FloatArray, cam: CameraEntry): MeteringRectangle? {
        val area = zoomCrop(cam) ?: cam.activeArray ?: return null
        val region = CameraRequestSelection.meteringRect(point[0], point[1], point[2], area, streamWidth, streamHeight)
        return MeteringRectangle(region[0], region[1], region[2], region[3], MeteringRectangle.METERING_WEIGHT_MAX)
    }
    fun setFocusDistance(d: Float)          { currentFocusDistance = d;         post { applyExposure() } }
    fun setNrMode(m: Int)                   { currentNrMode = m;                post { applyExposure() } }
    fun setLowLight(on: Boolean) {
        if (on == currentLowLight) return
        currentLowLight = on
        // The frame rate range is part of the session's setup (see createSession), so the session is rebuilt for it; Overdrive has its own
        post { if (!overdriveActive) reconfigureSession() }
    }
    fun setEdgeMode(m: Int)                 { currentEdgeMode = m;              post { applyExposure() } }
    fun setAeComp(v: Int)                   { currentAeComp = v;                post { applyExposure() } }
    fun setBlackLevelLock(on: Boolean)      { currentBlackLevelLock = on;       post { applyExposure() } }
    fun setTorch(on: Boolean)               { currentTorch = on;                post { applyExposure() } }

    fun open(cameraId: String, physicalCameraId: String?, initialEntry: CameraEntry, initialOis: Boolean) {
        currentCamera = initialEntry
        currentOis = initialOis
        startThread()
        post { openCamera(cameraId, physicalCameraId) }
    }

    // A stream that starts with the camera off: nothing opens until setCameraOn(true).
    fun openOff(initialEntry: CameraEntry, initialOis: Boolean) {
        currentCamera = initialEntry
        currentOis = initialOis
        cameraOff = true
        startThread()
    }

    fun setCameraOn(on: Boolean) {
        post { if (on) turnCameraOn() else turnCameraOff() }
    }

    private fun turnCameraOff() {
        if (cameraOff) return
        cameraOff = true
        turningOn = false
        gone = null  // off on purpose: no longer waiting for it
        unwatchAvailability()
        cameraFailed = false
        teardown()  // also drops a lens switch or reopen still opening
        onStateChanged(StreamState.Streaming, "cameraOff", null)
    }

    private fun turnCameraOn() {
        if (!cameraOff) return
        cameraOff = false
        turningOn = true
        cameraFailed = false
        reopen("cameraOn")
    }

    // A camera that won't come back on stays off with the stream carrying on; any other failure ends the stream.
    private fun fail(op: String, e: Throwable?) {
        if (turningOn) {
            turningOn = false
            cameraOff = true
            teardown()
            cameraFailed = true
            onControlError(op, e ?: IllegalStateException(op))
            onStateChanged(StreamState.Streaming, "$op.cameraStaysOff", null)
            return
        }
        onStateChanged(StreamState.Failed, op, e)
        onFatalError()
    }

    // The camera is gone mid-stream: the stream (and the mic) carries on without it, and it's opened again once it can be.
    // Before the first frame, or while turning back on, it fails as before.
    private fun cameraGone(op: String, e: Throwable?, why: CameraGone) {
        if (turningOn || cameraOff || !streamedOnce) { fail(op, e); return }
        teardown()
        if (gone == null) onControlError(op, e ?: IllegalStateException("another app took the camera"))
        gone = why
        // Streaming, not Recovering, also after a reopen that found it still gone: the busy watchdog would end it
        onStateChanged(StreamState.Streaming, "$op.cameraGone", null)
        watchAvailability()
        retryCamera()
    }

    private fun cameraGone(op: String, e: Exception) = cameraGone(op, e, CameraGone.ofReason((e as? CameraAccessException)?.reason))

    private val retryWait = RetryWait()

    private fun retryCamera(delayMs: Long = retryWait.next(SystemClock.elapsedRealtime())) {
        handler?.removeCallbacks(cameraRetry)
        handler?.postDelayed(cameraRetry, delayMs)
    }

    private val cameraRetry: Runnable = Runnable {
        when {
            stopped || gone == null -> {}
            // Trying would take the lens from the app on screen; onCameraAvailable tries once it's free
            gone == CameraGone.OTHER_APP && openLensId() in busyLenses -> {}
            gone == CameraGone.ACCESS_OFF && accessOff() -> retryCamera(ACCESS_LOOK_MS)
            else -> { unwatchAvailability(); reopen("cameraBack") }
        }
    }

    private fun openLensId(): String? = currentCamera?.let { it.logicalId ?: it.id }

    // Android doesn't tell when access is back, and opening the camera without it puts Android's own question on screen
    private fun accessOff(): Boolean = Build.VERSION.SDK_INT >= Build.VERSION_CODES.S &&
        context.getSystemService(AppOpsManager::class.java)
            .checkOpNoThrow(AppOpsManager.OPSTR_CAMERA, Process.myUid(), context.packageName) == AppOpsManager.MODE_IGNORED

    @Volatile private var availability: CameraManager.AvailabilityCallback? = null
    private val busyLenses = mutableSetOf<String>()  // held by an app, only touched on the camera thread

    private fun watchAvailability() {
        if (availability != null || stopped) return
        busyLenses.clear()
        val callback = object : CameraManager.AvailabilityCallback() {
            override fun onCameraUnavailable(cameraId: String) { busyLenses += cameraId }
            override fun onCameraAvailable(cameraId: String) {
                // Also called once for each lens that was free all along
                if (!busyLenses.remove(cameraId) || gone != CameraGone.OTHER_APP) return
                retryWait.startOver()
                retryCamera()
            }
        }
        availability = callback
        try {
            (context.getSystemService(Context.CAMERA_SERVICE) as CameraManager).registerAvailabilityCallback(callback, handler)
        } catch (e: Exception) {
            availability = null
            onControlError("watchAvailability", e)
        }
    }

    private fun unwatchAvailability() {
        val callback = availability ?: return
        availability = null
        try {
            (context.getSystemService(Context.CAMERA_SERVICE) as CameraManager).unregisterAvailabilityCallback(callback)
        } catch (_: Exception) {}
    }

    // Only the newest of a burst of lens or size changes runs: each one is a full close and reopen of the camera.
    @Volatile private var wantedLens: CameraEntry? = null
    @Volatile private var wantedSize: Pair<Int, Int>? = null
    // The number of the computer's last camera control the camera has carried out, for the frames' tags
    private val switches = SwitchStamp()

    // Queued behind the switch that control asked for. Only requests built from here on carry the number, so a frame still on its way
    // doesn't get it, and a pick of the lens already open builds the request again to carry it
    fun noteSwitch(number: Long) = post {
        switches.number = number
        captureSession?.let(::stillRestartStream)
    }

    fun switchTo(entry: CameraEntry) {
        // Asked again for the lens it's on or going to (the computer resends when a bad link lost the reply): no reopen
        if ((wantedLens ?: currentCamera) == entry) return
        wantedLens = entry
        // Drop unsupported controls and old lens measurements synchronously so state and subsequent controls see them immediately.
        // The torch is kept: the request leaves it off on a lens without a flash, and the computer doesn't read it back.
        // The frame pair a handoff waits for belongs to the old lens
        val reset = LensReset.of(entry, iso = currentIso, shutterNs = currentShutterNs, focusDistance = currentFocusDistance, aeLock = currentAeLock,
            meterPoint = meterPoint != null, wbMode = currentWbMode, awbLock = currentAwbLock, focusMode = currentFocusMode, afLock = currentAfLock)
        aeHandoff.override {
            if (reset.manualExposure) {
                currentIso = null; currentShutterNs = null; currentPostRawBoost = null
            } else {
                if (reset.iso != currentIso) currentPostRawBoost = null
                currentIso = reset.iso; currentShutterNs = reset.shutterNs
            }
            if (reset.aeLock) currentAeLock = false
        }
        currentFocusDistance = reset.focusDistance
        if (reset.manualWb) clearManualWb()
        if (reset.awbLock) currentAwbLock = false
        if (reset.manualFocus || reset.focusPoint) currentFocusMode = "continuous"
        if (reset.afLock) currentAfLock = false
        if (reset.focusPoint) focusPoint = null
        if (reset.meterPoint) meterPoint = null
        clearMeasurements()
        post { if (wantedLens === entry) switchCameraTo(entry) }
    }

    private fun clearMeasurements() {
        lastResult = null; lastCCM = null; lastMeasuredGains = null; lastMeasuredWb = null
        activeLens = null; lensFocus = null; frameExposure = null; afState = null; aeState = null
    }

    // Adds extra output surface for live preview without interrupting MJPEG stream
    fun attachPreviewSurface(
        surface: Surface,
        sized: ((String, android.util.Size, Boolean) -> Surface?)? = null,
        refused: (() -> Unit)? = null,
    ) {
        post { previewBase = surface; previewSurface = surface; previewSized = sized; previewRefused = refused; previewUnshared = false; reconfigureSession() }
    }

    // onDetached fires after surface is dropped and session rebuilt; on a stopped controller, after the camera is closed, as the old
    // session's captures still target the surface until then
    fun detachPreviewSurface(onDetached: (() -> Unit)? = null) {
        val h = handler
        val posted = !stopped && h != null && h.post {
            previewSurface = null
            previewBase = null
            previewSized = null
            previewRefused = null
            previewUnshared = false
            if (stopped) afterStop(onDetached) else reconfigureSession(onDetached)
        }
        if (!posted) { previewSurface = null; previewBase = null; previewSized = null; previewRefused = null; previewUnshared = false; afterStop(onDetached) }
    }

    // Callbacks that wait for a stop to finish closing the camera (guarded by afterStopLock); null once it has
    private val afterStopLock = Any()
    private var afterStopWaiters: MutableList<() -> Unit>? = mutableListOf()

    // Runs [action] now unless the controller is stopped and its camera is still closing: then when that's done
    private fun afterStop(action: (() -> Unit)?) {
        if (action == null) return
        val run = synchronized(afterStopLock) {
            if (!stopped) true else afterStopWaiters?.let { it += action; false } ?: true
        }
        if (run) action()
    }

    private fun stopFinished() {
        val waiting = synchronized(afterStopLock) { afterStopWaiters.also { afterStopWaiters = null } }
        waiting?.forEach { it() }
    }

    // Everything on the camera thread runs through here: an uncaught throw ends the stream, recorded, not the whole app.
    private inner class SafeHandler(looper: Looper) : Handler(looper) {
        override fun dispatchMessage(msg: Message) {
            try {
                super.dispatchMessage(msg)
            } catch (e: Exception) {
                if (stopped) return
                fail("cameraThread", e)
            }
        }
    }

    // A dead preview surface (Preview closing as the session is rebuilt) mustn't end the stream: rebuild once without it.
    private fun retryWithoutPreview(op: String, e: Throwable?, onComplete: (() -> Unit)?): Boolean {
        val surface = previewSurface ?: return false
        val base = previewBase
        if (base != null && surface !== base && previewSized != null) {
            // The host handles refusal per lens and still needs size callbacks on later switches.
            if (previewRefused == null) previewSized = null
            previewSurface = base
            onControlError("$op.passRefused", e ?: IllegalStateException("configure failed"))
            previewRefused?.invoke()
            reconfigureSession(onComplete)
            return true
        }
        if (!previewUnshared && encoder != null) {
            // Some cameras refuse one output shared by two surfaces: try Preview as an output of its own before giving up on it
            previewUnshared = true
            onControlError("$op.previewUnshared", e ?: IllegalStateException("configure failed"))
            reconfigureSession(onComplete)
            return true
        }
        previewSurface = null
        previewBase = null
        previewUnshared = false
        onControlError("$op.previewDropped", e ?: IllegalStateException("configure failed"))
        reconfigureSession(onComplete)
        return true
    }

    // Runs block on the camera thread unless stop() came first.
    private fun post(block: () -> Unit) {
        handler?.post { if (!stopped) block() }
    }

    // Tears down camera/session/reader on the camera thread, after any frame it is copying; caller handles service-level cleanup.
    // onStopped runs once teardown has closed the camera device (on the camera thread when posted, or inline if no thread is active).
    fun stop(onStopped: (() -> Unit)? = null) {
        stopped = true
        unwatchAvailability()
        val h = handler
        val posted = h != null && h.post {
            try {
                teardown()
            } finally {
                // A camera still opening answers later: the thread stays up to close it, and the lease waits for that
                opens.whenSettledOrGivenUp({ giveUp -> h.postDelayed(giveUp, OPEN_SETTLE_MS) }) {
                    runCatching { handlerThread?.quitSafely() }
                    onStopped?.invoke()
                    stopFinished()
                }
            }
        }
        if (!posted) {
            try {
                teardown()
            } finally {
                onStopped?.invoke()
                stopFinished()
            }
        }
    }

    private fun teardown() {
        stillRebuilding(StillRebuild.Cause.OFF)
        // Invalidate in-flight callbacks so they can't resurrect stale camera/session with dead surfaces
        cameraGeneration++
        if (overdriveActive) onOverdriveTrial(false)
        try { captureSession?.stopRepeating() } catch (_: Exception) {}
        try { captureSession?.close()         } catch (_: Exception) {}
        try { cameraDevice?.close()           } catch (_: Exception) {}
        releaseOutputs()
        captureSession = null; cameraDevice = null
    }

    // Which clock the open camera stamps its frames on, for the delay the Stats card shows; null when it can't be read
    private fun stampsAreRealtime(): Boolean? {
        val cam = currentCamera ?: return null
        return try {
            val source = (context.getSystemService(Context.CAMERA_SERVICE) as CameraManager)
                .getCameraCharacteristics(cam.logicalId ?: cam.id)
                .get(CameraCharacteristics.SENSOR_INFO_TIMESTAMP_SOURCE)
            source?.let { it == CameraMetadata.SENSOR_INFO_TIMESTAMP_SOURCE_REALTIME }
        } catch (_: Exception) { null }
    }

    // What to add to an encoder timestamp (us) to put it on the clock the camera's results use, likeliest first (CropLog.begin).
    private fun sensorOffsetsUs(): LongArray = CropLog.offsetsUs(
        PhoneStats.shared.realtimeStamps, Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU,
        (SystemClock.elapsedRealtimeNanos() - System.nanoTime()) / 1000)

    // The open lens's clock, for the crop tags and the Stats delay: it differs from lens to lens, and an encoder outlives a same-size lens switch
    private fun refreshCropClock() {
        PhoneStats.shared.realtimeStamps = stampsAreRealtime()
        CropLog.shared.begin(sensorOffsetsUs())
    }

    // The camera's stream output at the current size: the JPEG reader, or the H.264 encoder's
    // Surface. An encoder that won't start falls back to JPEG and reports it.
    private fun buildOutputs() {
        fitToCodec()  // the codec may have changed since the size was worked out
        adoptOverdrive()
        if (codec == H264Stream.CODEC_H264) {
            refreshCropClock()
            try {
                encoder = makeEncoder(LightFormat.H264, onH264)
                overdriveProven = false
                if (pictureSteps != null && Overdrive.takesGate(overdriveActive, streamFps())) addGate()
                // An encoder known to ignore the cap gets a FrameGate straight away; Dynamic's step is then its job
                if (overdriveActive) {
                    // One that is there for the effects thins out too, or it would draw pictures nobody gets
                    if ((gate != null || overdriveNeedsGate) && streamFps() < Overdrive.CAMERA_FPS) {
                        check(addGate()) { "can't thin out ${Overdrive.CAMERA_FPS} fps" }
                        gate?.maxFps = streamFps()
                    }
                    onOverdriveTrial(true)
                } else if (encoderCapWorks == false && addGate() && frameRate?.cap != null) {
                    gate?.maxFps = frameRate?.cap
                    capInEncoder = true
                }
                return
            } catch (e: Exception) {
                if (overdriveActive) {
                    // The encoder or the thinning out won't do it: the usual mode opens instead
                    overdrive.failed(Overdrive.REFUSED)
                    onControlError("overdrive.${Overdrive.REFUSED}", e)
                    releaseOutputs()
                    buildOutputs()
                    return
                }
                codec = H264Stream.CODEC_MJPEG
                wantedCodec = codec
                forgetFrameRate()  // Dynamic's step was for H.264; JPEG goes back to the rate asked for
                codecFailure = CodecFailure(CodecFailure.UNAVAILABLE, streamWidth, streamHeight)
                onControlError("h264Encoder", e)
                onCodecFailed()
                fitToCodec()
            }
        }
        imageReader = buildImageReader()
    }

    private fun makeEncoder(format: LightFormat, onPacket: (ByteArray, Boolean, Boolean) -> Unit, surface: Surface? = null, fps: Int = streamFps()): H264Encoder {
        lateinit var built: H264Encoder
        // Queued behind a size change, a report from the old encoder must not count against the new one
        built = H264Encoder(currentCamera?.id.orEmpty(), streamWidth, streamHeight, fps, currentBitrate(),
            cameraFps = Overdrive.CAMERA_FPS.takeIf { overdriveActive },
            onFrameAllowed = { timestampNs, key ->
                val mono = System.nanoTime()
                val realtime = SystemClock.elapsedRealtimeNanos()
                val clock = PhoneStats.stampClock(timestampNs / 1000, mono, realtime, PhoneStats.shared.realtimeStamps)
                val sensorNs = when {
                    PhoneStats.shared.realtimeStamps == true && clock == false -> timestampNs + realtime - mono
                    PhoneStats.shared.realtimeStamps == true && clock == true -> timestampNs
                    Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU -> timestampNs
                    else -> null  // Older video outputs may use a different clock from SENSOR_TIMESTAMP.
                }
                val keep = previewRecovery.keep(sensorNs, key)
                if (!keep && previewRecovery.requestKeyframe(SystemClock.uptimeMillis())) built.requestKeyFrame()
                keep
            },
            tagFor = { ptsUs, waitMs -> CropLog.shared.takeTag(ptsUs, waitMs) }, drewFor = drew::of,
            onPacket = onPacket, onError = { e -> post { if (encoder === built) encoderFailed(e) } },
            onReorder = { post { if (encoder === built && codec == H264Stream.CODEC_H264) reordered() } },
            onEncoded = { delay ->
                if (delay != null && PhoneStats.shared.active()) PhoneStats.shared.addEncode(delay)
                if (!built.muted) h265.packet(IntervalClock.nowMs(), delay)
            },
            format = format, lastingSurface = surface)
        return built
    }

    private fun reordered() {
        if (h265.running) h265Failed(H265Choice.REORDERS, IllegalStateException("pictures out of order")) else reopen("h264Reorders")
    }

    // An encoder that takes the stream over: its first keyframe ends what the one before it still sends, and its setup waits for that.
    // It's set up for the same rate, which a slow link may have stepped down since: the bits a frame gets go by it
    private fun takeOverEncoder(format: LightFormat, surface: Surface, before: H264Encoder): H264Encoder {
        var setup: ByteArray? = null
        var has = false
        return makeEncoder(format, { bytes, key, config ->
            when {
                has -> onH264(bytes, key, config)
                config -> setup = bytes
                key -> {
                    has = true
                    before.muted = true
                    setup?.let { onH264(it, false, true) }
                    onH264(bytes, true, false)
                }
            }
        }, surface, before.fps)
    }

    // On every frame of the stream's session: whether the other format should have it
    private fun considerH265() {
        if (encoder == null || codec != H264Stream.CODEC_H264) return
        // Overdrive keeps H.264: a change would make its session again, and it would get the blame for a phone that refuses that
        if (overdriveActive) { h265.rest(); return }
        val cap = frameRate?.cap?.takeIf { capInEncoder }
        when (h265.cameraFrame(IntervalClock.nowMs(), streamWidth, streamHeight, coolFps(), currentBitrate(), cap, h265Taken())) {
            H265Choice.Step.STAY -> {}
            H265Choice.Step.TRY -> checkH265()
            H265Choice.Step.BACK -> toH264()
        }
    }

    // The encoder is tried on drawn pictures first, on a thread of its own, while H.264 carries on
    private fun checkH265() {
        if (checkingH265 || photoHold.busy || stillPaused) return
        checkingH265 = true
        val enc = encoder
        val (w, h) = streamWidth to streamHeight
        val (fps, bps) = (enc?.fps ?: streamFps()) to currentBitrate()
        kotlin.concurrent.thread(name = "h265-check", isDaemon = true) {
            val why = if (H265Choice.encoder(w, h, fps) == null) H265Choice.REFUSED else H265Check.run(w, h, fps, bps)
            post {
                checkingH265 = false
                if (stopped || encoder !== enc || enc == null) return@post
                if (why != null) h265Failed(why, IllegalStateException("H.265 check at ${w}x$h: $why")) else if (!photoHold.busy && !stillPaused) toH265(enc)
            }
        }
    }

    // The new encoder is set up beside the one that runs; the camera's session then moves to it, on a surface that H.264 can take back
    private fun toH265(old: H264Encoder) {
        lasting?.let { surface ->
            // The camera has been moved before
            if (swapEncoder(LightFormat.H265, surface, old)) h265.began(true)
            return
        }
        val surface = try { android.media.MediaCodec.createPersistentInputSurface() } catch (e: Exception) { h265Failed(H265Choice.REFUSED, e); return }
        val next = try { takeOverEncoder(LightFormat.H265, surface, old) } catch (e: Exception) {
            surface.release()
            h265Failed(H265Choice.REFUSED, e)
            return
        }
        android.util.Log.i(TAG, "H.265 from here on, ${streamWidth}x$streamHeight at ${currentBitrate() / 1000} kbps")
        val oldGate = gate
        outgoing = { oldGate?.release(); old.release() }
        lasting = surface
        encoder = next
        gate = null
        if (oldGate != null) addGate(first = false)
        capAgain()
        h265.began(true)
        reconfigureSession(onComplete = ::releaseOutgoing)
    }

    private fun toH264() {
        val old = encoder ?: return
        val surface = lasting ?: return
        h265.began(false)
        if (!swapEncoder(LightFormat.H264, surface, old)) return
        android.util.Log.i(TAG, "H.264 again${h265.failure?.let { ": H.265 was $it" }.orEmpty()}")
        watchForSilence()
    }

    // On the same surface, which one encoder at a time can have: the camera carries on and only the encoder behind it changes
    private fun swapEncoder(to: LightFormat, surface: Surface, old: H264Encoder): Boolean {
        old.muted = true
        old.release()
        encoder = try { takeOverEncoder(to, surface, old) } catch (e: Exception) {
            if (to == LightFormat.H265) h265.failed(H265Choice.REFUSED)
            onControlError("h265Swap", e)
            reopen("h265Swap")
            return false
        }
        capAgain()
        return true
    }

    private fun h265Failed(why: String, e: Throwable) {
        h265.failed(why)
        onControlError("h265Encoder", e)
        if (h265.running) toH264()
    }

    // Dynamic's step goes over to an encoder that took the stream
    private fun capAgain() {
        if (!capInEncoder) return
        val cap = frameRate?.cap
        gate?.let { it.maxFps = cap; return }
        // One format's encoder dropping frames doesn't mean the other's does
        val enc = encoder ?: return
        if (enc.setMaxFps(cap, currentPhoneFps) && cap != null) checkEncoderCap(enc, cap)
    }

    private fun releaseOutgoing() {
        outgoing?.invoke()
        outgoing = null
    }

    // code: a CodecFailure code; all but ENCODER_STOPPED mean it can't do this size or rate here (so trying again
    // won't help), rather than a crash.
    // reopenTries: after the camera itself failed, it can take a moment before it can be opened again.
    private fun encoderFailed(e: Throwable, code: String = CodecFailure.ENCODER_STOPPED, reopenTries: Int = 0) {
        if (codec != H264Stream.CODEC_H264) return
        if (overdriveFailed(Overdrive.STOPPED, e, maxOf(reopenTries, REOPEN_TRIES))) return
        if (h265.running) {
            // H.264 did well here before: it has the stream back, in a fresh session when the camera is what failed
            h265.failed(H265Choice.STOPPED)
            onControlError("h265Encoder", e)
            if (code == CodecFailure.ENCODER_STOPPED) toH264() else reopen("h265Failed", reopenTries)
            return
        }
        codec = H264Stream.CODEC_MJPEG
        wantedCodec = codec
        forgetFrameRate()  // Dynamic's step was for H.264, and it can't step back up on JPEG
        codecFailure = CodecFailure(code, streamWidth, streamHeight)
        onControlError("h264Encoder", e)
        onCodecFailed()
        reopen("encoderFailed", reopenTries)
    }

    // The camera gave up on what the stream asks of it, rather than being taken away; in Overdrive any failure may be that
    private fun cantFeed(error: Int): Boolean = codec == H264Stream.CODEC_H264 &&
        (error == CameraDevice.StateCallback.ERROR_CAMERA_DEVICE || (overdriveActive && CameraGone.ofError(error) == CameraGone.FAILED))

    private fun releaseOutputs() {
        try { imageReader?.close() } catch (_: Exception) {}
        releaseOutgoing()
        gate?.release()
        encoder?.release()
        lasting?.release()
        lasting = null
        h265.began(false)  // the next one is H.264 again
        imageReader = null; encoder = null; gate = null
        stillOutputs = emptyList()  // StillCapture makes its readers again for the new session
        stillPaused = false
        capInEncoder = false  // a new encoder doesn't have the cap: the session takes Dynamic's rate again
        capCheckGeneration++
    }

    private fun outputSurface(): Surface? = gate?.inputSurface ?: encoder?.inputSurface ?: imageReader?.surface

    private fun buildImageReader(): ImageReader {
        val reader = ImageReader.newInstance(streamWidth, streamHeight, ImageFormat.JPEG, 3)
        reader.setOnImageAvailableListener({ r ->
            val image = r.acquireLatestImage() ?: return@setOnImageAvailableListener
            try {
                if (!previewRecovery.keep(image.timestamp)) return@setOnImageAvailableListener
                if (!frameWanted()) { onFrameSkipped(); return@setOnImageAvailableListener }
                val buf   = image.planes[0].buffer
                val bytes = ByteArray(buf.remaining())
                buf.get(bytes)
                onFrame(bytes)
            } catch (e: Exception) {
                if (!stopped) onControlError("frame", e)  // one frame lost; the reader is being rebuilt or closed
            } finally { image.close() }
        }, handler)
        return reader
    }

    private fun startThread() {
        handlerThread = HandlerThread("CamThread").also { it.start() }
        handler       = SafeHandler(handlerThread!!.looper)
    }

    // False when the open mustn't go ahead: the camera isn't free, or a stop came while waiting for it
    private fun claimCamera(op: String): Boolean {
        val free = freeCamera()
        if (stopped) return false
        if (!free) fail(op, IllegalStateException("Preview's camera didn't close"))
        return free
    }

    private fun openCamera(openCameraId: String, physicalCameraId: String?) {
        if (!claimCamera("openCamera")) return
        clearMeasurements()
        buildOutputs()

        val myGeneration = ++cameraGeneration
        val manager = context.getSystemService(Context.CAMERA_SERVICE) as CameraManager
        val open = opens.begin()
        val live = LiveCameras.stream.begin()
        try {
            @Suppress("MissingPermission")
            manager.openCamera(openCameraId, object : CameraDevice.StateCallback() {
                override fun onOpened(camera: CameraDevice) {
                    if (myGeneration != cameraGeneration) { camera.close(); open.end(); return }  // the lease waits for this close
                    open.end()
                    cameraDevice = camera
                    onStateChanged(StreamState.ConfiguringSession, "openCamera.onOpened", null)
                    createSession(camera, physicalCameraId, myGeneration)
                }
                override fun onDisconnected(camera: CameraDevice) {
                    camera.close()
                    open.end()
                    if (myGeneration == cameraGeneration) {
                        cameraDevice = null
                        cameraGone("openCamera.onDisconnected", null, CameraGone.OTHER_APP)
                    }
                }
                override fun onError(camera: CameraDevice, error: Int) {
                    camera.close()
                    open.end()
                    if (myGeneration == cameraGeneration) {
                        cameraDevice = null
                        val e = RuntimeException("Camera2 error code $error")
                        if (cantFeed(error)) {
                            // Same as a reopen: a size or rate the camera can't feed the encoder is MJPEG, not the end
                            encoderFailed(e, CodecFailure.CAMERA_STOPPED, reopenTries = REOPEN_TRIES)
                            return
                        }
                        cameraGone("openCamera.onError", e, CameraGone.ofError(error))
                    }
                }
                override fun onClosed(camera: CameraDevice) { live.end() }
            }, handler)
        } catch (e: Exception) {
            open.end()
            live.end()
            cameraGone("openCamera", e)
        }
    }

    // Returns true when it has taken over (onComplete is then someone else's to call)
    private fun sessionFailed(op: String, e: Throwable?, onComplete: (() -> Unit)?): Boolean {
        // On its way to H.265's surface, which is then what the camera refuses: photos and Preview were fine before it
        if (outgoing != null && h265.running && previewSurface?.isValid != false) {
            encoderFailed(e ?: IllegalStateException("$op: configure failed"), CodecFailure.CAMERA_CANT_FEED)
            return false
        }
        if (stillOutputs.isNotEmpty()) {
            // Photos don't get to break the stream: it goes back without them, and StillCapture shoots on its own
            stillOutputs = emptyList()
            onControlError("$op.stillOutputsDropped", e ?: IllegalStateException("configure failed"))
            reconfigureSession(onComplete)
            return true
        }
        if (usedStreamUseCase && !streamUseCaseRefused) {
            // Retry without the recording hint if the camera refuses it.
            streamUseCaseRefused = true
            onControlError("$op.streamUseCaseDropped", e ?: IllegalStateException("configure failed"))
            reconfigureSession(onComplete)
            return true
        }
        // A Preview that closed meanwhile isn't Overdrive's fault
        if (previewSurface?.isValid != false && overdriveFailed(refusal(), e)) return false
        if (retryWithoutPreview(op, e, onComplete)) return true
        if (codec == H264Stream.CODEC_H264) {
            // The camera can't feed the encoder at this size: MJPEG instead, and codecFailure stops the desktop retrying
            encoderFailed(e ?: IllegalStateException("$op: configure failed"), CodecFailure.CAMERA_CANT_FEED)
            return false
        }
        fail(op, e)
        return false
    }

    // A session without the stream's output would sit in Recovering until the watchdog; fail it now instead
    private fun noOutput(op: String, onComplete: (() -> Unit)?): Boolean {
        if (outputSurface() != null) return false
        fail(op, IllegalStateException("no stream output"))
        onComplete?.invoke()
        return true
    }

    private fun currentTargetSurfaces(): List<Surface> {
        // The preview's buffer follows a lens or size change, or this lens may not offer the old one
        val cam = currentCamera
        val base = previewBase
        if (base != null && cam != null) {
            previewSurface = previewSized?.invoke(cam.id, android.util.Size(streamWidth, streamHeight), overdriveActive) ?: base
        }
        return listOfNotNull(outputSurface(), previewSurface)
    }

    // physId: a lens of a logical camera, streamed on its own; null for the camera as opened.
    private fun createSession(
        camera: CameraDevice, physId: String?,
        generation: Int = cameraGeneration,
        mySession: Int = sessionGeneration,
        onComplete: (() -> Unit)? = null,
    ) {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.P) { createLegacySession(camera, generation, mySession, onComplete); return }
        // Re-check staleness; surfaces may have been cleared concurrently.
        if (generation != cameraGeneration) { onComplete?.invoke(); return }
        val exec   = Executor { cmd -> handler?.post(cmd) }
        try {
            if (noOutput("createSession", onComplete)) return
            usedStreamUseCase = false
            val outCfgs = sessionOutputs(physId, stillOutputs)
            camera.createCaptureSession(SessionConfiguration(
                if (overdriveActive) SessionConfiguration.SESSION_HIGH_SPEED else SessionConfiguration.SESSION_REGULAR, outCfgs, exec,
                object : CameraCaptureSession.StateCallback() {
                    override fun onConfigured(s: CameraCaptureSession) {
                        if (generation != cameraGeneration) { s.close(); onComplete?.invoke(); return }
                        if (mySession == sessionGeneration) { captureSession = s; startRepeating(camera, s); stillSessionReady() }
                        else s.close()
                        onComplete?.invoke()
                    }
                    override fun onConfigureFailed(s: CameraCaptureSession) {
                        if (generation == cameraGeneration && mySession == sessionGeneration) {
                            if (sessionFailed("createSession.onConfigureFailed", null, onComplete)) return
                        }
                        onComplete?.invoke()
                    }
                    override fun onClosed(s: CameraCaptureSession) { sessionClosed(s) }
                }
            ).apply {
                // The frame rate is picked when the session is set up: without it here, a phone can choose a
                // sensor mode that never reaches the rate asked for later (a vivo stuck near 42 at 60 fps).
                setSessionParameters(buildRequest(camera))
            })
        } catch (e: Exception) {
            if (generation == cameraGeneration && mySession == sessionGeneration) {
                if (sessionFailed("createSession", e, onComplete)) return
            }
            onComplete?.invoke()
        }
    }

    @androidx.annotation.RequiresApi(Build.VERSION_CODES.P)
    private fun sessionOutputs(physId: String?, stills: List<StillOutput>): List<OutputConfiguration> {
        val targets = currentTargetSurfaces()
        val video = encoder?.let { gate?.inputSurface ?: it.inputSurface }
        val preview = previewSurface
        // Some lenses feed only one of two video outputs, so Preview shares the encoder's stream
        val shared = !previewUnshared && !overdriveActive && video != null && preview != null && video in targets && preview in targets
        return (if (shared) targets - preview!! else targets).map { surface ->
            OutputConfiguration(surface).also { cfg ->
                if (shared && surface === video) { cfg.enableSurfaceSharing(); cfg.addSurface(preview!!) }
                physId?.let { cfg.setPhysicalCameraId(it) }
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU && encoder != null &&
                    (surface === encoder?.inputSurface || surface === gate?.inputSurface)) {
                    // Encoder and gate frames need the sensor clock instead of video's default monotonic clock.
                    cfg.setTimestampBase(OutputConfiguration.TIMESTAMP_BASE_SENSOR)
                    if (!streamUseCaseRefused && !overdriveActive) applyStreamUseCase(cfg)
                }
            }
        } + stills.map { still -> StillCapture.outputConfig(still, physId) }
    }

    @Suppress("DEPRECATION")
    private fun createLegacySession(
        camera: CameraDevice,
        generation: Int = cameraGeneration,
        mySession: Int = sessionGeneration,
        onComplete: (() -> Unit)? = null,
    ) {
        if (generation != cameraGeneration) { onComplete?.invoke(); return }
        if (noOutput("createLegacySession", onComplete)) return
        val targets = currentTargetSurfaces() + stillOutputs.map { it.surface }
        try {
            camera.createCaptureSession(targets,
                object : CameraCaptureSession.StateCallback() {
                    override fun onConfigured(s: CameraCaptureSession) {
                        if (generation != cameraGeneration) { s.close(); onComplete?.invoke(); return }
                        if (mySession == sessionGeneration) { captureSession = s; startRepeating(camera, s); stillSessionReady() }
                        else s.close()
                        onComplete?.invoke()
                    }
                    override fun onConfigureFailed(s: CameraCaptureSession) {
                        if (generation == cameraGeneration && mySession == sessionGeneration) {
                            if (sessionFailed("createLegacySession.onConfigureFailed", null, onComplete)) return
                        }
                        onComplete?.invoke()
                    }
                    override fun onClosed(s: CameraCaptureSession) { sessionClosed(s) }
                }, handler)
        } catch (e: Exception) {
            if (generation == cameraGeneration && mySession == sessionGeneration) {
                if (sessionFailed("createLegacySession", e, onComplete)) return
            }
            onComplete?.invoke()
        }
    }

    // Rebuilds capture session without reopening device; onComplete fires when terminal state reached.
    // The photo outputs stay in it, so a photo under way carries on (StillCapture asks again for what it dropped)
    private fun reconfigureSession(onComplete: (() -> Unit)? = null, resumingStill: Boolean = false) {
        val camera = cameraDevice ?: run { onComplete?.invoke(); return }
        // The photo's own session has the camera: the stream's comes back with every change once the photo is done
        if (stillPaused && !resumingStill) { onComplete?.invoke(); return }
        stillPaused = false
        stillRebuilding(StillRebuild.Cause.SESSION)
        val old = captureSession
        captureSession = null

        val mySession = ++sessionGeneration
        val generation = cameraGeneration
        // The new session builds its outputs (and Preview swaps or lets go of its GL pass) only once the old one has stopped drawing to them
        whenClosed(old) {
            if (stopped || generation != cameraGeneration || mySession != sessionGeneration) { onComplete?.invoke(); return@whenClosed }
            val cam    = currentCamera
            val physId = if (cam?.logicalId != null) cam.id else null
            createSession(camera, physId, generation, mySession, onComplete)
        }
    }

    // Sessions closing and the session builds waiting for them; only the camera thread touches these
    private val closingSessions = HashSet<CameraCaptureSession>()
    private val afterClosing = ArrayList<() -> Unit>()

    private fun whenClosed(old: CameraCaptureSession?, next: () -> Unit) {
        if (old != null) {
            closingSessions += old
            try { old.stopRepeating() } catch (_: Exception) {}
            try { old.close() } catch (_: Exception) { closingSessions -= old }
            // A session that was closed already never says so again
            handler?.postDelayed({ sessionClosed(old) }, CLOSE_WAIT_MS)
        }
        if (closingSessions.isEmpty()) next() else afterClosing += next
    }

    private fun sessionClosed(session: CameraCaptureSession) {
        if (!closingSessions.remove(session) || closingSessions.isNotEmpty()) return
        val waiting = afterClosing.toList()
        afterClosing.clear()
        waiting.forEach { it() }
    }

    // Tells StillCapture: a photo in flight ends unless only the session is rebuilt
    private fun stillRebuilding(cause: StillRebuild.Cause) {
        if (!StillRebuild.interrupts(cause)) return
        onStillInterrupted?.invoke(cause)
        previewRecovery.reset()
        // After the photo ended, so its outputs aren't taken as refused by this lens
        stillSetup?.let { stillSetup = null; it(false) }
    }

    private fun stillSessionReady() {
        stillSetup?.let { stillSetup = null; it(true) }
        onStillSessionReady?.invoke()
    }

    private fun startRepeating(camera: CameraDevice, session: CameraCaptureSession) {
        torchSettle.reset()
        try {
            repeat(session, buildRequest(camera))
            if (currentAfLock && currentCamera?.supportsAfLock == true) {
                sendAfTrigger(camera, session, CaptureRequest.CONTROL_AF_TRIGGER_START)
            }
            // A tap that arrived while this session was being built: the repeating request has its region, the sweep still has to start
            if (focusTriggerWaiting) {
                focusTriggerWaiting = false
                if (currentFocusMode == "point" && focusPoint != null) sendFocusTrigger(camera, session)
            }
            if (previewRecovery.recovering()) { previewRecovery.restartDeadline(); armPreviewRecovery() }
            turningOn = false
            streamedOnce = true
            if (gone != null) { gone = null; unwatchAvailability() }
            // Only after Camera2 accepts the repeating request are frames guaranteed en route
            onStateChanged(StreamState.Streaming, "startRepeating", null)
            watchForSilence()
        } catch (e: Exception) {  // also IllegalStateException for a session closed meanwhile
            if (stopped || overdriveFailed(refusal(), e)) return
            fail("startRepeating", e)
        }
    }

    // An encoder can take its setup without complaint and then send nothing, which leaves the desktop reconnecting
    // forever. Once the camera has clearly run, a silent one is rebuilt without that setup, and MJPEG
    // takes over when none is left.
    private fun watchForSilence() {
        val enc = encoder ?: return
        if (codec != H264Stream.CODEC_H264 || silenceWatched === enc || h265.running) return  // H265Choice watches its own
        silenceWatched = enc
        resultsSinceWatch = 0
        if (overdriveActive) { watchOverdrive(enc, OverdriveWatch(usualFps(), streamFps())); return }
        handler?.postDelayed({ checkSilence(enc) }, ENCODER_SILENT_MS)
    }

    private fun checkSilence(enc: H264Encoder) {
        if (stopped || encoder !== enc || codec != H264Stream.CODEC_H264 || enc.encoded > 0) return
        // During a photo, or before the camera has really started, there's nothing to judge yet
        if (stillPaused || previewRecovery.holding || resultsSinceWatch < ENCODER_SILENT_RESULTS) {
            handler?.postDelayed({ checkSilence(enc) }, ENCODER_SILENT_MS)
            return
        }
        android.util.Log.w(TAG, "The H.264 encoder sent nothing in $resultsSinceWatch camera frames: rebuilding it")
        onControlError("h264Silent", IllegalStateException("no H.264 output in $resultsSinceWatch camera frames"))
        enc.markSilent()
        reopen("h264Silent")
    }

    // What the stream shows under the current zoom, in request coordinates; null = the whole frame. With a
    // zoom ratio set, Android measures crop and metering regions in the zoomed view, so both use the array.
    private fun zoomCrop(cam: CameraEntry, z: ZoomRequest = zoom): SensorBox? {
        val array = cam.activeArray ?: return null
        val crop = CameraRequestSelection.clamp(z.crop, 1f, cam.cropZoomMax)
        if (crop <= 1f) return null
        val (x, y) = if (cam.freeformCrop) z.x to z.y else 0.5f to 0.5f
        return CameraRequestSelection.cropRect(array, crop, x, y, streamWidth, streamHeight)
    }

    private fun applyZoom(builder: CaptureRequest.Builder, cam: CameraEntry, z: ZoomRequest) {
        val ratio = CameraRequestSelection.clamp(z.ratio, 1f, cam.zoomRatioMax)
        if (ratio > 1f && Build.VERSION.SDK_INT >= Build.VERSION_CODES.R)
            builder.set(CaptureRequest.CONTROL_ZOOM_RATIO, ratio)
        val box = zoomCrop(cam, z) ?: return
        val rect = Rect(box.left, box.top, box.left + box.width, box.top + box.height)
        if (cam.logicalId != null && Build.VERSION.SDK_INT >= Build.VERSION_CODES.P)
            builder.setPhysicalCameraKey(CaptureRequest.SCALER_CROP_REGION, rect, cam.id)  // a lens of a logical camera
        else
            builder.set(CaptureRequest.SCALER_CROP_REGION, rect)
    }

    // The crop the camera says it took this frame with, as the `zoom` control's terms, for the encoder to tag the frame with:
    // a camera may ignore or change the one asked for (Android ignores it at a zoom ratio above 1)
    private fun reportedShare(result: TotalCaptureResult, cam: CameraEntry, area: SensorBox): FloatArray {
        val physical = when {
            cam.logicalId == null -> null
            Build.VERSION.SDK_INT >= Build.VERSION_CODES.S -> result.physicalCameraTotalResults[cam.id]
            Build.VERSION.SDK_INT >= Build.VERSION_CODES.P -> @Suppress("DEPRECATION") result.physicalCameraResults[cam.id]
            else -> null
        }
        val rect = (physical ?: result).get(CaptureResult.SCALER_CROP_REGION)?.let { SensorBox(it.left, it.top, it.width(), it.height()) }
        val ratio = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) result.get(CaptureResult.CONTROL_ZOOM_RATIO) ?: 1f else 1f
        return CameraRequestSelection.shareOf(area, rect, ratio, streamWidth, streamHeight)
    }

    // Some cameras need VIDEO_RECORD for 60 fps. Leave Preview at the default for GPU sampling.
    @Volatile private var usedStreamUseCase = false
    @Volatile private var streamUseCaseRefused = false

    @androidx.annotation.RequiresApi(Build.VERSION_CODES.TIRAMISU)
    private fun applyStreamUseCase(cfg: OutputConfiguration) {
        val useCase = CameraMetadata.SCALER_AVAILABLE_STREAM_USE_CASES_VIDEO_RECORD.toLong()
        val cam = currentCamera ?: return
        val offered = try {
            (context.getSystemService(Context.CAMERA_SERVICE) as CameraManager)
                .getCameraCharacteristics(cam.logicalId ?: cam.id)
                .get(CameraCharacteristics.SCALER_AVAILABLE_STREAM_USE_CASES)
        } catch (_: Exception) { null } ?: return
        if (useCase !in offered) return
        cfg.streamUseCase = useCase
        usedStreamUseCase = true
    }

    // For Copy diagnostics: the rate asked for against what the camera did, and the fastest each output allows here.
    fun frameReport(): String = buildString {
        val cam = currentCamera
        val asked = CameraRequestSelection.pickAeFpsRange(cam?.aeFpsRanges ?: emptyList(), cameraFps(), currentLowLight)
        val template = if (requestTemplate() == CameraDevice.TEMPLATE_RECORD) "record" else "preview"
        val labels = when {
            usedStreamUseCase -> ", VIDEO_RECORD"
            streamUseCaseRefused -> ", VIDEO_RECORD refused"
            else -> ""
        }
        val stepped = (frameRate?.cap?.let { ", Dynamic stepped down to $it for the link" } ?: "") +
            (heatCap()?.let { ", $it for the heat (thermal status $thermalStatus)" } ?: "")
        val dark = if (currentLowLight) ", low light" else ""
        if (overdrive.on) appendLine("Overdrive: ${if (overdriveActive) "camera at ${Overdrive.CAMERA_FPS} fps" else overdrive.error ?: "on, not needed"}")
        appendLine("FPS asked for: $currentPhoneFps$stepped (range $asked$dark, $template template, $codec$labels)")
        val durations = synchronized(frameDurations) { frameDurations.toList() }
        fun ms(ns: Long) = "%.1f".format(java.util.Locale.ROOT, ns / 1e6)
        if (durations.isNotEmpty()) {
            append("Camera did: frame time ${ms(durations.average().toLong())} ms (${ms(durations.min())}-${ms(durations.max())})")
            append(", range ${appliedFpsRange ?: "?"}")
            frameExposure?.shutterNs?.let { append(", exposure ${ms(it)} ms") }
            appendLine()
        }
        val map = try {
            (context.getSystemService(Context.CAMERA_SERVICE) as CameraManager)
                .getCameraCharacteristics(cam?.logicalId ?: cam?.id ?: return@buildString)
                .get(CameraCharacteristics.SCALER_STREAM_CONFIGURATION_MAP)
        } catch (_: Exception) { null } ?: return@buildString
        val size = android.util.Size(streamWidth, streamHeight)
        val fastest = try {
            if (encoder != null) map.getOutputMinFrameDuration(android.media.MediaCodec::class.java, size)
            else map.getOutputMinFrameDuration(ImageFormat.JPEG, size)
        } catch (_: Exception) { 0L }
        append("Outputs: stream ${streamWidth}x$streamHeight fastest ${if (fastest > 0) ms(fastest) + " ms" else "?"}")
        appendLine(if (previewSurface != null) ", plus the phone's preview" else "")
    }

    // H.264 feeds an encoder, so it asks as a video recording: phones like vivo's only run their 60 fps sensor modes
    // for that, and stay at 30 for a preview. MJPEG's JPEG output stays a preview, where JPEG is a normal target.
    private fun requestTemplate(): Int =
        if (codec == H264Stream.CODEC_H264) CameraDevice.TEMPLATE_RECORD else CameraDevice.TEMPLATE_PREVIEW

    // The keys this camera's lens takes in its own settings copy, read once per lens
    private var lensKeysFor: Pair<String, Set<CaptureRequest.Key<*>>>? = null
    private fun lensKeys(cam: CameraEntry): Set<CaptureRequest.Key<*>> {
        lensKeysFor?.takeIf { it.first == cam.id }?.let { return it.second }
        val keys = try {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P)
                (context.getSystemService(Context.CAMERA_SERVICE) as CameraManager)
                    .getCameraCharacteristics(cam.logicalId ?: return emptySet())
                    .availablePhysicalCameraRequestKeys?.toSet().orEmpty()
            else emptySet()
        } catch (_: Exception) { emptySet() }
        lensKeysFor = cam.id to keys
        return keys
    }

    // Into the request, and into the lens's own copy when it has one that takes the key, which would otherwise keep its defaults
    private fun <T> setControl(builder: CaptureRequest.Builder, key: CaptureRequest.Key<T>, value: T) {
        builder.set(key, value)
        val cam = currentCamera ?: return
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.P || cam.logicalId == null || cam.cropZoomMax <= 1f) return
        val lens = CameraRequestSelection.physicalKeyTarget(cam, lensKeys(cam), key) ?: return
        try { builder.setPhysicalCameraKey(key, value, lens) } catch (_: Exception) { }
    }

    // A lens of a logical camera that can be cropped gets its own settings in the request, or applyZoom can't set the crop
    private fun newRequest(device: CameraDevice, template: Int): CaptureRequest.Builder {
        val lens = currentCamera?.let { CameraRequestSelection.physicalSettingsId(it) }
        return if (lens != null && Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) device.createCaptureRequest(template, setOf(lens))
        else device.createCaptureRequest(template)
    }

    // probe: only to ask the camera about a session, so sessionFps stays the running request's
    private fun buildRequest(camera: CameraDevice = cameraDevice!!, probe: Boolean = false): CaptureRequest {
        return newRequest(camera, requestTemplate()).apply {
            addTarget(outputSurface()!!)
            if (!previewRecovery.holding) previewSurface?.let { addTarget(it) }
            val fps = cameraFps()
            if (!probe) sessionFps = fps
            applyControls(this, fps, requestZoom = if (probe) zoom else frameZoom.forRequest())
            setTag(switches.tag(previewRecovery.requestTag()))
        }.build()
    }

    // Every setting the computer made: the stream's repeating request, and the photos taken from it
    // highSpeed: for Overdrive's own session. A photo has an ordinary one, with the stream's look
    private fun applyControls(builder: CaptureRequest.Builder, fps: Int, wholePhoto: Boolean = false, requestZoom: ZoomRequest = zoom,
                              highSpeed: Boolean = overdriveActive) {
        builder.apply {
            val cam = currentCamera?.let { if (overdriveActive) Overdrive.lens(it) else it }
            if (cam != null) applyZoom(this, cam, requestZoom.forStill(wholePhoto))

            // Use CONTROL_MODE_AUTO even in manual AE so AF keeps running independently
            setControl(this, CaptureRequest.CONTROL_MODE, CaptureRequest.CONTROL_MODE_AUTO)
            // A recording template may turn stabilisation on, which crops: framing and zoom here assume the full view
            setControl(this, CaptureRequest.CONTROL_VIDEO_STABILIZATION_MODE, CaptureRequest.CONTROL_VIDEO_STABILIZATION_MODE_OFF)
            // Set in manual exposure too, where AE ignores it: it's also what the session is set up for.
            // Unsupported ranges can fail on some devices; use advertised range
            val fpsRange = if (highSpeed) android.util.Range(fps, fps)
                else CameraRequestSelection.pickAeFpsRange(cam?.aeFpsRanges ?: emptyList(), fps, currentLowLight)
            fpsRange?.let { range ->
                android.util.Log.d(TAG, "AE FPS range for ${cam?.id}: $range (target=$fps)")
                setControl(this, CaptureRequest.CONTROL_AE_TARGET_FPS_RANGE, range)
            }
            // Read once: Auto can clear either from another thread between the check and the use
            val manualIso = currentIso
            val manualShutter = currentShutterNs
            val manual = manualIso != null && manualShutter != null && cam != null && cam.supportsManualSensor
            if (manual) {
                val iso = CameraRequestSelection.clamp(manualIso!!, cam!!.isoMin, cam.isoMax)
                val sht = CameraRequestSelection.clamp(manualShutter!!, cam.shutterMinNs, cam.shutterMaxNs)
                setControl(this, CaptureRequest.CONTROL_AE_MODE, CaptureRequest.CONTROL_AE_MODE_OFF)
                setControl(this, CaptureRequest.SENSOR_SENSITIVITY,   iso)
                currentPostRawBoost?.takeIf { it > 100 }?.let { setControl(this, CaptureRequest.CONTROL_POST_RAW_SENSITIVITY_BOOST, it) }
                setControl(this, CaptureRequest.SENSOR_EXPOSURE_TIME, sht)
                val targetFrameNs = 1_000_000_000L / fps
                setControl(this, CaptureRequest.SENSOR_FRAME_DURATION, targetFrameNs.coerceAtLeast(sht))
            } else {
                setControl(this, CaptureRequest.CONTROL_AE_MODE, CaptureRequest.CONTROL_AE_MODE_ON)
                if (cam?.supportsAeLock == true) {
                    setControl(this, CaptureRequest.CONTROL_AE_LOCK, currentAeLock || aeHandoff.waiting)
                }
            }

            if (currentFocusMode == "point" && applyFocusRegion(this)) {
                // AF_MODE_AUTO with the picked region; set by applyFocusRegion
            } else if (currentFocusMode == "manual" && cam != null && cam.supportsManualFocus) {
                setControl(this, CaptureRequest.CONTROL_AF_MODE, CaptureRequest.CONTROL_AF_MODE_OFF)
                setControl(this, CaptureRequest.LENS_FOCUS_DISTANCE,
                    CameraRequestSelection.clamp(currentFocusDistance, 0f, cam.minFocusDistance))
            } else {
                setControl(this, CaptureRequest.CONTROL_AF_MODE,
                    CameraRequestSelection.pickAfMode(cam?.afModes ?: emptySet(), wantContinuousVideo = true))
            }
            applyMeterRegion(this, manual)

            setControl(this, CaptureRequest.JPEG_QUALITY, currentJpegQuality.toByte())

            // White balance - gains from Kelvin or wb_hold
            val gains = currentWbGains
            if (gains != null && cam?.supportsManualWB == true) {
                setControl(this, CaptureRequest.CONTROL_AWB_MODE, CaptureRequest.CONTROL_AWB_MODE_OFF)
                setControl(this, CaptureRequest.COLOR_CORRECTION_MODE,
                    CameraMetadata.COLOR_CORRECTION_MODE_TRANSFORM_MATRIX)
                setControl(this, CaptureRequest.COLOR_CORRECTION_GAINS, gains)
                (heldCCM ?: lastCCM)?.let { setControl(this, CaptureRequest.COLOR_CORRECTION_TRANSFORM, it) }
            } else {
                setControl(this, CaptureRequest.CONTROL_AWB_MODE, CaptureRequest.CONTROL_AWB_MODE_AUTO)
                setControl(this, CaptureRequest.COLOR_CORRECTION_MODE, CameraMetadata.COLOR_CORRECTION_MODE_FAST)
                if (cam?.supportsAwbLock == true) {
                    setControl(this, CaptureRequest.CONTROL_AWB_LOCK, currentAwbLock)
                }
            }

            // OIS - only ever requested ON if this camera actually advertises it.
            setControl(this, CaptureRequest.LENS_OPTICAL_STABILIZATION_MODE,
                if (currentOis && cam?.hasOis == true) CaptureRequest.LENS_OPTICAL_STABILIZATION_MODE_ON
                else CaptureRequest.LENS_OPTICAL_STABILIZATION_MODE_OFF)

            // NR/edge modes set only if camera advertises them; omit otherwise.
            val nr = if (overdriveActive) CaptureRequest.NOISE_REDUCTION_MODE_FAST else if (currentLowLight) CaptureRequest.NOISE_REDUCTION_MODE_HIGH_QUALITY else currentNrMode
            CameraRequestSelection.pickNrMode(cam?.nrModes ?: emptySet(), nr)?.let {
                setControl(this, CaptureRequest.NOISE_REDUCTION_MODE, it)
            }
            CameraRequestSelection.pickEdgeMode(cam?.edgeModes ?: emptySet(),
                if (overdriveActive) CaptureRequest.EDGE_MODE_FAST else currentEdgeMode)?.let {
                setControl(this, CaptureRequest.EDGE_MODE, it)
            }

            // AE exposure compensation (only meaningful in auto AE)
            if (!manual) {
                val comp = if (cam != null) CameraRequestSelection.clamp(currentAeComp, cam.aeCompMin, cam.aeCompMax)
                           else currentAeComp
                setControl(this, CaptureRequest.CONTROL_AE_EXPOSURE_COMPENSATION, comp)
            }

            setControl(this, CaptureRequest.BLACK_LEVEL_LOCK, currentBlackLevelLock && !overdriveActive)

            // Torch - only if this camera actually has a flash unit.
            setControl(this, CaptureRequest.FLASH_MODE,
                if (currentTorch && cam?.supportsFlash == true) CaptureRequest.FLASH_MODE_TORCH
                else CaptureRequest.FLASH_MODE_OFF)
        }
    }

    // ── For StillCapture, on the camera thread ──────────────────────────────

    fun stillHandler(): Handler? = handler
    fun stillDevice(): CameraDevice? = cameraDevice
    fun stillCamera(): CameraEntry? = currentCamera
    fun stillSession(): CameraCaptureSession? = captureSession
    // A still must use the configured surfaces even if a failed pass is waiting for the session to close.
    fun stillStreamTargets(): List<Surface> = previewRecovery.targets(listOfNotNull(outputSurface(), previewSurface), previewSurface)
    fun stillVideoIsJpeg(): Boolean = imageReader != null
    // Changes with every reopen: a photo started on an older camera stops there
    fun stillGeneration(): Int = cameraGeneration
    fun stillOutputsInSession(outputs: List<StillOutput>): Boolean =
        outputs.isNotEmpty() && stillOutputs === outputs && captureSession != null
    // The lens a multi-lens camera streams from, as the session's outputs name it; null for the camera itself
    fun stillPhysicalId(): String? = currentCamera?.let { if (it.logicalId != null) it.id else null }
    fun stillActiveLens(): String? = activeLens
    fun stillOpticalRatio(): Float = zoom.ratio
    // What decides whether photo outputs fit next to the stream: the lens, the stream's size and its codec
    fun stillStreamKey(): String = "${currentCamera?.id}|${streamWidth}x$streamHeight|$codec${if (overdriveActive) "|overdrive" else ""}"

    // What the stream exposes at: the exposure set by hand, or what auto exposure settled on lately
    fun streamExposure(): StillExposure? {
        val iso = currentIso
        val shutter = currentShutterNs
        if (iso != null && shutter != null && !overdriveActive) return StillExposure(shutter, iso)
        val result = lastResult ?: return null
        val e = result.get(CaptureResult.SENSOR_EXPOSURE_TIME) ?: return null
        val s = result.get(CaptureResult.SENSOR_SENSITIVITY) ?: return null
        return StillExposure(e, s)
    }

    // The shutter the stream's requests set by hand, which a photo's shot without its own exposure keeps; 0 = auto
    fun manualShutterNs(): Long {
        val cam = controlledLens() ?: return 0L
        val shutter = currentShutterNs ?: return 0L
        if (currentIso == null || !cam.supportsManualSensor) return 0L
        return CameraRequestSelection.clamp(shutter, cam.shutterMinNs, cam.shutterMaxNs)
    }

    fun stillHasDigitalCrop(): Boolean = zoom.crop > 1f

    // The torch is on but the stream's session hasn't had it back for long enough to take a photo by it
    fun stillTorchSettling(): Boolean = currentTorch && currentCamera?.supportsFlash == true && !torchSettle.settled

    // Whole photos retain the optical lens ratio and leave digital cropping to the desktop.
    fun stillRequest(device: CameraDevice, template: Int, wholePhoto: Boolean = false): CaptureRequest.Builder =
        newRequest(device, template).also { applyControls(it, cameraFps(), wholePhoto, highSpeed = false) }

    // Whether the session takes these outputs next to the stream's; null when the phone can't say, so it's worth trying
    fun stillsFit(outputs: List<StillOutput>): Boolean? {
        val camera = cameraDevice ?: return false
        if (overdriveActive) return false  // its session only takes video, so photos get one of their own
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.Q) return null
        return try {
            val cfg = SessionConfiguration(SessionConfiguration.SESSION_REGULAR, sessionOutputs(stillPhysicalId(), outputs),
                Executor { it.run() }, object : CameraCaptureSession.StateCallback() {
                    override fun onConfigured(s: CameraCaptureSession) {}
                    override fun onConfigureFailed(s: CameraCaptureSession) {}
                })
            cfg.sessionParameters = buildRequest(camera, probe = true)
            camera.isSessionConfigurationSupported(cfg)
        } catch (_: Exception) { null }
    }

    // Rebuilds the stream's session with these photo outputs as well (empty: none); done(true) once they're in it
    fun useStillOutputs(outputs: List<StillOutput>, done: (Boolean) -> Unit) {
        if (cameraDevice == null || cameraOff) { done(false); return }
        if (stillOutputs === outputs && captureSession != null && !stillPaused) { done(true); return }
        stillOutputs = outputs
        // Answered by the session that comes up with them, or without them when they made it fail
        stillSetup?.invoke(false)
        stillSetup = { ready -> done(ready && (stillOutputsInSession(outputs) || (outputs.isEmpty() && captureSession != null))) }
        reconfigureSession()
    }

    // StillCapture's photo is being set up or taken: automatic session changes wait until it ends
    fun stillBusy(busy: Boolean) {
        if (busy) { photoHold.start(); return }
        val held = photoHold.end()
        // A photo that began before this runs holds each change again, rather than dropping it
        if (held.isNotEmpty()) post { held.forEach { it() } }
    }

    // Closes the stream's session so StillCapture can run its own; false when there's no camera to do it on
    fun pauseForStill(): Boolean {
        if (cameraDevice == null || cameraOff || stopped) return false
        holdStillPreview()
        try { captureSession?.stopRepeating() } catch (_: Exception) {}
        try { captureSession?.close() } catch (_: Exception) {}
        captureSession = null
        stillOutputs = emptyList()
        sessionGeneration++  // a session of the stream's still configuring is closed when it gets there
        stillPaused = true
        return true
    }

    // Called before manual still requests, while the repeating request still has only preview settings.
    fun holdStillPreview() {
        previewRecovery.start()
        applyExposure()
    }

    // Restore preview controls before allowing frames; AE state cannot survive the still's AE mode switch.
    fun restoreStillPreview(abortedSession: CameraCaptureSession? = null) {
        if (!previewRecovery.restoreRequired(abortedSession != null && abortedSession === captureSession)) return
        previewRecovery.resume(SystemClock.uptimeMillis())
        if (!stillPaused) {
            captureSession?.let(::stillRestartStream)
            armPreviewRecovery()
        }
    }

    private fun armPreviewRecovery() {
        val deadline = previewRecovery.resume(SystemClock.uptimeMillis()) ?: return
        handler?.postAtTime({
            if (previewRecovery.timeout(SystemClock.uptimeMillis())) {
                android.util.Log.i(TAG, "Preview AE recovery reached its time limit")
                previewRecovered()
            }
        }, deadline)
    }

    private fun previewRecovered() {
        val recoveringEncoder = encoder
        if (recoveringEncoder != null) {
            if (previewRecovery.requestKeyframe(SystemClock.uptimeMillis())) recoveringEncoder.requestKeyFrame()
            previewRecovery.keyframeDeadline()?.let { deadline ->
                handler?.postAtTime({
                    if (encoder === recoveringEncoder && previewRecovery.keyframeTimeout(SystemClock.uptimeMillis())) {
                        reopen("stillKeyframeTimeout")
                    }
                }, deadline)
            }
        }
        captureSession?.let(::stillRestartStream)
    }

    // The stream's repeating request again after a photo aborted its captures on the stream's own session
    fun stillRestartStream(session: CameraCaptureSession) {
        if (captureSession !== session || stillPaused) return
        val c = cameraDevice ?: return
        try {
            repeat(session, buildRequest(c))
        } catch (e: Exception) {
            onControlError("stillRestartStream", e)
            reconfigureSession()
        }
    }

    // The stream's session again, unless something else rebuilt it or reopened the camera meanwhile
    fun resumeAfterStill(generation: Int) {
        if (!stillPaused || generation != cameraGeneration || stopped) return
        reconfigureSession(resumingStill = true)
    }

    private val ccmCaptureCallback = object : CameraCaptureSession.CaptureCallback() {
        override fun onCaptureCompleted(
            session: CameraCaptureSession,
            request: CaptureRequest,
            result: TotalCaptureResult
        ) {
            if (session !== captureSession) return
            resultsSinceWatch++
            considerH265()
            torchSettle.frame(result.get(CaptureResult.FLASH_STATE))
            val ae = result.get(CaptureResult.CONTROL_AE_STATE)
            val ready = result.get(CaptureResult.CONTROL_AE_MODE) == CaptureRequest.CONTROL_AE_MODE_OFF ||
                ae == CaptureResult.CONTROL_AE_STATE_CONVERGED ||
                ae == CaptureResult.CONTROL_AE_STATE_LOCKED || ae == CaptureResult.CONTROL_AE_STATE_FLASH_REQUIRED
            result.get(CaptureResult.SENSOR_TIMESTAMP)?.let {
                if (previewRecovery.result(it, ready, (request.tag as? RequestTag)?.recovery)) {
                    android.util.Log.d(TAG, "Preview AE recovered after still: $ae")
                    previewRecovered()
                }
            }
            val switching = wantedLens != null && wantedLens !== currentCamera
            val cam = currentCamera
            val area = cam?.activeArray
            val taken = result.get(CaptureResult.SENSOR_TIMESTAMP)
            if (cam != null && area != null && taken != null) CropLog.shared.put(taken / 1000, reportedShare(result, cam, area), cam.id, (request.tag as? RequestTag)?.switch ?: 0)
            result.get(CaptureResult.SENSOR_FRAME_DURATION)?.let { ns ->
                synchronized(frameDurations) {
                    frameDurations.addLast(ns)
                    if (frameDurations.size > 60) frameDurations.removeFirst()
                }
            }
            appliedFpsRange = result.get(CaptureResult.CONTROL_AE_TARGET_FPS_RANGE)
            if (!switching) {
                lastResult = result
                val ccm = result.get(CaptureResult.COLOR_CORRECTION_TRANSFORM)
                val gains = result.get(CaptureResult.COLOR_CORRECTION_GAINS)
                if (ccm != null) lastCCM = ccm
                if (gains != null) lastMeasuredGains = gains
                if (ccm != null && gains != null) lastMeasuredWb = MeasuredWb(gains, ccm)
                val frame = FrameExposure(
                    result.get(CaptureResult.SENSOR_SENSITIVITY), result.get(CaptureResult.SENSOR_EXPOSURE_TIME),
                    result.get(CaptureResult.CONTROL_POST_RAW_SENSITIVITY_BOOST),
                )
                frameExposure = frame
                if (aeHandoff.waiting) {
                    val locked = ae == CaptureResult.CONTROL_AE_STATE_LOCKED && request.get(CaptureRequest.CONTROL_AE_LOCK) == true
                    endHandoff { aeHandoff.onFrame(android.os.SystemClock.elapsedRealtime(), locked, frame.held, ::settleHandoff, ::holdAfterGiveUp) }
                }
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q)
                    activeLens = result.get(CaptureResult.LOGICAL_MULTI_CAMERA_ACTIVE_PHYSICAL_ID)
                // Only once the lens has settled, so the desktop's mark doesn't jump about while autofocus hunts
                if (result.get(CaptureResult.LENS_STATE) != CaptureResult.LENS_STATE_MOVING)
                    result.get(CaptureResult.LENS_FOCUS_DISTANCE)?.let { lensFocus = it }
                afState = afStateName(result.get(CaptureResult.CONTROL_AF_STATE))
                aeState = aeStateName(ae)
                if (frameZoom.pending() && !previewRecovery.holding) applyExposure()
            }
        }
    }

    private fun applyExposure() {
        val s = captureSession ?: return
        val c = cameraDevice  ?: return
        try {
            repeat(s, buildRequest(c))
        } catch (e: Exception) {
            // Non-fatal; stream continues on previous request but control change failed.
            onControlError("applyExposure", e)
        }
    }

    private fun switchCameraTo(entry: CameraEntry) {
        dropFrameRate()  // its rungs came from the old lens's ranges; the next link sample builds the new lens's
        // What the old lens last measured isn't this lens's: its colour matrix, gains and metered exposure
        clearMeasurements()
        currentCamera = entry
        if (wantedLens === entry) wantedLens = null
        // The heat's smaller size may not exist on this lens, or may now: the reader is rebuilt if the size moves
        val (w, h) = effectiveSize()
        val resized = w != streamWidth || h != streamHeight
        streamWidth = w
        streamHeight = h
        if (cameraOff || heatPaused) { adoptOverdrive(); return }  // the lens it opens with when the camera comes back on
        if (!claimCamera("switchCameraTo")) return
        onStateChanged(StreamState.Recovering, "switchCameraTo", null)
        stillRebuilding(StillRebuild.Cause.LENS)

        val myGeneration = ++cameraGeneration
        try { captureSession?.close() } catch (_: Exception) {}
        try { cameraDevice?.close()   } catch (_: Exception) {}
        captureSession = null; cameraDevice = null
        // onOpened builds them again at the new size, or for Overdrive on either side of the switch
        if (resized || overdriveActive || overdriveRuns()) releaseOutputs()
        // The old lens's photo outputs wouldn't fit the new one: StillCapture makes them again for it
        stillOutputs = emptyList()
        stillPaused = false

        val openId = entry.logicalId ?: entry.id
        val physId = if (entry.logicalId != null) entry.id else null
        val manager = context.getSystemService(Context.CAMERA_SERVICE) as CameraManager
        val open = opens.begin()
        val live = LiveCameras.stream.begin()
        try {
            @Suppress("MissingPermission")
            manager.openCamera(openId, object : CameraDevice.StateCallback() {
                override fun onOpened(camera: CameraDevice) {
                    if (myGeneration != cameraGeneration) { camera.close(); open.end(); return }  // the lease waits for this close
                    open.end()
                    cameraDevice = camera
                    if (outputSurface() == null) buildOutputs()  // a reopen this switch overtook had released them
                    else if (codec == H264Stream.CODEC_H264) refreshCropClock()  // the encoder stays, but this lens may stamp on another clock
                    createSession(camera, physId, myGeneration)
                }
                override fun onDisconnected(camera: CameraDevice) {
                    camera.close()
                    open.end()
                    if (myGeneration == cameraGeneration) {
                        cameraDevice = null
                        cameraGone("switchCameraTo.onDisconnected", null, CameraGone.OTHER_APP)
                    }
                }
                override fun onError(camera: CameraDevice, error: Int) {
                    camera.close()
                    open.end()
                    if (myGeneration == cameraGeneration) {
                        cameraDevice = null
                        val e = RuntimeException("Camera2 error code $error")
                        if (cantFeed(error)) {
                            // As in openCamera: the new lens can't feed the encoder at this size or rate, so MJPEG
                            encoderFailed(e, CodecFailure.CAMERA_STOPPED, reopenTries = REOPEN_TRIES)
                            return
                        }
                        cameraGone("switchCameraTo.onError", e, CameraGone.ofError(error))
                    }
                }
                override fun onClosed(camera: CameraDevice) { live.end() }
            }, handler)
        } catch (e: Exception) {
            open.end()
            live.end()
            cameraGone("switchCameraTo", e)
        }
    }

    // Live size change: lens stays same but ImageReader must be rebuilt (requires device reopen)
    fun switchResolution(width: Int, height: Int) {
        val size = width to height
        wantedSize = size
        post { if (wantedSize === size) switchResolutionInternal(width, height) }
    }

    private fun switchResolutionInternal(width: Int, height: Int) {
        askedWidth = width
        askedHeight = height
        val (w, h) = effectiveSize()
        if (w == streamWidth && h == streamHeight) return
        streamWidth = w
        streamHeight = h
        reopen("switchResolution")
    }

    // Same lens, new output (size or codec): the reader or encoder is rebuilt, which needs a reopen.
    // tries: how many more times to try, REOPEN_RETRY_MS apart, while the camera can't be opened yet.
    private fun reopen(op: String, tries: Int = 0) {
        if (cameraOff || heatPaused) { adoptOverdrive(); return }  // a new size or codec is simply what it opens with later
        if (!claimCamera(op)) return
        onStateChanged(StreamState.Recovering, op, null)
        stillRebuilding(StillRebuild.Cause.REOPEN)

        val myGeneration = ++cameraGeneration
        try { captureSession?.stopRepeating() } catch (_: Exception) {}
        try { captureSession?.close() } catch (_: Exception) {}
        try { cameraDevice?.close()   } catch (_: Exception) {}
        releaseOutputs()
        captureSession = null; cameraDevice = null

        val cam = currentCamera ?: run {
            fail(op, IllegalStateException("no current camera"))
            return
        }
        val openId = cam.logicalId ?: cam.id
        val physId = if (cam.logicalId != null) cam.id else null
        val manager = context.getSystemService(Context.CAMERA_SERVICE) as CameraManager
        val open = opens.begin()
        val live = LiveCameras.stream.begin()
        try {
            @Suppress("MissingPermission")
            manager.openCamera(openId, object : CameraDevice.StateCallback() {
                override fun onOpened(camera: CameraDevice) {
                    if (myGeneration != cameraGeneration) { camera.close(); open.end(); return }  // the lease waits for this close
                    open.end()
                    cameraDevice = camera
                    buildOutputs()
                    createSession(camera, physId, myGeneration)
                }
                override fun onDisconnected(camera: CameraDevice) {
                    camera.close()
                    open.end()
                    if (myGeneration == cameraGeneration) {
                        cameraDevice = null
                        cameraGone("$op.onDisconnected", null, CameraGone.OTHER_APP)
                    }
                }
                override fun onError(camera: CameraDevice, error: Int) {
                    camera.close()
                    open.end()
                    if (myGeneration == cameraGeneration) {
                        cameraDevice = null
                        val e = RuntimeException("Camera2 error code $error")
                        if (cantFeed(error)) {
                            // The camera gave up feeding the encoder (a size or rate it can't): MJPEG, not the end.
                            // The camera service restarts it first, so opening it again waits a little.
                            encoderFailed(e, CodecFailure.CAMERA_STOPPED, reopenTries = REOPEN_TRIES)
                            return
                        }
                        val why = CameraGone.ofError(error)
                        if (why == CameraGone.FAILED && tries > 0 && retryReopen(op, tries, myGeneration)) return
                        cameraGone("$op.onError", e, why)
                    }
                }
                override fun onClosed(camera: CameraDevice) { live.end() }
            }, handler)
        } catch (e: Exception) {
            open.end()
            live.end()
            // Right after the camera failed it can be briefly unknown ("Unable to retrieve camera characteristics")
            if (tries > 0 && retryReopen(op, tries, myGeneration)) return
            cameraGone(op, e)
        }
    }

    private fun retryReopen(op: String, tries: Int, generation: Int): Boolean {
        val h = handler ?: return false
        h.postDelayed({ if (!stopped && generation == cameraGeneration) reopen(op, tries - 1) }, REOPEN_RETRY_MS)
        return true
    }
}

// CONTROL_AF_STATE and CONTROL_AE_STATE by the names /v1/state sends; null when the camera doesn't say
internal fun afStateName(state: Int?): String? = when (state) {
    CaptureResult.CONTROL_AF_STATE_INACTIVE -> "inactive"
    CaptureResult.CONTROL_AF_STATE_PASSIVE_SCAN, CaptureResult.CONTROL_AF_STATE_ACTIVE_SCAN -> "scanning"
    CaptureResult.CONTROL_AF_STATE_PASSIVE_FOCUSED -> "focused"
    CaptureResult.CONTROL_AF_STATE_PASSIVE_UNFOCUSED -> "unfocused"
    CaptureResult.CONTROL_AF_STATE_FOCUSED_LOCKED -> "locked"
    CaptureResult.CONTROL_AF_STATE_NOT_FOCUSED_LOCKED -> "locked_unfocused"
    else -> null
}

internal fun aeStateName(state: Int?): String? = when (state) {
    CaptureResult.CONTROL_AE_STATE_INACTIVE -> "inactive"
    CaptureResult.CONTROL_AE_STATE_SEARCHING -> "searching"
    CaptureResult.CONTROL_AE_STATE_CONVERGED -> "converged"
    CaptureResult.CONTROL_AE_STATE_LOCKED -> "locked"
    CaptureResult.CONTROL_AE_STATE_FLASH_REQUIRED -> "flash_required"
    CaptureResult.CONTROL_AE_STATE_PRECAPTURE -> "precapture"
    else -> null
}
