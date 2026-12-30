<!-- covers: android/app/src/main/kotlin/com/telescope/Protocol.kt android/app/src/main/kotlin/com/telescope/HttpWire.kt android/app/src/main/kotlin/com/telescope/SessionEndpoint.kt android/app/src/main/kotlin/com/telescope/SessionServer.kt android/app/src/main/kotlin/com/telescope/AccessorySession.kt rust/crates/link/src/aoa android/app/src/main/kotlin/com/telescope/UdpVideo.kt android/app/src/main/kotlin/com/telescope/SensorStream.kt android/app/src/main/kotlin/com/telescope/StillJobs.kt android/app/src/main/kotlin/com/telescope/Pairing.kt rust/crates/link/src/phone_client.rs rust/crates/link/src/pairing.rs rust/crates/link/src/udp.rs android/app/src/main/kotlin/com/telescope/AudioStream.kt android/app/src/main/kotlin/com/telescope/UdpAudio.kt rust/crates/link/src/audio.rs rust/crates/link/src/stills.rs rust/crates/link/src/sensors.rs rust/crates/link/src/session_client.rs rust/crates/link/src/browser rust/crates/link/web; checked: 68d0870fd -->
# Control API reference

Server is on the phone at port 8080 for `/v1/video`, `/v1/video.h264`, `/v1/video.udp`, `/v1/audio`, `/v1/audio.udp`, `/v1/sensors`, `/v1/state`, `/v1/changes` and `/v1/control` (all only exist while actively streaming); a separate responder on port 7480 serves `/v1/hello`, `/v1/ping`, `/v1/session`, `/v1/unpair` and the `/v1/pair/*` steps of [pairing over the network](#pairing-over-the-network-v1pair). Every request below except `/v1/hello` and `/v1/pair/*` requires an `Authorization: Bearer <token>` header carrying the token this computer got when it paired; missing or unknown tokens get `401`. Authenticated requests on port 8080 also record `X-Telescope-Version` and `X-Telescope-Addresses` against the paired computer, just like port 7480. With **Local only** on, port 7480 answers any request that didn't arrive over USB (the phone's loopback, where `adb forward` lands) with `403`, except `/v1/ping` and `/v1/unpair`. The desktop reads a `403` on `/v1/hello` as "this phone is in Local only" and checks with `/v1/ping`.

## Versions

Both apps have to speak the same session protocol: `SessionServer.PROTOCOL_VERSION` on the phone and `SESSION_PROTOCOL` on the desktop, now `4`. It goes up as soon as either app needs something the other's last release doesn't have. Nothing is kept for apps on another number and no field says "this phone can do X" only because an older one couldn't. App versions that share a number work together.

The desktop reads the number from [`/v1/hello`](#get-v1hello) before anything else and says which app has to be updated, with an update over USB when the phone is behind and plugged in. It sends its own number with every request in `X-Telescope-Protocol`. A `start` or a `/v1/pair/request` without the phone's number gets `426 Upgrade Required`. A `/v1/hello` with a lower number or none (desktops before protocol 4) makes the phone show "Update Telescope on <computer> to keep using this phone with it". It shows that only for a computer on USB or at an address of a paired computer.

These stay as they are for good, since they are how any two versions tell each other to update: `/v1/hello` on port 7480 with `protocol`, `phoneId`, `phoneName`, `appVersion` and `build`, the `X-Telescope-Protocol` header and the `version` of the [QR payload](#qr-pairing-payload).

## `GET /v1/state`

[`state.json`](../state.json) has every field and both apps' tests check it (`StateExampleTest.kt` that the phone still sends it, `state_example.rs` that the desktop still reads it). A field renamed on one side fails a test instead of quietly breaking a control. After changing `V1State`, run the phone's tests with `UPDATE_STATE_EXAMPLE=1` to rewrite it.

The same goes for [`pairing.json`](../pairing.json) (offer, hello, ports and versions), [`accessory.json`](../accessory.json) (the USB cable link's names and frames) and [`udp.json`](../udp.json) (the UDP video's reports and fragments). Change one side of those and a test fails on that side until the file and the other side follow.

A short example of the state:

```json
{
  "cameras": [
    {
      "id": "0",
      "logicalId": null,
      "current": false,
      "hasOis": true,
      "isoMin": 50,
      "isoMax": 12800,
      "shutterMinNs": 100000,
      "shutterMaxNs": 1000000000,
      "supportsManualSensor": true,
      "supportsManualWB": true,
      "supportsManualFocus": true,
      "supportsAeLock": true,
      "supportsAwbLock": true,
      "supportsAfLock": true,
      "supportsFocusPoint": true,
      "supportsMeterPoint": true,
      "minFocusDistance": 8.3,
      "aeCompMin": -8,
      "aeCompMax": 8,
      "aeCompStep": 0.167,
      "supportsFlash": true,
      "hwLevel": "FULL",
      "supportedSizes": [
        { "width": 4032, "height": 3024 },
        { "width": 1920, "height": 1080 }
      ],
      "zoomRatioMax": 10.0,
      "cropZoomMax": 10.0,
      "freeformCrop": true,
      "cropTags": true,
      "lensZooms": [3.0],
      "maxFps": 60
    }
  ],
  "auto": true,
  "iso": null,
  "shutter_ns": null,
  "wb_manual": false,
  "wb_r": null,
  "wb_ge": null,
  "wb_go": null,
  "wb_b": null,
  "ois": true,
  "focus_mode": "continuous",
  "focus_distance": 0.0,
  "lens_focus": 0.42,
  "frame_iso": 400,
  "frame_shutter_ns": 16666666,
  "af_state": "focused",
  "ae_state": "converged",
  "nr_mode": 1,
  "edge_mode": 1,
  "ae_comp": 0,
  "black_level_lock": false,
  "torch": false,
  "jpeg_quality": 85,
  "phone_fps": 30,
  "camera_fps": 29.8,
  "codecs": ["mjpeg", "h264"],
  "codec": "mjpeg",
  "bitrate": 8087040,
  "active_lens": "2",
  "stream_width": 1920,
  "stream_height": 1080,
  "battery": 87,
  "charging": false,
  "battery_temp_c": 32.5
}
```

`minFocusDistance`, `aeCompMin`/`aeCompMax`/`aeCompStep` are per-lens, reported by Camera2 (`aeCompStep` is typically `0.167` = 1/6 EV). `focusCalibration` says whether the lens's focus numbers are real distances (`calibrated`), roughly right (`approximate`) or only in order (`uncalibrated`), and `hyperfocal` is the hyperfocal distance in diopters (everything from there to infinity is sharp, 0 when the lens doesn't say). `capabilities` is the lens's `REQUEST_AVAILABLE_CAPABILITIES` by their Camera2 names (`RAW`, `BURST_CAPTURE`, `DYNAMIC_RANGE_TEN_BIT` and so on), for features the desktop doesn't use yet. `wb_r`/`wb_ge`/`wb_go`/`wb_b` are the measured RGGB channel gains from capture results when available, `null` otherwise. `wb_mode` is `auto`, `kelvin` (set with `wb_kelvin`) or `hold` (frozen with `wb_hold`). `wb_kelvin` and `wb_tint` hold the Kelvin temperature and tint while `wb_mode` is `kelvin`, and are `null` otherwise. `ae_lock`, `awb_lock` and `af_lock` are true while Camera2 auto exposure lock, auto white balance lock or autofocus hold are active (used when a lens can't go manual). `zoom_ratio`, `zoom_crop`, `zoom_x` and `zoom_y` report the current `zoom` request (defaulting to 1, 1, 0.5, 0.5). `revs` maps each of the five shared control groups (`exposure`, `wb`, `focus`, `zoom`, `lens`) to its revision number for this stream run (starting at 0), `origin` maps each group to who made the last change (`phone` or `computer`) and `orientation` is how the phone is held in degrees clockwise from upright (`0`, `90`, `180` or `270`, from the motion sensor with hysteresis and keeping the last value while flat). `supportedSizes` is the lens's own list of JPEG sizes, which the desktop's resolution dropdown shows on Heavy. `h264Sizes` is what the dropdown shows on Light: the sizes the lens can send to a video encoder and the phone's H.264 encoder takes. It can have smaller sizes that `supportedSizes` doesn't. It's missing on a phone without an encoder. A size the running codec doesn't have becomes the nearest one it does. `stream_width`/`stream_height` are the size the desktop asked for on the current lens. `codecs` lists what the phone can send (`h264` and `h265` only with a hardware encoder). `codec` is what it's sending (`h264` for Light in both formats, see [H.265 on Light](#h265-on-light)) and `bitrate` is the H.264 target in bits per second (on Dynamic, and on Auto over Wi-Fi, where it is right now). `auto_bitrate` is all of Auto's bitrate while it follows the link, left out otherwise. `dynamic_fps` is the rate Dynamic stepped the camera down to because the link is too slow for the one asked for (`phone_fps` remains what was asked for); it's left out at the rate asked for. `heat_fps` is the rate the phone capped itself at because Android reports it's running hot (24 fps at the severe thermal status, 15 at critical, Android 10 and newer; from Android 11 also at 24 when `getThermalHeadroom` reports severe is 30 s away); it's left out while it isn't capped. `heat_width`/`heat_height` are the size the phone dropped to at the critical thermal status (the largest one of the same shape whose short side is 720 or less), while `stream_width`/`stream_height` remain the size asked for and the desktop's pick isn't lost; they're left out at the size asked for. `heat_paused` is true while the phone has closed its camera because it's critically hot (the stream and mic carry on and the picture freezes); it's left out otherwise. The desktop shows that until it's gone. `h264_profile` is what the encoder was set up with while H.264 runs: `high` (asked for without B-frames and dropped for the rest of the run if the encoder puts frames out of order anyway), `baseline` where the encoder refuses High, or `auto` where it refuses both. `intra_refresh` is true when the encoder refreshes the picture over about a second of frames rather than only in keyframes, to avoid keyframe bursts on the link (keyframes come when a viewer joins, skips ahead or asks for one and every 10 s); it's left out where the encoder doesn't offer it. `wifi_band` (`2.4`, `5` or `6` GHz), `wifi_rssi` (dBm) and `wifi_mbps` (link speed) describe the Wi-Fi the phone is on, which the desktop uses to explain why a Wi-Fi stream is too slow; they're left out on mobile data and before Android 10. `codec_error_code` appears when H.264 failed and the phone went back to MJPEG. `codec_unsupported` is true when that's because it can't do H.264 at this size or rate (not a crash), which the desktop asks about instead of switching to Heavy. `zoomRatioMax` is how far the lens zooms on the sensor (1 = it can't), `cropZoomMax` how far the crop can go, `freeformCrop` whether the crop can sit off-centre and `lensZooms` the ratios where a multi-lens camera switches to a longer lens. `maxFps` is the fastest rate in the lens's AE target FPS ranges, which the desktop uses to gray out faster FPS choices. `supportsFocusPoint` is true on a lens that takes `focus_point` and `supportsMeterPoint` on one that takes `meter_point` (it has AE regions); a fixed-focus front camera often has the second without the first. `supportsAeLock`, `supportsAwbLock` and `supportsAfLock` say which locks the lens takes (`ae_lock`, `awb_lock` and `af_lock` below), which is what Hold uses on a lens that can't go manual. The desktop greys out Hold where the lens has no lock either. `camera_fps` is how many frames per second the phone made for the stream over the last couple of seconds (under `phone_fps` in dim light), which the desktop compares with what arrives before calling the connection slow. `active_lens` is the physical lens a multi-lens camera is streaming from right now. `lens_focus` is where the lens is focused right now in diopters, from the camera's capture results, on autofocus too (`focus_distance` is only the manual focus that was set). It's updated only while the lens isn't moving, so it holds still while autofocus hunts. Few phones calibrate it to real distances, so the desktop shows it as the phone's number rather than metres. It's left out until the first frame of a lens. `frame_iso` and `frame_shutter_ns` are what the last frame used, on auto exposure too (`iso` and `shutter_ns` are only the manual ones). `af_state` is autofocus's state (`inactive`, `scanning`, `focused`, `unfocused`, `locked` or `locked_unfocused`) and `ae_state` auto exposure's (`inactive`, `searching`, `converged`, `locked`, `flash_required` or `precapture`). These four are left out until the first frame of a lens. `low_light` is true while Low light is on. `clean_video` is true while cleaner video is on. `h265` is true while the Light stream's pictures are H.265, `h265_helps` while the bitrate is low enough for H.265 to look better, whether it runs or not, and `h265_error` is why the phone stopped using H.265. `camera_off` is true while the stream is only the mic. `camera_error_code` says why the camera didn't turn back on (it then remains off). `camera_gone` is set while the phone has lost its camera: `other_app` (another app on the phone has it), `access_off` (Android's **Camera access** switch is off) or `failed` (the camera or Android's camera service stopped working). The stream (and the mic) continues without video and the phone opens the camera again once it can. Only a camera lost after the stream's first frame waits like this, and one missing when **Local only** restarts the stream; one that's missing at any other start still fails the start. `notes` is true while it holds notes from the desktop and `notes_shown` while they're on its screen. `notes_closed` is true once they were closed on the phone (Back or the close button). It doesn't open them again until new `notes` come. `notes_preview` is true while the phone's Preview is open and holds the notes back, since opening them would restart the camera session; they open once Preview closes. `stats` holds what the phone measured for the desktop's Stats card, only while the desktop is asking. Each field is left out when the phone can't measure it: `encode_ms` and `encode_max_ms` are the average and the slowest time over the last two seconds from a frame's camera timestamp to coming out of the H.264 encoder (only where the camera stamps frames on the phone's own clock, which excludes MJPEG), `queue_ms` is the longest a packet waited to go to the socket (TCP viewers), `encoder_fps` is what the encoder put out, `thermal` is Android's thermal status from 0 (none) to 6 (shutdown), 3 and up being where the phone lowers the frame rate (Android 10 and newer) and `thermal_headroom` is its forecast of how close to throttling the phone is, 1.0 being at it (Android 11 and newer). `sensors` lists what `/v1/sensors` can stream on this phone (it's there even when empty). Fields at their default value are left out. Read them with a default.

`cropTags` is true on a phone whose H.264 frames carry the crop their camera used (see [Capture time in H.264](#capture-time-in-h264)).

The desktop includes its own crop in the `zoom` control, even when only the pan changes. `preview_crop` is the extra zoom inside the stream frame and `preview_x`, `preview_y` are its centre before rotation (defaults 1, 0.5, 0.5). These affect Preview only. The four zoom fields in `/v1/state` still describe the camera request. When you turn the dial on the phone, `preview_crop` in the same response tells the desktop how much more to crop around the centre (default 1).

## Overdrive

Overdrive uses Android's constrained high speed mode (the one behind slow motion in camera apps) for frame rates a lens doesn't have otherwise. Such a lens lists `overdrive` in its `cameras[]` entry with each size and the rates it adds there: `[{"width": 1280, "height": 720, "rates": [60, 120]}]`. Only rates past `maxFps` are in it. The desktop doesn't send `overdrive` for a lens without the list. It sends 1 while one of these rates is picked.

In `/v1/state`, `overdrive` is what the computer last set. `overdrive_active` is true while the camera runs in that mode. That only happens on Light, for a rate the usual mode doesn't have and while the phone isn't too hot. The camera then runs at 120 fps. For 60 the encoder drops every other frame. After the phone got too hot it runs in the usual mode until five minutes after it cooled down, with `heat_fps` at the usual rate.

Android controls exposure, white balance, focus, noise reduction and sharpening in that mode. The current lens reports `supportsManualSensor`, `supportsManualWB` and `supportsManualFocus` as false until it ends. The locks, `ae_comp`, focus and metering points, zoom, torch and OIS still work. Manual values are remembered on the phone and used again afterwards. The `exposure`, `wb` and `focus` revisions rise with origin `phone` when it starts and when it ends.

If the phone refuses the mode or no picture comes out of it, the camera reopens in the usual mode with `overdrive_error_code` set to `refused`, `stopped`, `slow` (no more frames than the usual mode gives) or `preview` (it ran until Preview was opened on the phone). It isn't tried again until `overdrive` is set to 0 and then 1.

## Texts the desktop words itself

The desktop is translated and the phone's English isn't. Where the phone has something to show it sends a fixed code and the numbers the sentence needs and the desktop words it in its own language. An answer that refuses something has the English next to it, for logs and for a code the desktop doesn't know.

| Where | English text | Code and fields | Codes |
|---|---|---|---|
| `/v1/state` `cameras[]` | | `facing`, `focalMm` (35 mm equivalent, left out when not known), `sensorOrientation` (degrees clockwise the camera's picture is turned from upright with the phone held upright, always sent including 0) and `lensKind` (left out for a camera that is just one lens). `hasOis` is the OIS part | `facing`: `back`, `front`, `external`. `lensKind`: `physical` (one lens of a multi-lens camera), `auto` (the multi-lens camera itself) |
| `/v1/state` | | `codec_error_code`, and `codec_error_width` and `codec_error_height` for the size it is about | `h264_unavailable`, `camera_cant_feed`, `camera_stopped` (all three: this size or rate won't work here, which `codec_unsupported` says too), `encoder_stopped` (a crash) |
| `/v1/state` | | `camera_error_code` | `camera_in_use` |
| `/v1/audio` and `/v1/audio.udp` refusal | `error` | `code`, in the same body: `{"error": "The phone's microphone is in use", "code": "mic_in_use"}` | `mic_none`, `mic_not_streaming`, `mic_permission`, `mic_open_app`, `mic_in_use` |

The desktop shortens a lens to the name on its button ("Auto ~24mm OIS", "F/~25mm") from these fields. (LensLink sends a `label` instead, which the desktop cuts down to the same.) That name is also what a saved shortcut and the "which lens is live" comparison go by and remains in English. Only the words shown are translated.

## `POST /v1/control`

JSON body `{"action": "<action>", ...params}`.

| `action` | extra params | effect |
|---|---|---|
| `camera` | `id=<id> reset_zoom=1 switch=<n> session=<id> seq=<n>` | Switch camera (group `lens`). `reset_zoom=1` (the desktop sends it) starts the new lens unzoomed (group `zoom`), so no frame of it gets the last lens's crop. Unsupported manual settings or Camera2 auto-hold locks (`ae_lock`, `awb_lock`, `af_lock`) drop on a lens without them and bump their group revision. `switch` numbers the desktop's lens picks. The reply echoes it and the lens mark on later frames carries it |
| `resolution` | `width=<int> height=<int>` | Set the capture resolution to one of the lens's reported supported sizes |
| `auto` | - | Restore auto exposure and clear `ae_lock` (group `exposure`) |
| `exposure` | `iso=<int> shutter=<long ns>` | Set manual ISO and shutter in one step, each fitted to the lens's range (0 or less is refused; group `exposure`) |
| `exposure_hold` | None | Hold auto exposure as manual ISO and shutter. The exposure revision advances when the hold takes effect. Refused with `no_measurement` when the lens lacks manual exposure or no frame has reported exposure yet |
| `iso` | `value=<int>` | Set ISO, fitted to the lens's `isoMin`-`isoMax` (0 or less is refused); switches AE to OFF (once shutter is also set; until then `auto` stays `true` in `/v1/state`; group `exposure`) |
| `shutter` | `value=<long ns>` | Set shutter in nanoseconds, fitted to `shutterMinNs`-`shutterMaxNs` (0 or less is refused); switches AE to OFF (once ISO is also set; group `exposure`) |
| `ae_lock` | `value=1\|0` | Hold or release auto exposure with Camera2 `CONTROL_AE_LOCK` on lenses without manual exposure (group `exposure`) |
| `wb_auto` | - | Restore auto white balance and clear `awb_lock` (group `wb`) |
| `wb_kelvin` | `kelvin=<int> [tint=<float -150..150>]` | Set manual white balance from colour temperature (clamped to 2000-10000 K) and tint (default 0, clamped to -150..150); the phone computes the RGGB gains (group `wb`) |
| `wb_hold` | - | Freeze the current measured gains and colour correction matrix from the same frame (group `wb`). Refused with `{"ok": false, "error": "no_measurement"}` when no frame has reported both yet (right after a lens switch) |
| `awb_lock` | `value=1\|0` | Hold or release auto white balance with Camera2 `CONTROL_AWB_LOCK` on lenses without manual WB (group `wb`) |
| `ois` | `value=1\|0` | Toggle OIS |
| `focus_mode` | `value=continuous\|manual` | Switch autofocus / manual focus (also ends point focus and clears `af_lock` and `meter_point`; group `focus`) |
| `af_lock` | `value=1\|0` | Hold or release autofocus via Camera2 AF trigger on lenses without manual focus (group `focus`) |
| `focus_point` | `x=<0..1> y=<0..1> [size=<0..1>]` | Focus on a point of the stream frame (group `focus`), and meter exposure there while it's automatic (group `exposure`). `size` is the region's side as a fraction of the frame's shorter side (default 0.1). Refused on a lens without `supportsFocusPoint`. `/v1/state` then reports `focus_mode: "point"` |
| `meter_point` | `x=<0..1> y=<0..1> [size=<0..1>]` | Meter exposure on a point of the stream frame while it's automatic and leave focus as it is, for a lens that can't focus on a point. Leaves the exposure revision unchanged. Same `size` as `focus_point`. Refused on a lens without `supportsMeterPoint`. Ends with `focus_point`, `focus_mode` or a lens switch |
| `focus_distance` | `value=<float diopters>` | Set manual focus distance, fitted to 0-`minFocusDistance` (group `focus`) |
| `zoom` | `ratio=<float> crop=<float> x=<0..1> y=<0..1> session=<id> seq=<n>` | Zoom on the phone (group `zoom`): `ratio` is the centred zoom (a multi-lens camera switches lens on it), `crop` extra zoom inside that, centred on `x`, `y` of the view. Android only crops inside the picture at `ratio` 1 and ignores the crop above it, so to a phone with `cropTags` the desktop sends `crop` 1 with a longer lens and crops the rest itself. The desktop sends at most ten a second, the latest framing |
| `ae_comp` | `value=<int steps>` | Set exposure compensation, in the lens's AE-compensation steps (see `aeCompStep`), fitted to `aeCompMin`-`aeCompMax` (group `exposure`) |
| `nr_mode` | `value=<int 0-4>` | Set noise reduction mode (desktop UI only offers 0/1/2 = Off/Fast/High Quality) |
| `edge_mode` | `value=<int 0-3>` | Set sharpening/edge mode (desktop UI only offers 0/1/2 = Off/Fast/High Quality) |
| `black_level_lock` | `value=1\|0` | Toggle black level lock |
| `low_light` | `value=1\|0` | Let auto exposure slow the camera down in the dark (to 10 fps where the phone has a range for it, else the nearest below), with high quality noise reduction |
| `h265` | `value=1\|0` | Whether the desktop accepts H.265 on Light. See [H.265 on Light](#h265-on-light). Ends with the stream |
| `clean_video` | `value=1\|0` | Cleaner video while the desktop stacks frames: the H.264 bitrate follows the link like Dynamic, up to the encoder's top (100 Mbps at most) where Dynamic usually stops at 2.5 times Auto. `0` goes back to the bitrate asked for, which `bitrate` sets meanwhile without taking effect. Ends with the stream. Only on a phone with an H.264 encoder |
| `draw` | `id=<int>`, `steps=<text>` | Draw these effects into the picture before it's encoded (see [Effects drawn on the phone](#effects-drawn-on-the-phone)) |
| `torch` | `value=1\|0` | Toggle flash/torch |
| `jpeg_quality` | `value=<int 1-100>` | Set JPEG quality on the phone |
| `bitrate` | `value=<int bits/s>` | Set Light's bitrate (clamped to 1-100 Mbps and to what the phone's encoder takes); `0` sizes it from resolution and fps (Auto). Over Wi-Fi Auto follows the link like Dynamic, but never above that size. `-1` is Dynamic (the phone follows the link, see below). `-2` is Auto's bitrate held there over Wi-Fi too. |
| `camera_on` | `value=1\|0` | Turn the camera off (the server and `/v1/audio` keep going, every camera setting is kept, and controls sent meanwhile apply when it's back) or on again. A camera that won't reopen stays off and `/v1/state` reports `camera_error_code` instead of the stream ending |
| `stats` | `value=1\|0` | The desktop's Stats card is open (`1`) or closed (`0`). `/v1/state` carries `stats` for 10 s after a `1`, so the desktop sends it again every few seconds, and a desktop that disappears leaves nothing measuring |
| `keyframe` | - | Ask the H.264 encoder for a keyframe now. The desktop sends it when a plugin starts or stops changing the video before decoding it, so the change starts from a whole picture and the picture recovers afterwards without waiting for the next keyframe. It also asks over TCP when more than 600 ms of video waits to be decoded, to skip ahead to that keyframe. Does nothing on Heavy |
| `fps_target` | `value=<int 1-120>` | Set capture FPS on the phone (the desktop's dropdown offers 15, 24, 25, 30, 48 and 60, and 120 with Overdrive on in its Settings). A new rate rebuilds the capture session, since the rate is also set up with it; expect a short hitch |
| `overdrive` | `value=1\|0 fps=<int 1-120> width=<px> height=<px>` | [Overdrive](#overdrive) on or off. The rate and size are optional and go with it so the camera opens once for all three |
| `notes` | `text=<string>` | Show the notes on the phone's screen next to the front camera, scrolled to the top (an empty `text` takes them down). They go when the stream stops. The phone opens them right away while the app is on screen, otherwise next time it is |
| `notes_style` | `size=<int sp 16-120> speed=<int 0-10> playing=1\|0` | How the notes look and scroll, each optional: `speed` 1 to 10 is 0.12 to 1.2 lines a second and 0 only scrolls by hand, and they scroll while `playing` is 1 |
| `notes_scroll` | `by=<int>` or `to=top` | Move the notes by that many typed lines (negative goes back, and the first step back from the middle of a line goes to its start), or back to the top |

On Dynamic the phone measures its own H.264 sending. Every 250 ms it takes the shortest time a packet waited to go out (a queue that persists rather than a keyframe's burst) and how much the socket took. A queue that persists for half a second drops the bitrate to slightly under what got through. Otherwise it climbs, first to slightly under where the link filled up last time, then 5% at a time past it. It takes at most one step every 2 seconds. A wait that grows within 2 seconds of a step goes straight back to the rate before it, and the rate that failed stays out of reach for 10 seconds, longer each time (up to 30). It also limits the socket's send buffer to about 100 ms of video and skips ahead to the next keyframe when video has waited over a second, to make a full link show up as a queue right away instead of as lag. Over UDP the queue comes from the desktop's reports instead (see [`/v1/video.udp`](#get-v1videoudp)). `DynamicBitrate.kt` has the rules.

A control body can be up to 1 MiB (for `draw`); `/v1/session` and the rest still stop at 4 KiB.

All responses: `{"ok": true}` or `{"ok": false, "error": "..."}`.

### Control groups and revisions

Five control groups can be changed on both the phone and the computer. `exposure` (`auto`, `iso`, `shutter`, `exposure`, `exposure_hold`, `ae_comp`, `ae_lock` and the metering part of `focus_point`), `wb` (`wb_auto`, `wb_kelvin`, `wb_hold`, `awb_lock`), `focus` (`focus_mode`, `focus_distance`, `af_lock` and the focus part of `focus_point`), `zoom` (`zoom`) and `lens` (`camera`). The other controls (`bitrate`, `fps_target`, `jpeg_quality`, `nr_mode`, `edge_mode`, `ois`, `torch`, `low_light`, `clean_video`, `h265`, `black_level_lock`, `resolution`, `notes`, `stats`, `camera_on`, `keyframe`) are desktop-only and have no group or revision. `meter_point` also has no group or revision.

Every applied change to a group bumps its revision number (starting at 0 per stream run) and records its `origin` (`phone` or `computer`). Side effects bump too, for example a lens switch that drops manual focus or `af_lock` bumps both `lens` and `focus`. All controls from HTTP and from the phone UI go through one serialized handler.

The desktop numbers every `camera` and `zoom` it sends: `session` is a random id per desktop client and `seq` rises under it. A control whose `seq` is at or below the last one applied from that id is dropped by the phone, which stops a late copy from undoing what followed. `/v1/state` echoes the last pair it applied as `applied_session` and `applied_seq` (`""` and 0 before any). The phone keeps the pair over restarts of the stream and the app. The desktop doesn't take the lens or zoom from a state that doesn't echo the last one it sent, since that state was read before it.

Revisions are only for adoption. The computer is above the phone and the phone does not refuse its changes (no lock or stale refusals). The last change wins. A control doesn't carry a revision.

The desktop checks each `/v1/state` it reads against the settings it last sent (exposure, white balance mode, focus, `ae_comp`, `fps_target`, `jpeg_quality`, OIS, noise reduction, sharpening, black level lock and Low light on a phone that takes it) and sends one that doesn't show again. It does that once per value. A phone that fitted a value to the lens continues reporting the fitted one and that's left alone.

> **Manual exposure note:** `CONTROL_AE_MODE_OFF` only activates when *both* ISO and shutter are set and the selected camera reports `supportsManualSensor`. `CONTROL_MODE` itself remains `CONTROL_MODE_AUTO` throughout and autofocus continues running independently of manual exposure. The desktop uses the `exposure` action to set both ISO and shutter in one step.

## `GET /v1/changes`

Long poll so the desktop learns about phone-side control changes and rotation right away without polling `/v1/state` every second. Ask with `GET /v1/changes?revs=<e>,<w>,<f>,<z>,<l>` (plus optional `&orientation=<0|90|180|270>` with the last orientation the desktop saw, and `&mic_silenced=1` while the phone last said so), where `revs` lists the desktop's last seen revision numbers in order (`exposure`, `wb`, `focus`, `zoom`, `lens`).

```json
{
  "revs": {"exposure": 0, "wb": 1, "focus": 0, "zoom": 0, "lens": 0},
  "origin": {"exposure": "computer", "wb": "phone", "focus": "computer", "zoom": "computer", "lens": "computer"},
  "orientation": 0
}
```

If `revs` is omitted or differs from the phone's current revisions, or if the phone's orientation is known and differs from `orientation` (or `orientation` was omitted), the phone answers at once. Otherwise the request is open for up to 20 seconds and is answered as soon as any revision, the phone's orientation or `mic_silenced` changes, or with the same values when the 20 seconds are up. It's cheap (no camera list) and takes one of four poll slots while waiting (separate from the 16 stream slots). A newer poll with the same token, or a client that hangs up, ends the older poll within about a second. When the desktop sees one of them change, it fetches `/v1/state` for the new values.

Until the phone has a reading (a stream that starts lying flat has none yet), `orientation` is left out of this answer and of `/v1/state`. The poll isn't woken for it either.

`mic_silenced` is `true` here and in `/v1/state` while Android gives Telescope silence in place of the microphone and left out otherwise. That happens during a call, while another app has the microphone or with microphone access switched off. The phone knows it from Android 10 on.

## Photos: `/v1/still`

A real photo from the phone's camera at full quality rather than a frame of the video. Each lens that can take them has a `stills` object in `cameras[]`:

| Field | Meaning |
|---|---|
| `formats` | `jpeg` always, then `heic` (Android 10), `ultrahdr` (Ultra HDR JPEG, Android 14) and `raw` (a DNG) where the lens lists them |
| `width`, `height` | The largest JPEG, which is what a photo is taken at |
| `maxResWidth`, `maxResHeight` | The JPEG from the maximum resolution sensor mode (Android 12), only when it's bigger. `maxResRaw` is true when RAW works in that mode too |
| `extensions` | The maker's own modes the lens has through Camera2 extensions (Android 12): `night`, `hdr`, `bokeh` and `auto` |
| `extensionSizes` | The size each of those modes takes its photos at, like `{"night": {"width": 3840, "height": 2160}}`. Often smaller than `width` and `height` |
| `exposureMaxNs` | The longest exposure the sensor and its frame duration allow, for long exposures. 0 on a lens without manual exposure |
| `bracketing`, `focusBracketing` | Exposure bracketing (needs manual exposure), and focus bracketing and `focus_diopters` below (need manual focus) |
| `noiseReductionHq`, `sharpeningHq`, `hotPixelHq`, `distortionCorrection` | The high quality noise reduction, sharpening and hot pixel modes, and whether distortion correction can be switched |
| `burstMax` | The most pictures one request takes, counting every burst, bracket and focus step |
| `exposureMinNs` | The fastest shutter of a lens with manual exposure |
| `bracketMax` | The most pictures of an exposure bracket, up to 12 EV from the middle |
| `focusStepsMax` | The most steps of a focus bracket |

A lens of a multi-lens camera has no full resolution mode or maker modes (those belong to the camera as a whole) and its RAW needs Android 12. Because the phone reads all this once per lens when the stream starts, `stills` can be missing from the first state or two.

### Taking one

`POST /v1/still` with `{"action": "take", ...}` and any of these, all as strings or numbers like `/v1/control`'s params:

| Param | Effect |
|---|---|
| `id` | 16 hex digits the computer picked, which the photo goes by from then on. Sending the same one twice takes one photo, which lets a computer that never got the answer try again. Left out, the phone picks one |
| `format` | `jpeg`, `heic`, `ultrahdr`, or `none` for RAW only |
| `raw` | `1` for a DNG as well (from the same exposure as the JPEG) |
| `quality` | 1-100 for JPEG, HEIC and Ultra HDR, 95 when left out |
| `max_res` | `1` for the maximum resolution sensor mode (JPEG and RAW only) |
| `extension` | `night`, `hdr`, `bokeh` or `auto`. JPEG only, and the maker's processing sets its own exposure and focus, so it can't go with RAW, bracketing or a manual exposure |
| `exposure_ns`, `iso` | A manual exposure, fitted to `exposureMaxNs` and the lens's ISO range. Either one alone takes the other from the stream (as set by hand, or what auto exposure picked) |
| `bracket_ev` | Exposure steps in EV from that exposure, like `-2,0,2`: up to `bracketMax`, each between -12 and 12. The exposure time moves first and ISO only where the time runs out |
| `focus_steps`, `focus_from`, `focus_to` | Focus bracketing: 2 to `focusStepsMax` pictures from `focus_from` to `focus_to` in diopters (the nearest focus to infinity when left out) |
| `focus_diopters` | One focus distance in diopters for the photo instead of autofocus (0 is infinity), fitted to the lens's `minFocusDistance`. Needs `focusBracketing` and can't go with `focus_steps` or `extension` |
| `count` | A burst: everything above taken this many times |
| `timer_s` | Wait 0-30 seconds before shooting |
| `rotation` | 0, 90, 180 or 270, written into the JPEG and DNG orientation |
| `desktop_transforms` | `true` when the computer turns and crops the photo itself. A JPEG, HEIC or Ultra HDR then comes whole, without the stream's digital crop and pan, and on the lens the stream's optical zoom has switched to. RAW alone is unchanged |
| `nr_hq`, `edge_hq`, `hot_pixel_hq` | `1` for the high quality mode, ignored by a lens without it |
| `distortion` | `1` or `0` to switch distortion correction on or off. Left out, the camera does what it does anyway |

Everything else comes from the stream, meaning the lens, zoom and crop, manual exposure, white balance, focus, exposure compensation, OIS and the torch.

The answer is `{"ok": true, "id": "<id>"}`, or `{"ok": false, "error": "...", "code": "..."}` with one of these codes: `unsupported` (the lens can't do what was asked, or can't take photos at all), `bad_option`, `not_ready` (the phone hasn't read the lens yet, or bracketing has no light reading to start from), `busy` (another photo is still being taken, as only one goes at a time), `full` (no room for the files on the phone, nothing is taken) and `camera_off`. The desktop lines up presses itself and sends the next photo once the one before it is `done`, while its files are still coming over.

A plain photo goes into the stream's own camera session next to the video and the video doesn't stop for it. Only the first photo makes a hitch of a fraction of a second, while the session is set up again with the photo's output. The next ones reuse it. When the phone won't take that output next to the stream's (and always for the maker's modes) the photo gets a separate session and the video pauses for a second or two, plus the exposure. The phone checks with `isSessionConfigurationSupported` where it can (Android 10) and remembers what didn't fit until the stream ends. While a photo is being taken the phone doesn't drop a viewer for sending it no frames.

### Getting the files

`GET /v1/still?id=<id>` reports how it's going:

```json
{"id": "61155b2c22c2ab28", "rev": 4, "state": "capturing", "shots": 3, "taken": 1, "paused": false,
 "files": [{"name": "IMG_20261026_142501_01.dng", "size": 48711980, "type": "image/x-adobe-dng"}]}
```

A shot's RAW and its JPEG have the same name apart from the extension, so the desktop can pair them. File names are kept to what Windows accepts when the desktop saves them.

A file of a photo taken with `desktop_transforms` can have `lens_ratio`, the optical zoom of its lens next to the main one. The computer takes that share out of the crop it makes.

`state` goes from `waiting` (the timer, with `countdown_ms` left) to `capturing` and ends at `done` or `failed` (with `error` and `code`, the latter one of the codes above, or `interrupted` when the lens changed, the camera reopened (a new size or codec) or turned off, or the stream stopped, `timeout` and `failed`). A setting that only rebuilds the stream's camera setup (the frame rate, low light, the phone's preview) doesn't end a photo. The photo continues and the phone requests whatever the rebuild dropped once more. Changes the phone makes without being asked, like Dynamic's frame rate step or the heat, wait until the photo is done. Every photo ends. It gets 10 s plus 5 s a picture plus its exposures after the timer and a photo that shot and then hears nothing from the camera for 6 s (plus its longest exposure) has stalled. A stalled photo with any of the best quality modes (`nr_hq`, `edge_hq`, `hot_pixel_hq`) goes again once without them. Photos of that format on that stream leave them out from then on; otherwise it ends with `timeout`. Should the camera thread itself get stuck in the phone's camera service, the phone still reports `timeout` a few seconds after that limit (twice it, with the best quality modes). The best quality modes leave the photo's frame out of the video. `paused` is true while the video is paused for it, which also covers any manual exposure next to the stream, since those frames are left out of the video and the phone then delays the preview until its exposure has settled again (1.5 s at most). `files` lists every file written so far in the order they were taken. A desktop can start fetching them before the last one is done.

`exposure_ms` is how long the sensor may be busy with the whole photo. It includes a manual shutter the photo takes over from the video and is doubled where the best quality modes may make it go again. The desktop adds it to its own time limits.

`rev` goes up with every change. With `&rev=<the last one>` the answer comes when there's a newer one or after 2 seconds. That's how the desktop learns of a picture the moment it's written.

`GET /v1/still/file?id=<id>&n=<index>` sends file `n` (from 0) with its `Content-Length` and `Content-Type`, streamed in pieces since a RAW file is often 50 MB or more. Up to eight files go out at once, on slots of their own which leave the video's alone. One that finds them all taken gets a `503` after a moment. The desktop fetches at most four at a time from a phone. A download that stops moving for 30 seconds is cut off. With `&wait=1` a file that isn't written yet gets up to 5 seconds to be. The desktop requests the next file that way ahead of time and has two downloads going, which leaves no connection to set up once the picture is there. Both `GET` requests answer `404` for an `id` or file the phone doesn't have (any more) and for another computer's photo.

`GET /v1/still` without an `id` lists the photos this computer (by its token) hasn't told the phone to forget, as `{"photos": [{"id": "...", ...}]}`.

`POST /v1/still` with `{"action": "forget", "id": "<id>"}` deletes the files once the desktop has them on its disk. It always answers ok, also for an `id` that's already gone or was never there. A photo with that `id` isn't taken afterwards either. Another computer's photo isn't touched. For a photo still being taken it cancels the photo. The captures still queued are dropped and the files already written or still arriving are deleted. Until then they stay on the phone, also after the stream or the app stops, for 30 days. The phone checks that limit when the app starts as well. When a computer is removed, from either side, its photos are deleted from the phone.

The desktop gives up on a photo whose status hasn't moved for 45 s plus its exposures (`timeout`) and ends one as `interrupted` as soon as its own stream to that phone stops or restarts. A photo it gave up on, couldn't save or lost the phone during isn't forgotten. Before requesting a photo it writes down the `id`, the folder and the turn in `photos-waiting.json` next to its settings, and when that phone streams again (or after half a minute, if it still does) it fetches what the phone lists and saves it where it belongs. A photo that was cancelled or hidden is marked there as unwanted at that moment and never fetched. The mark goes once the phone has confirmed that it deleted the photo.

The video's picture saved at the press is written down there too. A JPEG that comes late takes its name. A RAW photo or a burst is saved under its own names and the picture goes. A picture that was edited or moved meanwhile is left alone.

## Capture time in H.264

Every Light frame packet, on `/v1/video.h264` and on `/v1/video.udp`, starts with one SEI NAL unit (not the SPS/PPS config packet) that contains the time the camera captured the frame:

```
00 00 00 01   start code
06            NAL header: SEI
05            payload type 5, user_data_unregistered
19            payload size, 25
54 45 4C 45 53 43 4F 50 45 2D 54 49 4D 45 31 31   "TELESCOPE-TIME11"
cc            clock: 0 = elapsedRealtimeNanos (clock_boot_ns), 1 = System.nanoTime (clock_mono_ns)
tt x 8        capture time in nanoseconds on that clock, big endian
80            trailing bits
```

The clock and time bytes carry the usual H.264 emulation prevention (a `03` goes in after `00 00` when the next byte is `00` to `03`), which a reader removes. The packet after the SEI is exactly what the encoder made. The access unit reads `AUD [SPS PPS] SEI slice`. Decoders that don't know the UUID skip it. The phone picks the clock per frame from the timestamp itself and takes the one that puts it 0 to 2 s before now. When both clocks fit (they read alike until the phone has slept), the camera's declared timestamp source decides and failing that the smaller gap. A frame that fits neither gets no SEI.

A newer phone adds a second message to the same SEI, before its trailing bits: the crop the camera reported for that frame (`CaptureResult`), in the terms of the `zoom` control.

```
05            payload type 5, user_data_unregistered
20            payload size, 32
54 45 4C 45 53 43 4F 50 45 2D 43 52 4F 50 31 31   "TELESCOPE-CROP11"
ff x 16       ratio, crop, x, y as 4 byte big-endian floats
```

The desktop crops each frame against it. That way a new crop sent while zooming or framing is taken over on exactly the frame that first shows it, and a crop the camera changed or ignored is still known. The phone sends it only together with a capture time, since that's what the desktop finds the frame by after decoding. The phone tags a frame when the camera's report for it has already come in or arrives within 8 ms. Now and then a frame goes out untagged. Once a stream's frames have had tags, an untagged frame while a new crop is on its way could be either crop. The desktop compares its picture with the frames before it. The first frame of such a run is skipped, the rest are shown. At other times it gets the crop of the frame before it. On Heavy, where frames carry none, the desktop finds the frame by comparing pictures.

A third message names the lens that took the frame, again only with a capture time:

```
05            payload type 5, user_data_unregistered
nn            payload size, 16 + the id's length (1 to 64 bytes) + 5
54 45 4C 45 53 43 4F 50 45 2D 4C 45 4E 53 31 31   "TELESCOPE-LENS11"
..            the lens's id in UTF-8, as `/v1/state` lists it in `cameras`
00            ends the id
ss x 4        big-endian `switch` of the last `camera` control the camera has carried out, 0 before any
```

While a preset switches lenses, the computer holds the earlier framing on the old lens. Each frame's crop tag sets how much of that framing is left to crop on the computer. The hold ends at the first frame marked with the new lens's id and the `switch` number of the control that asked for it. A frame buffered from before that control has an older number. The hold gives up 3 seconds after the phone replies to the control, or 10 seconds after the first frame if no reply has come. It carries across a reconnect of the same stream.

Only an id in the `cameras` list ends a hold, and none does before the list arrives. A stream that has shown any mark keeps a hold through frames without one. After a reconnect, a `switch` of 0 means the phone restarted its camera, and the lens id alone ends the hold. For an unmarked stream (MJPEG), only the first 10 frames are held. A preset applied later is framed at once.

A fourth message has the number of the list of effects drawn into the frame (see [`draw`](#effects-drawn-on-the-phone)). It's left out of a frame that has none:

```
05            payload type 5, user_data_unregistered
14            payload size, 20
54 45 4C 45 53 43 4F 50 45 2D 44 52 45 57 31 31   "TELESCOPE-DREW11"
nn x 4        big-endian `id` of the `draw` control whose list was drawn
```

## Effects drawn on the phone

Slow computers can leave their effects to the phone, which draws them between the camera and the encoder. The desktop sends the `draw` control after 4 seconds in which it dropped over 10% of the frames, spent over 40% of the time between frames on effects, or had to leave an effect out. There is no setting for it. `TELESCOPE_PHONE_DRAWS=1` sends it right away on any computer, for testing.

- The shaders are the desktop's own, translated from WGSL to GLSL ES 3.00. The phone app has a player for them and no code for any single effect.
- `draw` has an `id` above 0 and `steps`: the list as JSON, compressed with zlib and written in base64. Empty `steps` end the drawing.
- The list has the `width` and `height` of the upright picture, the turn to it from the camera's picture (`there`) and back (`back`) as six numbers each, and `steps`. A step has its `vertex` shader, `passes`, `pictures` (`width`, `height`, `id` and `rgba`, which is empty for one with the same `id` in the list sent before), `params` and `last` (true when it reads the last frame it drew). A pass has its `source` (empty for one that reads as black), `width`, `height`, `soft` (true when it needs half floats), `textures` by name (`input`, `last`, `passN` or `pictureN`) and `blocks` by name (`frame` or `params`). Lists over 4 MB unpacked, or with sizes or counts out of bounds, are refused.
- Steps at the Effects and Colour stages can go to the phone, up to the first one that has to stay on the computer. Background, Privacy blur and covers hide things and stay on the computer. Background comes before the effects in the chain, which keeps the effects on the computer too while it's on.
- While something looks for people or motion (a second person, a hand sign, the photo trap) or reads the clean picture (QR codes, Auto grade), the desktop ends the drawing. It doesn't let them see frames that were still drawn on.
- A dragged slider sends at most about 200 KB a second. The changes in between are left out and the last one always goes out.
- Each frame is marked with the list drawn into it. The desktop leaves out those steps for that frame and runs them for an unmarked one, which keeps an effect from missing or being drawn twice around a switch.
- Drawing ends at thermal status 2 (moderate), below 20% battery without a charger, when a frame takes over 40% of the time between frames, or after a graphics error. A new list is first timed on empty pictures, out of sight. The desktop sends the list again after 3 seconds and then waits four times longer each time, up to 5 minutes. An end is sent every 3 seconds until the frames come unmarked.
- In Overdrive at 120 fps all effects stay on the computer, since some phones give only the encoder every picture there.
- The first list after a start reopens the phone's camera once. The first change to H.265 leaves the effects to the computer for a moment, until the phone has set them up again.

## H.265 on Light

A Light stream always starts in H.264. While it runs it can change to H.265 and back, on `/v1/video.h264` and `/v1/video.udp`, over the same connection. Each change begins with new parameter sets and a keyframe. From there the SEI and delimiter of a frame packet are the ones of that format (NAL types 39 and 35 in H.265).

- The desktop sends the `h265` control with `1` when its graphics card decodes H.265, **Light format** in Settings is on **Automatic** and no plugin changes the stream's packets. The phone counts it for that computer only and forgets it when the computer stops watching. Without it, or with a second computer watching, the phone stays in H.264.
- The phone changes when the bitrate has been at most half of what Auto gives the size and frame rate for 5 seconds. With more bits the two formats look alike. That covers a slow connection at any size, 4K at 60 fps (Auto stops at 30 Mbps) and a low bitrate picked by hand.
- First it encodes 12 drawn pictures in H.265 while H.264 carries on. The camera moves over only if they all come out, in order and with parameter sets a decoder can read.
- Dynamic, and Auto over Wi-Fi, follow the link the same way in both formats. A change of format keeps the bitrate and the frame rate they were at.
- H.264 returns when the H.265 encoder stops, drops more than 15% of the frames, puts them out of order or needs over 20 ms (or a frame) more than H.264 did right before. When the camera has slowed down since, that limit grows along with the time between its frames. `h265_error` is then `refused`, `stopped`, `silent`, `slow`, `late` or `reorders`.
- Overdrive streams in H.264 only. `h265_helps` is `false` while it runs.
- The desktop sends `0` when its graphics card fails at H.265 or is too slow for it. The processor only decodes the few pictures until H.264 arrives.
- After a failure the desktop sends no `1` to that phone for a day, after the second one for a week and after that for 30 days. The rules are in `H265Choice.kt` and `rust/crates/shell/src/h265.rs`.

## `GET /v1/video.udp`

The same video as `/v1/video.h264`, with the frames sent over UDP. One lost packet on a busy Wi-Fi doesn't hold up everything behind it the way TCP does. The desktop only requests it on a Wi-Fi route with the Light format and **UDP on Wi-Fi** on in Settings. Until someone touches that switch it does so only when the bitrate is Auto or Dynamic, since a fixed bitrate on a thin link loses most of its frames over UDP. Changing the switch, or going to or from a fixed bitrate before anyone touched it, reconnects onto the other transport.

- The desktop opens a UDP socket and asks `GET /v1/video.udp?port=<its port>`. Over the phone's loopback (USB) the answer is `409`, since there's nothing to gain there.
- The reply is `application/x-telescope-udp` and its first line is the JSON `{"key": <32 random bytes, base64>, "port": <the phone's UDP port>}`. The request then remains open and the phone writes `\n` to it every second. The UDP stream doesn't end with it because a phone that moves to another network loses that connection and not the datagrams. The key comes over the pinned HTTPS connection and is as private as the token.
- Every datagram is an 8-byte big-endian counter followed by AES-256-GCM of the plaintext, with the nonce being a direction byte (`1` phone to desktop, `2` desktop to phone), three zero bytes and the counter. Each side drops anything that doesn't decrypt or that it has already seen (a 4096-datagram window).
- Phone to desktop, each plaintext is a piece of one frame: frame number (u32), piece index (u16), piece count (u16), flags (u8, `1` for a keyframe), then up to 1100 bytes of Annex-B. Keyframes start with the encoder's SPS/PPS and the desktop can start at any of them. Every frame ends with an access unit delimiter.
- While datagrams get lost, the phone also sends spare data, with flag `2` and the piece index being a group number: the number of groups (u16), the lengths of the group's pieces XORed (u16), then their bytes XORed. A group is every piece whose index gives the group number modulo the number of groups. The desktop makes any one missing piece of a group from it. With as many groups as pieces, each piece goes out twice.
- Spare data starts at 1% lost over the last 2 seconds and goes on for 5 seconds after. It amounts to 3 times the share lost, at least 20% and at most 100% of the video. A NACK that shows 3 or more holes in a frame (and 30% of it) starts it at once with 100% for half a second, unless there was a queue lately. It follows the last piece of its group by 9 ms because a microwave oven disturbs 10 of every 20 ms, or 8.3 of 16.7 where the mains has 60 Hz. None goes out while a queue of 30 ms shows that the link is full, nor for 5 seconds after one of 60 ms or after 65% lost. When no frame comes whole without resends, it only starts if none queued for 30 ms on the way in the last 5 seconds, since a full link has a queue before it loses anything. Pieces asked for again go out twice in the same way.
- Desktop to phone, the first byte is the type: `1` NACK (frame number u32, then the missing piece indexes as u16, or none for the whole frame), `2` keyframe please, `3` hello, `4` report, `5` bye (the desktop is done and the session ends). The desktop sends a hello every half second, which also holds its firewall open for the phone's datagrams.
- Each side sends to the address and port the other's newest valid datagram came from (the highest counter, since an old one can arrive late). That follows a NAT in between and a phone that changes networks. When the phone hears nothing for 200 ms and has another address of its own by then, it opens a new socket. The desktop then also moves its control and sound connections to the new address.
- After 150 ms without a datagram the desktop sends a hello with a second byte `1` (a knock) every 15 ms. The phone answers the first one that gets through after 200 ms of silence with a keyframe at once.
- The report goes out every 90 ms whatever the bitrate (100 would be five periods of the mains and a microwave oven would hit one after the other), all big-endian: datagrams it took (u32), the highest datagram counter it saw (u32, its low 32 bits), bytes of video it took (u32), its own clock in ms (u32), the newest frame it has whole (u32, all ones before any), how many ms ago that frame became whole (u16) and frames it gave up on (u16). Every count only grows and wraps around. A lost report costs nothing. While spare data comes in, the desktop sends reports, NACKs and keyframe requests a second time 9 ms later. A phone without Dynamic over UDP ignores it.
- The phone checks pairing while the session is open and closes it when that token is revoked, the encoder closes, or no authenticated feedback arrives for 5 seconds. The desktop ends it after 4 seconds without a datagram or 10 without a complete picture. Recent feedback counts as an active viewer.
- A NACK replaces the ones before it for the same frame: the phone drops resends that are still waiting for pieces it no longer names. It stores the last 90 frames for resending and gives at most one keyframe per 300 ms however many are asked for. When its queue to that desktop backs up, it drops what's queued and waits for the next keyframe. When frames queued 100 ms or more on the way and 25% was lost, the router is full. The phone then drops what's queued and what it stored, sends nothing for as long as that queue was (300 ms at most) and goes on with a keyframe. It does this at most once a second.
- The desktop re-requests a piece 3 ms after later ones overtook it, or 13 ms while pieces come twice, by when the second one is here if it wasn't lost too. The end of the newest frame may still be arriving and gets 10 ms plus twice the usual gap between pieces (60 ms at most). It asks again once an answer takes longer than they usually do (12 to 400 ms, 50 ms before the first). That time is the average plus 4 times the usual difference from it, or once while spare data comes, since a late answer is probably a lost one then. After 250 ms it also asks for a keyframe, and goes on from whichever is whole first. Until then the last picture stays up rather than decode on a broken reference. A partial keyframe, including the first one, is repaired too; its timeout starts over while more pieces arrive. A newer keyframe can replace a full backlog, and a complete one also replaces a frame that has held it up for 20 ms. When 10 frames in a row are missing completely the desktop asks for a keyframe rather than all of them.
- On Dynamic the phone goes by the reports (`UdpLink` in `UdpVideo.kt`). Datagrams missing between the counters are the share lost, counted once at least 50 went out (at the lowest bitrate one lost in 8 would otherwise look like 12%) and samples in between reuse the last share for up to 2 seconds. Under 3% over the last 2 seconds counts as nothing because the resends cover that much. From 8% it counts at once, like a queue of 60 ms growing to 400 ms at 25%. A frame given up on counts as 10% at least. When loss without a queue is still there a second after a cut for it, the next cut is a trial. If 60 to 150% of that loss is there 1.5 seconds later, sending less didn't help and Dynamic restores the bitrate from before the first one. Loss without a queue then doesn't count until 10 seconds after it stops, unless it grows by half or a third less of the video gets through. At 65% lost it always counts, because a microwave oven only takes about half. After any of those or a queue there are no trials for 30 seconds. Half a second without a report counts as a stall, the same as nothing going out over TCP. What went missing during one isn't counted as loss. Once the link has been clear for 400 ms after a stall that cut the bitrate, Dynamic restores the bitrate from before it. How long a frame takes to go out and become whole on the desktop, beyond the quickest transit of the last 10 seconds, is a queue on the way. The desktop's clock in the report tells when that was, and a report that arrives late doesn't add to it. A frame the desktop asked for pieces of only counts when it took 150 ms or more and no spare data goes out, since the loss explains the rest. Frames waiting on the phone are one too. `DynamicBitrate` goes by the longest of those and takes the bytes that reached the desktop as what got through. A cut also aims low enough to drain a queue on the way within about 2 seconds (the phone can't skip ahead past one sitting in a router).
- On Dynamic, and on Auto over Wi-Fi, the phone also spreads each frame's datagrams out at 6 times (2.5 once the link has filled up) the video's rate or the bitrate Dynamic set (whichever is higher, at least 2 Mbps), instead of sending a keyframe in one burst that a thin router would drop. A frame still goes out within 33 ms however big it is. A keyframe then doesn't hold up the frames behind it. Once Dynamic has cut for a full link, it paces at 1.1 times the fastest the reports showed video arriving while frames queued on the way (but not under 1.2 times the video) to fit a big keyframe through a router that buffers about 100 ms. Its socket's send buffer remains at about 100 ms of video like on TCP. When sending one datagram takes over a second and the desktop is still heard, the Wi-Fi driver is holding on to the datagrams that fill it, and the phone uses the full size until the stream ends.
- When no datagram arrives within 3 seconds (usually a firewall), none of them makes a frame within 10 (a link too thin for even a keyframe), or the phone declines, the desktop switches to `/v1/video.h264` and doesn't try UDP with that phone again for ten minutes. The exceptions are a phone that sends no video over TCP either, as with its camera off, and one whose pictures came over UDP moments before. The desktop then tries UDP once more when the video returns.

## `GET /v1/audio` and `GET /v1/audio.udp`

The phone's microphone as 48 kHz mono s16le in chunks of 10 ms (960 bytes), each after its number (u32, big-endian). Raw sound takes under 1 Mbps and saves both sides the delay and work of a codec. The microphone runs while at least one computer takes it.

- The numbers go up by one per chunk. When the microphone was off or had to be opened again, they go up by the time that passed. The desktop sees from them how much is missing and lines up two connections when it changes from Wi-Fi to USB.
- `/v1/audio` sends the numbered chunks one after another in the response (`application/x-telescope-audio`). The desktop uses it over USB and wherever UDP doesn't get through.
- `/v1/audio.udp?port=<its port>` works like [`/v1/video.udp`](#get-v1videoudp), with the same first line, sealed datagrams and `409` over the phone's loopback. Each datagram is one numbered chunk. While the microphone is silent (another app took it), the phone sends the last number without sound every half second.
- Desktop to phone, the first byte is the type. `1` is a NACK with the missing numbers (u32 each). `3` is a hello, sent every half second and followed by `1` to have each chunk sent twice or `0` for once.
- The desktop asks for a missing chunk as soon as a later one arrives, repeats that every 30 ms and gives up after 250 ms. The phone keeps the last half second. From 1% lost over about 5 seconds the desktop has the chunks sent twice, 20 ms apart, until less than 0.2% is lost. It then waits 15 ms for the copy before it asks.
- When no datagram arrives within 1.5 seconds or the phone declines, the desktop changes to `/v1/audio` and doesn't try UDP with that phone again for ten minutes. The phone stops after 5 seconds without a valid datagram from the desktop, and the desktop reconnects after 3 seconds without one from the phone.
- The phone marks its packets as a call's sound (DSCP EF), which most Wi-Fi sends ahead of the video.

## `GET /v1/sensors`

The phone's motion and light sensors, for as long as the request remains open. The phone only turns a sensor on while some computer has it open, to save battery. Sensor events arrive on a separate thread and don't touch the camera.

- Ask with `?kinds=orientation,light` (any of `orientation`, `accelerometer`, `gyroscope`, `magnetometer`, `gravity`, `rotation`, `light`). Kinds this phone doesn't have are skipped and leaving `kinds` out asks for all of them. `/v1/state`'s `sensors` lists which exist here.
- None of the kinds asked for exists: `409` with `{"error": "This phone has none of those sensors", "code": "sensors_none"}`. The desktop only requests kinds that `/v1/state` lists and tries again later, since `orientation` is missing for a moment while the camera reopens.
- The reply is `application/x-ndjson`, one JSON object per line. The first line is `{"version": 1, "sensors": [...], "alive_ms": 15000}` with the kinds streamed. After that each line has `t` (the phone's clock in ms) and only the kinds that changed since the line before, about 30 lines a second at most: `{"t": 81234, "orientation": {"roll": -2.4, "pitch": 6.1, "camera": "0"}, "light": 212.0}`. Light comes twice a second at most. When nothing changed for a second the phone sends only `{"t": ...}`, which lets a phone notice a computer that's gone (and lets the computer notice a phone that is).
- `orientation` is only offered while one of the phone's own cameras streams (not an external one and not while the camera is still starting). It's worked out on the phone for the picture the stream shows. `roll` is how many degrees the horizon is turned clockwise in the picture as it comes off the phone (before the desktop's flip and rotation), from -180 to 180; turning the picture anticlockwise by that much levels it. `pitch` is how far above the horizon the camera looks (negative below). `camera` is the id of the camera that's streaming, since a camera switch changes the answer. It's computed from Android's gravity sensor (the accelerometer, smoothed, on phones without one), the camera's `SENSOR_ORIENTATION` and which way it faces. The stream itself isn't turned to match the screen. How a person holds the phone is already all in the gravity reading. `roll` is `null` while the camera points within about 10 degrees of straight up or down (where it means nothing). An external camera gets no `orientation` at all because how it's mounted isn't known.
- The other kinds are Android's own readings in the phone's axes (x right, y up, z out of the screen, in portrait): `accelerometer` and `gravity` in m/s², `gyroscope` in rad/s, `magnetometer` in µT, each `[x, y, z]`; `rotation` is the game rotation vector (no compass) as a quaternion `[x, y, z, w]`; `light` is lux.
- Each sensor is registered only for the kinds some open request asked for, about 30 times a second for motion and twice a second for light, and Android may batch the events by up to 0.1 s (1 s for light) where the chip can. It's unregistered as soon as the last request that needs it ends.
- The phone closes the stream when the computer's token is removed, when the stream ends, when a write fails, when its writes have been stuck for 5 seconds, or when that computer made no request at all for `alive_ms`. A computer that vanished without closing the connection (a laptop going to sleep) is noticed either way. While it reads, the desktop requests `GET /v1/sensors/alive` (it answers `{"ok": true}`) every third of `alive_ms`. It takes one of the 16 stream slots like video and audio do.

## `GET /v1/hello`

On port 7480. It's the one request without auth and it only identifies the phone, to let the desktop tell its phone from any other one before trusting a USB forward or an address.

```json
{ "protocol": 4, "phoneId": "3f9c…", "phoneName": "Pixel 8 Pro", "appVersion": "5.5.0", "build": 236 }
```

`phoneId` is random, made once per install and is what the desktop stores the phone by. `appVersion` and `build` let the desktop name which app is out of date when the protocols differ.

Over USB only (a request from the phone's loopback, where `adb forward` lands) the answer has one more field, `"pairable"`. It is `true` while the app's main screen is in front, which is where a pairing offer pushed over adb lands. The desktop uses it to pair a plugged-in phone without a click and to tell a person whose app is closed to open it. Requests over the network never get it. The desktop pairs that way only with a phone adb lists on a USB port and only through an `adb reverse` tunnel. Windows adb names no ports. There it goes by the serial instead (a wireless one is `host:port` or an mDNS name). It makes one offer per phone, which lasts 30 s, carries only `127.0.0.1` and is taken only from loopback by the `phoneId` and certificate that answered this `/v1/hello`. When the tunnel can't be set up no offer is sent. A saved phone that answers `401` to its token gets no offer, since the computer was removed there. The phone remembers the ids of computers removed on it and ignores such an offer from them. The payload pushed over adb has `"automatic": true` for these and `false` for one somebody asked for in Add a source. The phone ignores a pushed offer of another `version`, since it comes again every few seconds and the main screen already asks for the update.

## `GET /v1/ping`

Served on port 7480 by `SessionServer`. Unlike the endpoints above, it exists whether or not a stream is running (while the app's main screen is up, while the camera service is running, while **Wait for my computer** is on, and for 6 s after a stream stops, in any combination). Returns `200` if the token belongs to a paired computer, `401` if not.

```json
{
  "protocol": 4,
  "streaming": false,
  "busy": false,
  "localOnly": true,
  "phoneId": "3f9c…",
  "phoneName": "Pixel 8 Pro",
  "clock_boot_ns": 812345678901234,
  "clock_mono_ns": 812345012345678
}
```

`clock_boot_ns` (`SystemClock.elapsedRealtimeNanos()`) and `clock_mono_ns` (`System.nanoTime()`) are the phone's two clocks, read right before the answer is written. With the round trip time, the desktop can turn the capture times in the H.264 stream (see [Capture time](#capture-time-in-h264)) into its own clock.

`streaming` is a live stream, `busy` is a start in flight (camera opening, session configuring). `localOnly` mirrors the app's **Local only - USB** setting, to let the desktop name that mismatch instead of timing out against an address nothing is listening on. `streamingFor` is the name of another paired computer that stream or start belongs to (see [One computer per stream](#one-computer-per-stream)); it's left out when the stream is the asking computer's, or no computer's.

## Presence

Both apps listen on UDP port 7483 while their connection endpoint is alive. The desktop's endpoint is alive until shutdown and the phone's only while an activity, streaming or **Wait for my computer** owns `SessionEndpoint`. **Local only** disables network presence. Android can suspend networking in Doze or close the process; network and foreground events restart outgoing probes when possible.

Authenticated HTTPS requests include `X-Telescope-Version` and `X-Telescope-Addresses` (a comma-separated bounded list of IP literals), including over USB. The phone stores the version and addresses against the authenticated computer. No contact leaves the version unknown. Apps of different versions on the same protocol work together and both say that the versions differ. Presence still reaches apps on another protocol, which is how that notice shows there too.

A datagram contains eight ASCII lines, joined by `\n` with no trailing newline:

```text
TP1
q
sender_id
recipient_id
0123456789abcdef0123456789abcdef
1.2.3
192.168.1.42,100.90.12.34
<64 lowercase hexadecimal MAC characters>
```

`q` is a request and `a` is its answer. The challenge is 16 random bytes as 32 lowercase hexadecimal characters. Derive the key with HMAC-SHA256 keyed by the pairing token over `telescope-presence-key-v1`; the final line is HMAC-SHA256 keyed by that derived key over the first seven joined lines. The token itself is never sent over UDP. Both identities, the protocol, message type, challenge, version and addresses are authenticated. Packets are at most 512 bytes, identities at most 64 characters and address lists at most four IP literals. MAC comparison is constant time.

A request gets a rate-limited answer to its source address and port. Accept a new address only after that peer answers a fresh outstanding challenge; reject replayed requests and expired or unmatched answers. An authenticated exchange supplies an address hint for the existing pinned-TLS hello/ping check. It never starts the camera or claims stream ownership. It proves neither media delivery nor camera state. The HTTPS checks remain as fallback where UDP is blocked. mDNS remains an address hint too.

Use `rust/tools/fake_phone.py --block-presence` for a phone that drops all UDP presence. Scripted tests can set `phone.presence_blocked`, call `phone.drop()` / `phone.back()`, or change `phone.version`; presence does not alter `phone.streaming`. `python3 -m unittest discover -s rust/tools -p test_fake_presence.py` checks the fake peer's authentication, replay rejection, return challenge and UDP-only blocking. The fake phone also answers [`/v1/still`](#photos-v1still) for plain JPEG photos: bursts, the timer, one photo at a time, forget, and the refusals a plain lens gives for everything else (`test_fake_still.py`).

## `POST /v1/session`

Also on 7480. JSON body `{"action": "start"}` or `{"action": "stop"}`; same auth and the same `{"ok": true}` / `{"ok": false, "error": "..."}` responses as `/v1/control`. This is what makes the desktop's Start button sufficient.

| `action` | effect |
|---|---|
| `start` | Start the camera service, reproducing the camera/resolution/OIS selection last used on the phone. Optional `width` and `height` (both or neither) and `fps` open it at that size and rate instead, so a size that just failed isn't what opens again; the size is fitted to the lens like a `resolution` control. `camera: "off"` starts with the camera off, just the mic, until a `camera_on` control. `overdrive: "1"` opens it with [Overdrive](#overdrive) on. Optional `codec` (`h264` or `mjpeg`) is the one the desktop is about to read: the phone opens its camera with it, so the video request that follows finds it already set and doesn't reopen the camera for it. A phone that asks for `h264` without an encoder, or whose encoder fails, falls back to MJPEG. `{"ok": true}` if a stream is already running. |
| `stop` | Stop the camera service. Answered once the stream has ended or after 1.5 s, whichever comes first. `{"ok": true}` if nothing was running. |

Refusal reasons, all reported with HTTP `200` and `"ok": false` (the request was fine, the camera wouldn't open): `no_camera_permission`, `busy` (a start is already in flight), `start_refused` (Android declined the foreground-service start, or the camera for it because the app isn't on screen), `notifications_off` (the app is in the background with notifications turned off and nothing would show the camera is on), `busy_other` (the stream belongs to another paired computer, named in `computer`: `{"ok": false, "error": "busy_other", "computer": "desk"}`). A `stop` from a computer the stream doesn't belong to is refused with `busy_other` too and the stream continues.

### One computer per stream

A stream belongs to the paired computer whose `start` opened it, or, for one started on the phone, to the first computer that sends `start` or opens `/v1/video` or `/v1/video.h264` on it. While it runs, another computer's `start` and `stop` get `busy_other`, its `/v1/ping` carries `streamingFor` and its video request doesn't switch the codec (it gets the stream as it is). The desktop shows "The phone is streaming to <name>" instead of joining in. The owner itself can always reconnect, after a network blip or a restart, since it's matched by its pairing rather than its connection. Ownership ends with the stream. An owner that stops polling lets the idle watchdog stop it as before (60 s) and an owner that's unpaired on the phone no longer counts. `/v1/state`, `/v1/control` and `/v1/audio` aren't checked and an older desktop that joins a running stream still works as it did.

A start is only accepted while `SessionServer` is bound at all, i.e. the app's main screen is up, the camera service is already running, or **Wait for my computer** is on. With that setting off (the default), this can't open the camera on a phone that is both backgrounded and idle. With it on, `WaitingService` holds the port from the foreground and a start from the desktop runs the camera under that service even while the app is in the background. It can still return `start_refused` if Android declines it.

The desktop polls `/v1/ping` after a start until `streaming` goes true (12s budget), because the service answers as soon as the start is accepted, well before the capture session is configured.

## `POST /v1/unpair`

Also on 7480 with the body `{}`. Removes the computer whose token made the request and only that one (a computer can't unpair others). The desktop calls it when you remove a phone, to make the phone stop accepting a computer that has forgotten it. Answers `{"ok": true}` or `401` for an unknown token.

## Pairing over the network: `/v1/pair/*`

A saved phone that's announcing itself is pinged with its token every 10 seconds or so. One that no longer knows the token is listed there again, and only Add pairs it.

Pressing Add on a phone under **Found on your network** pairs it without the QR code. The phone is found by its `_telescope._tcp` announcement. It carries the phone's name and its `phoneId` in the TXT `id`. All the steps are `POST`s on port 7480 with a JSON body and no token. Like everything else there they get `403` off USB in Local only. They also get `403` through `adb forward` and from any of the phone's own addresses, to keep an app on the phone from asking to pair with it. Over the USB accessory link they work, in Local only too (see there). Each answers `200` with `{"ok": true, ...}`, or `{"ok": false, "error": ...}` when refused. A body that doesn't make sense gets `400`.

1. The desktop calls `GET /v1/hello` taking any certificate and notes the certificate's SHA-256. The `phoneId` has to be the announced one. Every request after this is pinned to that certificate.
2. `/v1/pair/request` with `computer_id`, `computer_name`, `token_sha256` (the SHA-256 in hex of a new token, as in a QR offer), `addresses` (up to four of the desktop's IPv4 addresses, comma-separated), `proof` for a phone it has saved (see [below](#ports)) and `commit`, the SHA-256 in hex of `telescope-pair-commit-v1\n<nonce>` for 16 random bytes of the desktop's in 32 hex digits. The phone answers `{"ok": true, "session": ..., "nonce": <its own 32 hex digits>}`. A refusal is `"error": "unavailable"` for each of these: the app isn't in front, another request is showing or the phone is pausing all senders. A sender that has to wait gets `"wait"` with `"seconds"` instead.
3. `/v1/pair/reveal` with `session` and the desktop's `nonce`. The phone checks it against `commit`. A mismatch ends the request. A match brings up Accept and Decline with the code.
4. `/v1/pair/confirm` with `session` and `token` is the desktop's **Codes match**. The phone checks the token against `token_sha256`. A mismatch ends the request.
5. `/v1/pair/wait` with `session` is held open for up to 15 s. Its `"state"` is one of `pending`, `accepted`, `declined`, `expired`, `cancelled`, `failed` or `unknown`. `/v1/pair/cancel` with `session` takes the request back (the desktop's Cancel).

The code is the first 8 bytes of SHA-256 over `telescope-pair-code-v1\n<certificate SHA-256>\n<phoneId>\n<computer_id>\n<token_sha256>\n<desktop nonce>\n<phone nonce>`, read as a big-endian number, modulo 1 000 000, as six digits. Both apps show it as `123 456`. Neither nonce can be chosen after the other side's is known. The desktop's certificate is part of it too. A machine in the middle has to show the desktop a certificate of its own. Its two connections then show the same code only by a one in a million chance.

Pairing needs both confirmations: Accept on the phone and Codes match on the desktop, in either order. Each side relies on the person comparing the code it shows. The phone can't tell whether anyone clicked Codes match: `/v1/pair/confirm` only brings the token. The token only leaves the desktop with Codes match. The phone stores the computer with that token (and the address the request came from, ahead of the listed ones) once it has both, before `wait` returns `accepted`. The desktop then saves the phone with the certificate it pinned in step 1 and the address it used. An `accepted` before Codes match was clicked counts as a failure, with no phone saved. No way of pairing replaces a saved phone with the same `phoneId` and another certificate. Changing that takes Remove and pairing again. A reinstalled or restored phone isn't affected, since it has a new id and a new certificate. The app also takes a new id when it has to make a new certificate.

A request is let in only while the phone's main screen is in front, one at a time. Leaving the main screen cancels the request at once. Reveal, Accept and confirm each check that the screen is still in front and the request hasn't run out. Accept only counts once the prompt has been on screen for 0.75 s. A request has 5 s to reveal and 60 s to be answered. One that ends without pairing makes that sender (by its address) wait 10 s, or 2 minutes after three in a row. The list of senders is capped at 64. Past that, senders whose wait is over are forgotten first. All senders wait 2 minutes only after three prompts in a row that the person declined, or that ran out while on screen. A request cancelled, failed or left before then counts against its sender only. Ten quiet minutes or a pairing start the counts again. The `/v1/pair/*` steps have their own connections (4 at once, 2 per address) apart from those of paired computers. A step past that gets `503`. `net_pair.rs` and `PairRequests.kt` share a test vector for the code.

## QR pairing payload

Generated by the desktop (`rust/crates/link/src/pairing.rs`), rendered as the QR code, and pushed verbatim (base64-encoded) over `adb` for USB pairing. Both sides speak version `5` only; a mismatch is reported as "update both apps" rather than "invalid code", since desktop and APK ship together.

```json
{
  "version": 5,
  "port": 7479,
  "candidates": [
    { "ip": "192.168.1.42",  "interface": "Wi-Fi",      "kind": "lan" },
    { "ip": "100.90.12.34",  "interface": "tailscale0", "kind": "tailscale" }
  ],
  "nonce": "...",
  "token": "...",
  "computer_id": "8d1e…",
  "computer_name": "desk"
}
```

`kind` is one of `lan`, `tailscale` or `other`. Candidates are ordered best-first. The phone rejects the payload outright if any candidate carries a malformed IPv4 literal or an unrecognised `kind`, if the list is empty, or if the port/nonce/token are unusable. `interface` is the desktop-side adapter name, carried for diagnostics. The copy pushed over adb puts `127.0.0.1`, kind `other`, first for the `adb reverse` tunnel and includes real adapter candidates for later network presence. The phone stores the desktop candidates and the successful address, excluding loopback. Existing pairings learn these addresses on their next authenticated HTTPS contact, including USB.

`port` is where the desktop's pairing server listens (7479 by default, any free port if that's taken).

## Ports

| Port | Use |
|---|---|
| 7479 | Pairing (desktop, only while Add a source is on its phone step) |
| 7480 | Phone session responder (`/v1/hello`, `/v1/ping`, `/v1/session`, `/v1/unpair`, `/v1/pair/*`) |
| 7481 | Browser camera page (desktop) |
| 5353 (UDP) | `<computer>.local`, while the Browser camera page is up if the computer doesn't answer for it |
| 7482 | On Air sign (desktop) |
| 7483 | Presence (UDP, both) |
| 8080 | Phone stream |

Apps from 5.0 and 5.1 used 8766 for the session port. The phone still listens there (not in dev builds, which run next to the real app) and answers only `/v1/hello`, which tells an older desktop to update. Everything else gets `426 Upgrade Required`. When nothing answers on 7480, the desktop asks `/v1/hello` on 8766 as well, and a phone that answers there with a lower protocol is shown as needing an update. An address that stays silent isn't asked twice.

`computer_id` is made once per desktop install and is what the phone files the token under. A computer that pairs again proves it's the same one with `proof`, HMAC-SHA256 keyed with the token it's saved with over `telescope-same-computer-v1\n<phone_id>\n<cert_sha256>\n<computer_id>\n<SHA-256 of the new token>`, in lowercase hex. It goes in `/v1/pair/request` or in the answer to a scanned code. With a matching proof the new token takes the old one's place, the photos waiting on the phone stay with the computer and the prompt reads "Pair with <name> again?". Without one the computer is added next to the one with that `computer_id`, and the prompt mentions the older entry. A computer has no proof after its settings were deleted or the phone was removed there while Telescope couldn't reach it. `util.rs` and `Pairing.kt` share a test vector for the proof. `computer_name` is what the phone's list shows (the desktop's host name unless renamed in the Sources tab).

The phone then `POST`s to `http://<ip>:<port>/pair/<nonce>` with `{"name": ..., "phone_id": ..., "ips": [...], "cert_sha256": ..., "proof": ...}`. `cert_sha256` is the SHA-256 of the phone's TLS certificate, which the desktop pins from then on. `proof` is HMAC-SHA256 keyed with the token over `telescope-pair-v4\n<nonce>\n<phone_id>\n<cert_sha256>`, in lowercase hex. It shows the phone read the current code without sending the token and ties the fingerprint to it. Someone watching the network can neither reuse the token nor swap in their own certificate. The pairing server takes at most 32 connections at once (4 per address) and drops any connection still sending after 15 seconds.

The desktop also notes the source address that request arrived from. That address is, by construction, one of the phone's *and* reachable from this machine over whatever path the phone found. It becomes the phone's first active address. The answer is `{"ok": true}`, with `proof` (see above) for a phone the desktop has saved already. A phone that asks again gets the same answer.

One code pairs one phone. Once a phone has paired from it, a POST from a different `phone_id` gets `409` (the same phone retrying still gets `200`).

## Browser camera

The desktop serves this page over HTTPS (`rust/crates/link/src/browser/server.rs`) on port 7481. If that's taken it uses another free port and moves back to 7481 when it's free and no device is connected. The page is up while a camera is picked, waited for or streaming. After a camera's link has been used or copied it's up for as long as Telescope runs.

Each camera has a link, `https://<desktop>:7481/#<token>`. The token is 24 random bytes in `browser_camera_links.json` next to the config (owner-only rights). Settings, presets and diagnostics don't include it. Ending a link rewrites the file; if that fails the file is deleted or emptied and Telescope shows a warning. The server doesn't start while an ended link can't be saved. Loading the page (`/`, `/app.js`) doesn't send it because it's after `#`. The QR code has the IP address. The card's Link has `<computer>.local`, or the IP address when there's no name or another device holds it. With Tailscale there's also one with the Tailscale name.

IP addresses are served the certificate next to the config. Each name gets a separate certificate from `browser_camera_names/`, picked by SNI. A certificate file holds its key too, written in one step. Older pairs with a separate key file are still read. A changed IP address doesn't replace it. The address certificate is made again while the server runs when the computer gets an address it doesn't name.

`rust/crates/link/src/browser/mdns.rs` answers for `<computer>.local` while the server is up. It first checks whether the name already gets an answer before it replies on private IPv4 interfaces. It doesn't reply while another machine has the name (checked every minute). Only address records from port 5353 on one of those networks count, and goodbyes don't. Two machines asking at once are settled as in RFC 6762 section 8.2: each question lists all of the sender's addresses and the later list keeps the name.

Video and mic go over WebRTC (`rust/crates/link/src/browser/rtc.rs`, using str0m). A WebSocket on `/ws` is used for the offer and answer, the settings and the page's stats. It's also how the desktop detects the browser. The page offers two subprotocols, `telescope` and the token, and the server picks `telescope`. When the socket keeps failing the page asks `GET /ws` with `Authorization: Bearer <token>`. The token is never in an address, since browsers print those in their consoles. A wrong token gets `403` after a delay that grows with each try. A connection waiting out that delay is closed first if its place is needed. These are the close codes:

- `4000`: another connection with the same token replaced this one
- `4001`: the camera needs a virtual camera and none is free
- `4002`: **New link** or removing the camera ended the link (the page stops retrying)
- `1001`: the server is stopping

The desktop pings every 3 seconds (browsers answer those automatically) and closes a connection that's silent for 10 seconds.

Page to desktop (all text):

- `{"type": "hello", "browser": "Safari", "system": "iPhone", "model": "", "mic_error": "", "tapped": true}` on connect and when the mic changes. The first three name the device. A non-empty `mic_error` explains why there's no mic and the Microphone card shows it. `tapped` is true when somebody tapped **Start** on the page and the computer hasn't heard yet. Only that, or starting it on the computer, takes a stopped camera live again, and a page that only reconnected stays stopped
- `{"type": "offer", "sdp": "..."}`: a complete offer (every address gathered first, there's no trickle ICE) with one send-only video and one send-only audio transceiver. The page requests H.264 Constrained Baseline or Baseline with `packetization-mode=1` first (what the device's hardware encoder usually does), then VP8, the two codecs the desktop decodes. It sends a new offer after the connection fails, or remains disconnected for 5 seconds, or when a `config` brings a different `max_kbps` from the one the last answer used
- `{"type": "stats", "width": 1280, "height": 720, "fps": 30, "limit": ""}` every 2 seconds: what the browser is sending and `cpu` or `bandwidth` when the browser reports that's holding it back

Desktop to page:

- `{"type": "config", "width": 1280, "height": 720, "fps": 30, "audio": false, "max_kbps": 4147, "camera": "Telescope #2"}` once on connect and whenever something changes. `camera` (the virtual camera it streams to) is left out while there's none. `"stopped": true` is added while the camera is stopped on the computer. The page then shows that, the computer starts no stream from it and it takes no virtual camera
- `{"type": "answer", "sdp": "...", "max_kbps": 4147}` for each offer (the bitrate cap it was answered with), or `{"type": "rtc_error", "message": "..."}` when it couldn't answer

The answer has no STUN or TURN server. Only the two devices' own addresses are tried and nothing outside the local network is contacted. Its video codecs get `x-google-start-bitrate` and `x-google-max-bitrate`. Without the first Chrome starts at 300 kbps and takes about half a minute to get sharp. `max_kbps` is width × height × fps × 0.15 bits, between 1500 and 12000 kbps.

The page requests that size and rate from the camera and sets the sender's `maxBitrate`, `maxFramerate` and, for a camera that delivers more than asked, `scaleResolutionDownBy`. The mic's sender only has a track while `audio` is true (the Microphone card is on and streaming). The mic is opened raw, without echo cancellation, noise suppression or automatic gain, since the app on the computer does its own. Messages over 64 KB end the connection and binary ones are ignored.

## The USB accessory link (Linux)

On Linux the desktop can reach the phone's ports over the cable without adb. A phone that isn't streaming is switched into Android Open Accessory mode (USB 18d1:2d00 or 2d01) with the manufacturer `Telescope` and model `Telescope` (`TelescopeDev` for the dev app). The system opens the app's `AccessoryActivity`. It opens the accessory and answers the desktop. A foreground service with a quiet notification runs while the link is up, which keeps Android from freezing the app. Opening the app by hand opens an accessory that's still attached. The usual protocol then runs over loopback ports the desktop opens. Everything above works unchanged.

### Which phones are switched

Only a phone somebody paired or picked is switched. Without a click that means one that answered over adb as a paired phone, or one whose USB serial number is saved with a paired phone. The number is saved (`usb_serials` in the connection settings) when that phone answers on a USB port with its pinned certificate, over adb or this link. Remove forgets it. Saved numbers work without adb. The desktop looks at the USB ports every 2 s and links those phones when it starts and when they are plugged in. It leaves a phone alone while it shares its internet over the cable, and all of them while **Connect via** is on Wi-Fi.

**Add a source** lists the Android phones on the USB ports from their descriptors and leaves them unopened. Only the one that's picked is switched. If it isn't paired in the end, it is reset to its usual mode. A phone paired over Wi-Fi has no saved number the first time it's plugged in. The desktop then asks once whether to use the cable for it.

### Pairing over it

Picking a phone switches it with the accessory description `pairing with a computer`. The app then brings its main screen to the front, where requests are shown. With any other description it stays in the background. The desktop then takes the steps under **Pairing over the network** with the same code, commit and reveal, pinned certificate, Accept and Codes match. It saves the phone without an address.

To the phone's server this link is one more connection from its own loopback, like one from any app on the phone. So the app notes the local port of each connection it makes for the link before it connects. The server looks the port up once as it accepts the connection, and only a noted one may use `/v1/pair/*`. All requests over the link count as one sender for the waits above.

A computer that isn't paired can read `/v1/hello` over this link and send a pair request, as on the network. The other requests need the token.

### On the wire

Frames cross the two bulk pipes: `0xA5`, kind (u8), stream (u16), payload length (u32), all little endian, then the payload of up to 16384 bytes. A frame the desktop writes that ends on a packet boundary needs a zero-length packet after it. The phone's reads ask for 16 KB each time.

| Kind | Code | Direction | Payload |
|---|---|---|---|
| Ping, Pong | 1, 2 | desktop sends Ping, the phone answers Pong | 8 bytes, echoed |
| Open | 9 | desktop to phone | the phone's loopback port (u16). Only the session and stream ports are allowed |
| Data | 10 | both | bytes of the stream |
| Close | 11 | both | none. The phone also sends it for a port it couldn't connect |
| Reset | 14 | desktop to phone, first | none. Closes every stream left from an earlier link |
| Release | 15 | phone to desktop | none. The person tapped **Use USB for files** in the phone's notification: the link ends, the phone goes back to its usual mode and isn't switched again until it's unplugged |

A phone whose app died while linked gives the host no error. The desktop pings once a second and counts the phone gone after 4 s without a Pong. That closes the open connections and the next ones go over adb. The phone counts the desktop gone after 10 s without a byte and takes its side of the link down, with the cable still in. Unplugging ends the link at once.

Switching a phone, either way, re-enumerates it and drops every adb forward. The desktop does it only while no stream is starting or running over the cable. New forwards wait until it's done. It switches only if a udev rule lets this user open the accessory. A `uaccess` rule counts only for whoever is logged in at the computer itself. If the accessory still can't be opened, no phone is switched until the rules or that login change. A switch that leads to no link is undone with a USB reset, unless a stream has started on adb meanwhile. Quitting waits up to 3 s for the resets. A switch still under way is undone after the window has closed.

A phone that sent Release is left alone until it's unplugged. Picking it in **Add a source** links it again. A try starts with the phone's next adb check. A phone with a saved serial number, or linked before, is also tried while adb doesn't list it. Picking a phone in **Add a source** tries at once and waits 60 s for an answer to the phone's question. Otherwise a failed try is followed by 30 s without another, three tries at most. One that failed because the cable was out for a moment is repeated at once, with the same limit. After 8 minutes a phone that's still an accessory, or has linked before, gets another. A link that had worked for a while is retried at once. After three links in a row that ended within a minute with the phone still on the USB port, the next one is delayed by 30 s, twice as long each time after that, up to 8 minutes. A link that ended because the phone left the port, as with a loose plug, doesn't count towards those three. Eight of them in a row have the same effect. The desktop can't tell a loose plug from a phone that keeps leaving the port.
