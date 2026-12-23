package com.telescope

import kotlinx.serialization.descriptors.elementNames
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.jsonArray
import kotlinx.serialization.json.jsonObject
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Test
import java.io.File

// docs/state.json is one /v1/state both apps' tests read: this one checks the phone still sends exactly that, and
// rust/app/tests/state_example.rs checks the desktop still reads it. Run with UPDATE_STATE_EXAMPLE=1 to rewrite it.
class StateExampleTest {
    // Every field off its default, so none is left out of the JSON. A schema fixture, not a phone: the check below needs every field set,
    // so it holds values a real phone never reports together (manual exposure, Kelvin white balance and manual focus beside their auto locks)
    private val example = V1State(
        cameras = listOf(CameraCapability(
            id = "2", logicalId = "0", label = "Back ~24mm OIS [phys]", facing = "back", focalMm = 24, lensKind = "physical", sensorOrientation = 90, current = true, hasOis = true,
            isoMin = 50, isoMax = 3200, shutterMinNs = 100_000L, shutterMaxNs = 1_000_000_000L,
            supportsManualSensor = true, supportsManualWB = true, supportsManualFocus = true,
            supportsAeLock = true, supportsAwbLock = true, supportsAfLock = true, minFocusDistance = 10f,
            aeCompMin = -12, aeCompMax = 12, aeCompStep = 0.16666667f, supportsFlash = true, hwLevel = "FULL",
            supportedSizes = listOf(CameraSize(4032, 3024), CameraSize(1920, 1080)),
            h264Sizes = listOf(CameraSize(1920, 1080)),
            supportsFocusPoint = true, supportsMeterPoint = true, zoomRatioMax = 10f, cropZoomMax = 8f, freeformCrop = true, cropTags = true, previewCrop = true,
            lensZooms = listOf(3f), maxFps = 60,
            capabilities = listOf("BACKWARD_COMPATIBLE", "MANUAL_SENSOR", "RAW"), focusCalibration = "approximate", hyperfocal = 0.4f,
            overdrive = listOf(OverdriveMode(1920, 1080, listOf(120))),
            stills = StillCapability(
                formats = listOf("jpeg", "heic", "ultrahdr", "raw"), width = 4032, height = 3024,
                maxResWidth = 8064, maxResHeight = 6048, maxResRaw = true, extensions = listOf("night", "hdr", "bokeh"),
                extensionSizes = mapOf("night" to StillSize(3840, 2160), "hdr" to StillSize(4032, 3024), "bokeh" to StillSize(4032, 3024)),
                exposureMaxNs = 30_000_000_000L, bracketing = true, focusBracketing = true, noiseReductionHq = true,
                sharpeningHq = true, hotPixelHq = true, distortionCorrection = true, burstMax = 60,
                exposureMinNs = 125_000L, bracketMax = 15, focusStepsMax = 100, focusDistance = true,
            ),
        )),
        auto = false, iso = 400, shutter_ns = 16_666_666L,
        wb_manual = true, wb_mode = "kelvin", wb_kelvin = 5200, wb_tint = 15f,
        wb_r = 2.1f, wb_ge = 1f, wb_go = 1f, wb_b = 1.8f,
        ae_lock = true, awb_lock = true, af_lock = true,
        ois = false, focus_mode = "manual", focus_distance = 2.5f,
        zoom_ratio = 2f, zoom_crop = 1.5f, zoom_x = 0.4f, zoom_y = 0.6f, preview_crop = 1.25f,
        revs = mapOf("exposure" to 2, "wb" to 1, "focus" to 3, "zoom" to 1, "lens" to 1),
        origin = mapOf("exposure" to "computer", "wb" to "phone", "focus" to "phone", "zoom" to "computer", "lens" to "computer"),
        orientation = 90,
        phone_controls = true,
        applied_session = "5f0c2a9b1d7e4386",
        applied_seq = 7L,
        lens_focus = 2.5f,
        frame_iso = 400, frame_shutter_ns = 16_666_666L, af_state = "focused", ae_state = "converged", nr_mode = 2, edge_mode = 2, ae_comp = -3,
        black_level_lock = true, torch = true, jpeg_quality = 90, phone_fps = 30, overdrive = true, overdrive_active = true, overdrive_error_code = "refused", camera_fps = 29.8,
        codecs = listOf("mjpeg", "h264"), codec = "h264", bitrate = 8_087_040,
        dynamic_bitrate = true, dynamic_fps = 24, heat_fps = 15, heat_width = 1280, heat_height = 720, heat_paused = true, low_light = true, low_light_toggle = true, clean_video = true, clean_video_toggle = true,
        h264_profile = "high", intra_refresh = true, wifi_band = "5", wifi_rssi = -58, wifi_mbps = 866, codec_error = "H.264 isn't available at 1920x1080 on this phone", codec_error_code = "h264_unavailable",
        codec_error_width = 1920, codec_error_height = 1080, codec_unsupported = true,
        active_lens = "2", camera_off = true, camera_error = "The camera didn't turn back on. Another app may be using it.", camera_error_code = "camera_in_use",
        camera_taken = true, camera_toggle = true, stills = 1, takes_notes = true, notes = true, notes_shown = true,
        notes_closed = true, notes_preview = true, takes_stats = true,
        stats = PhoneStatsReport(encode_ms = 8.4, encode_max_ms = 15.0, queue_ms = 3.0, encoder_fps = 29.5, thermal = 2, thermal_headroom = 0.8f),
        sensors = listOf("orientation", "accelerometer", "gyroscope", "gravity", "rotation", "light"),
        stream_width = 1920, stream_height = 1080, battery = 87, charging = true, battery_temp_c = 32.5,
    )

    private val file = File("../../docs/state.json")
    private val pretty = Json { prettyPrint = true }

    @Test
    fun `the phone sends the state in docs-state-json`() {
        val sent = Json.encodeToString(V1State.serializer(), example)
        if (System.getenv("UPDATE_STATE_EXAMPLE") == "1") {
            file.writeText(pretty.encodeToString(JsonElement.serializer(), Json.parseToJsonElement(sent)) + "\n")
        }
        val expected = Json.parseToJsonElement(file.readText())
        assertEquals(expected, Json.parseToJsonElement(sent),
            "/v1/state changed: run with UPDATE_STATE_EXAMPLE=1 to rewrite docs/state.json, then make the desktop's test pass")
    }

    @Test
    fun `the example has every field, so a new one can't hide behind its default`() {
        val state = Json.parseToJsonElement(file.readText()).jsonObject
        assertEquals(V1State.serializer().descriptor.elementNames.toSet(), state.keys)
        val camera = state.getValue("cameras").jsonArray.first().jsonObject
        assertEquals(CameraCapability.serializer().descriptor.elementNames.toSet(), camera.keys)
    }

    @Test
    fun `it parses back into the same state`() {
        assertEquals(example, Json.decodeFromString(V1State.serializer(), file.readText()))
    }

    @Test
    fun `sensorOrientation is still sent when zero`() {
        val zero = example.cameras.first().copy(sensorOrientation = 0)
        val encoded = Json.parseToJsonElement(Json.encodeToString(CameraCapability.serializer(), zero)).jsonObject
        assertEquals("0", encoded["sensorOrientation"]?.toString())
    }
}
