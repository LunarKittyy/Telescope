package com.telescope

import kotlinx.serialization.Serializable

// Unchanged field names for desktop compatibility.

@Serializable
data class CameraSize(
    val width: Int,
    val height: Int,
)

@Serializable
data class OverdriveMode(val width: Int, val height: Int, val rates: List<Int>)

@Serializable
data class CameraCapability(
    val id: String,
    val logicalId: String? = null,
    val label: String,  // English, for desktops that don't read facing, focalMm and lensKind
    val facing: String = "",  // "back", "front" or "external"
    val focalMm: Int = 0,  // 35 mm equivalent; 0 = not known
    val lensKind: String = "",  // "physical" for one lens of a multi-lens camera, "auto" for the camera itself
    val sensorOrientation: Int? = null,  // SENSOR_ORIENTATION: the clockwise turn that makes its picture upright with the phone held upright
    val current: Boolean,
    val hasOis: Boolean,
    val isoMin: Int,
    val isoMax: Int,
    val shutterMinNs: Long,
    val shutterMaxNs: Long,
    val supportsManualSensor: Boolean,
    val supportsManualWB: Boolean,
    val supportsManualFocus: Boolean,
    val supportsAeLock: Boolean,  // CONTROL_AE_LOCK works: what Hold uses where the lens has no manual exposure
    val supportsAwbLock: Boolean,
    val supportsAfLock: Boolean,  // autofocus can be held
    val minFocusDistance: Float,
    val aeCompMin: Int,
    val aeCompMax: Int,
    val aeCompStep: Float,
    val supportsFlash: Boolean,
    val hwLevel: String,
    val supportedSizes: List<CameraSize> = emptyList(),
    val h264Sizes: List<CameraSize>? = null,  // what the camera and the H.264 encoder both take, not all in supportedSizes; null = no encoder, or not said
    val supportsFocusPoint: Boolean = false,
    val supportsMeterPoint: Boolean = false,  // meter_point works: AE regions, whether or not the lens can focus on a point
    val zoomRatioMax: Float = 1f,
    val cropZoomMax: Float = 1f,
    val freeformCrop: Boolean = false,
    val cropTags: Boolean = false,  // each H.264 frame carries the crop its camera used, after its capture time
    val previewCrop: Boolean = false,
    val lensZooms: List<Float> = emptyList(),
    val maxFps: Int = 0,  // the fastest AE target FPS range this camera lists; 0 = none listed
    val overdrive: List<OverdriveMode> = emptyList(),  // the sizes Overdrive has and the rates past maxFps it adds there; empty = no Overdrive on this lens
    val stills: StillCapability? = null,  // what POST /v1/still can take with this lens; null = no photos here
    val capabilities: List<String> = emptyList(),  // REQUEST_AVAILABLE_CAPABILITIES by name ("RAW", "BURST_CAPTURE", "DYNAMIC_RANGE_TEN_BIT"...)
    val focusCalibration: String = "",  // "uncalibrated", "approximate" or "calibrated": whether focus numbers are real distances; "" = not said
    val hyperfocal: Float = 0f,  // the hyperfocal distance in diopters (from there to infinity is sharp); 0 = not said
)

// A lens's photo options; the desktop only offers these
@Serializable
data class StillCapability(
    val formats: List<String>,  // "jpeg" always, then "heic", "ultrahdr" and "raw" where the lens has them
    val width: Int,  // the largest JPEG
    val height: Int,
    val maxResWidth: Int = 0,  // the maximum resolution sensor mode's JPEG; 0 = no such mode
    val maxResHeight: Int = 0,
    val maxResRaw: Boolean = false,  // RAW in that mode too
    val extensions: List<String> = emptyList(),  // the maker's "night", "hdr", "bokeh" and "auto" modes
    val extensionSizes: Map<String, StillSize> = emptyMap(),  // the JPEG size each of those modes takes its photos at
    val exposureMaxNs: Long = 0L,  // long exposures up to this; 0 = no manual exposure
    val bracketing: Boolean = false,  // exposure bracketing
    val focusBracketing: Boolean = false,
    val noiseReductionHq: Boolean = false,
    val sharpeningHq: Boolean = false,
    val hotPixelHq: Boolean = false,
    val distortionCorrection: Boolean = false,  // takes distortion 0 and 1
    val burstMax: Int = 1,  // the most pictures one request takes, bursts and brackets together
    // The limits a newer phone says it has. A phone without them takes 9 bracket pictures at most 6 EV from the middle and 30 focus steps.
    val exposureMinNs: Long = 0L,  // the fastest shutter; 0 = not said
    val bracketMax: Int = 0,  // the most exposure bracket pictures, which come with up to 12 EV from the middle; 0 = not said
    val focusStepsMax: Int = 0,  // the most focus bracket steps; 0 = not said
    val focusDistance: Boolean = false,  // takes focus_diopters, one focus for the photo; an older phone leaves it out
)

@Serializable
data class StillSize(val width: Int, val height: Int)

// GET /v1/still?id=<id>: how a photo request is getting on
@Serializable
data class StillStatus(
    val id: String,
    val state: String,  // "waiting" (the timer), "capturing", "done" or "failed"
    val shots: Int,  // pictures asked for
    val taken: Int = 0,
    val files: List<StillFile> = emptyList(),  // the ones ready to fetch, in the order they were taken
    val countdown_ms: Long = 0L,  // while waiting: how long until it shoots
    val paused: Boolean = false,  // the video gets no frames while it shoots (its own camera session, or a long exposure)
    val error: String? = null,  // English, for desktops that don't read code
    val code: String? = null,
)

@Serializable
data class StillFile(
    val name: String,  // IMG_20261026_142501_01.dng
    val size: Long,
    val type: String,  // its MIME type
    val lens_ratio: Float? = null,
)

// POST /v1/still answer
@Serializable
data class StillStarted(
    val ok: Boolean,
    val id: String? = null,
    val error: String? = null,
    val code: String? = null,  // "unsupported", "bad_option", "not_ready", "busy", "camera_off"
)

@Serializable
data class V1State(
    val cameras: List<CameraCapability>,
    val auto: Boolean,
    val iso: Int? = null,
    val shutter_ns: Long? = null,
    val wb_manual: Boolean,
    val wb_mode: String = "auto",  // "auto", "kelvin", "hold", or "gains" for raw wb_gains
    val wb_kelvin: Int? = null,    // non-null only when wb_mode is "kelvin"
    val wb_tint: Float? = null,    // non-null only when wb_mode is "kelvin"
    val wb_r: Float? = null,
    val wb_ge: Float? = null,
    val wb_go: Float? = null,
    val wb_b: Float? = null,
    val ae_lock: Boolean = false,  // Camera2 CONTROL_AE_LOCK, used when a lens can't go manual
    val awb_lock: Boolean = false, // Camera2 CONTROL_AWB_LOCK, used when a lens can't go manual
    val af_lock: Boolean = false,  // Camera2 AF trigger hold, used when a lens can't go manual
    val ois: Boolean,
    val focus_mode: String,
    val focus_distance: Float,
    val zoom_ratio: Float = 1f,    // current zoom request: optical ratio, digital crop, and crop centre
    val zoom_crop: Float = 1f,
    val zoom_x: Float = 0.5f,
    val zoom_y: Float = 0.5f,
    val preview_crop: Float = 1f,  // extra centred zoom from the phone dial
    val revs: Map<String, Int> = emptyMap(),        // per-group control revisions for this stream run
    val origin: Map<String, String> = emptyMap(),   // "phone" or "computer" per control group
    val orientation: Int? = null,                   // degrees clockwise from upright (0, 90, 180 or 270); left out until the phone has felt how it is held
    val phone_controls: Boolean = false,            // true when phone UI controls are enabled for this stream
    val applied_session: String? = null,            // "session" of the computer's last lens or zoom command taken in ("" before any)
    val applied_seq: Long? = null,                  // its "seq" (0 before any); an older phone leaves both out
    val lens_focus: Float? = null,  // diopters where the lens is focused now, from the camera's results, on auto too; an older phone leaves it out
    val frame_iso: Int? = null,  // the ISO the last frame used, on auto exposure too (iso is only the manual one); an older phone leaves it out
    val frame_shutter_ns: Long? = null,  // and its exposure time
    val af_state: String? = null,  // autofocus: "inactive", "scanning", "focused", "unfocused", "locked" or "locked_unfocused"
    val ae_state: String? = null,  // auto exposure: "inactive", "searching", "converged", "locked", "flash_required" or "precapture"
    val nr_mode: Int,
    val edge_mode: Int,
    val ae_comp: Int,
    val black_level_lock: Boolean,
    val torch: Boolean,
    val jpeg_quality: Int,
    val phone_fps: Int,
    val overdrive: Boolean = false,  // Overdrive's switch, as the computer last set it
    val overdrive_active: Boolean = false,  // the camera runs in the slow motion mode for it now: the current lens then says it has no manual exposure, white balance or focus
    val overdrive_error_code: String? = null,  // why it went back to the usual mode, until the switch is turned off: "refused" or "stopped"
    val camera_fps: Double = 0.0,  // frames the phone actually made per second lately; 0 = not known
    val codecs: List<String> = listOf("mjpeg"),
    val codec: String = "mjpeg",
    val bitrate: Int = 0,
    val dynamic_bitrate: Boolean = false,  // takes bitrate -1 (Dynamic); older phones treat it as 0 (Auto)
    val dynamic_fps: Int = 0,  // the rate Dynamic stepped down to for a slow link; 0 = the rate asked for
    val heat_fps: Int = 0,  // the rate Android's thermal status capped the camera at; 0 = not capped
    val heat_width: Int = 0,  // the size Android's thermal status dropped the stream to, below stream_width; 0 = not
    val heat_height: Int = 0,
    val heat_paused: Boolean = false,  // too hot: the camera is closed (the stream and mic carry on) until the phone has cooled
    val low_light: Boolean = false,  // auto exposure may slow the camera down in the dark (and noise reduction is high)
    val low_light_toggle: Boolean = false,  // takes low_light; set by every phone that can
    val clean_video: Boolean = false,  // cleaner video is on: Dynamic up to the encoder's top
    val clean_video_toggle: Boolean = false,  // takes clean_video; an older phone leaves it out
    val h264_profile: String? = null,  // "high", "baseline" or "auto" while H.264 runs
    val intra_refresh: Boolean = false,  // H.264 refreshes the picture over a second of frames instead of keyframes
    val wifi_band: String? = null,  // the phone's Wi-Fi: "2.4", "5" or "6" GHz, left out on mobile data or Android 9
    val wifi_rssi: Int? = null,     // its signal in dBm
    val wifi_mbps: Int? = null,     // its link speed
    val codec_error: String? = null,  // English, for desktops that don't read codec_error_code
    val codec_error_code: String? = null,  // see CodecFailure; the desktop words it itself, in its own language
    val codec_error_width: Int = 0,  // the size codec_error_code is about
    val codec_error_height: Int = 0,
    val codec_unsupported: Boolean = false,  // codec_error is H.264 not doing this size or rate here, not a crash
    val active_lens: String? = null,  // the lens a multi-lens camera is streaming from right now
    val camera_off: Boolean = false,  // streaming the mic with the camera closed
    val camera_error: String? = null,  // why the camera didn't turn back on, in English
    val camera_error_code: String? = null,  // "camera_in_use"; the desktop words it itself, in its own language
    val camera_taken: Boolean = false,  // another app on the phone has the camera; it opens again once that lets go
    val camera_toggle: Boolean = false,  // takes camera_on and starts with the camera off; set by every phone that can
    val takes_notes: Boolean = false,  // takes the notes controls; set by every phone that can
    val notes: Boolean = false,  // holds notes from the computer
    val notes_shown: Boolean = false,  // and they're on the screen right now
    val notes_closed: Boolean = false,  // closed on the phone; they stay off its screen until new text comes
    val notes_preview: Boolean = false,  // held back while Preview is open, and shown once it closes
    val stills: Int = 0,  // the /v1/still version this phone takes; 0 = none (an older phone)
    val takes_stats: Boolean = false,  // takes the stats control; set by every phone that can
    val stats: PhoneStatsReport? = null,  // what the phone measured, only while the desktop asked for it with stats
    val sensors: List<String>? = null,  // the SensorKinds /v1/sensors streams here, even when empty; null = no /v1/sensors
    val stream_width: Int,
    val stream_height: Int,
    val battery: Int,
    val charging: Boolean,
    val battery_temp_c: Double,
)

@Serializable
data class ControlResult(
    val ok: Boolean,
    val error: String? = null,
    val computer: String? = null,  // with busy_other: the computer the stream belongs to
    val switch: Long? = null,  // for a numbered camera control: its number, which the frames' lens tags carry from then on
)

// GET /v1/changes answer: carries revs and origin, and orientation once the phone knows it.
@Serializable
data class ChangesResult(
    val revs: Map<String, Int>,
    val origin: Map<String, String>,
    val orientation: Int? = null,  // left out until the phone knows how it is held
)

@Serializable
data class ApiError(
    val error: String,  // English, for desktops that don't read code
    val code: String? = null,  // a fixed identifier for the reason, which the desktop words in its own language
)
