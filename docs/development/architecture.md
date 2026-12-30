<!-- covers: rust/Cargo.toml android/app/src/main/AndroidManifest.xml rust/crates/*/src/lib.rs rust/windows/virtualcamera rust/crates/core/src/config.rs rust/crates/link/src/feeds.rs rust/crates/link/src/net.rs rust/crates/link/src/plugin.rs rust/crates/media/src/mjpeg.rs rust/crates/outputs/src/v4l2.rs rust/crates/outputs/src/wincam.rs rust/crates/shell/src/window.rs rust/crates/shell/src/worker.rs rust/crates/ui-kit/ui/theme.slint; checked: 68d0870fd -->
# Architecture

How Telescope fits together, for contributors. The wire format is in [protocol.md](protocol.md) and the desktop's crates and plugin rules in [rust/ARCHITECTURE.md](../../rust/ARCHITECTURE.md).

## Overview

```
Android phone  (Telescope app, HTTPS on port 8080, session responder on 7480)
      |
      |  USB:   adb forward tcp:0 tcp:8080 (adb picks the local port)
      |  Wi-Fi: HTTPS, certificate pinned at pairing, address from mDNS or stored
      v
Desktop  (Rust, Slint)
      |
      |-- StreamWorker       reads MJPEG, H.264 or H.264 over UDP,
      |                      runs every frame through the plugin pipeline,
      |                      letterboxes to the canvas, writes to the virtual camera
      +-- plugins            one per card (connection, camera control, transforms, ...)
```

The desktop lists its open adb forwards and reverses in `adb-forwards/` in the settings folder, one locked file for each running copy (`core/src/forwards.rs`). Quitting and SIGTERM remove them. A killed copy's are removed at the next start, as far as adb still lists them unchanged.

A photo on its way into a folder is a hidden `.telescope-...part` file until it's whole (`core/src/photo_file.rs`). `photo-folders.json` in the settings folder lists where photos went, and every start removes such files there once nothing has touched them for an hour.

- **Linux:** two `v4l2loopback` devices (`/dev/video10` and `/dev/video11`). Telescope writes to `video11` and leaves `video10` free for other software like OBS. Each further camera gets a device of its own, added when it's needed. Each camera is also a PipeWire video source (`outputs/src/pipewire_camera.rs`) for apps that look for cameras there, such as Firefox on Fedora. It goes away while WirePlumber lists the device itself, which keeps the camera listed once. Frames are BT.601, which browsers assume. OBS reads every camera as BT.709. While it's the only app reading, the frames are BT.709 (`v4l2::ObsWatch`). The choice is made again for every frame. A picture the card laid out for the camera goes through the same step
- **Windows 11:** Telescope's own camera, a Media Foundation media source (`rust/windows/virtualcamera/`) that every app can see. See [The Windows 11 camera](#the-windows-11-camera) below
- **Windows 10:** a standalone DirectShow filter (UnityCapture), no OBS needed. Windows 11 falls back to it when its own camera can't be installed

## Repository layout

| Folder | What's in it |
|---|---|
| `android/` | The phone app (Kotlin, Camera2). Gradle project, sources in `app/src/main/kotlin/com/telescope/` |
| `rust/` | The desktop app (Rust, Slint). `app/` is the program (`telescope-rs`), `crates/` has one crate per area, `locale/` the translations, `fixtures/` test files shared by the crates, `tools/` packaging and dev scripts and `windows/` the Windows cameras |
| `docs/` | The contributor docs, with `docs/README.md` as the index. The other pages there send old links on to the website |
| `installer/` | The Windows setup (Inno Setup) |
| `site/` | The website's templates, styles, scripts and pictures, published to GitHub Pages. [Website](website.md) covers previewing it |
| `site-docs/` | The website's pages in Markdown, including every guide and reference page for users |
| `.github/` | Workflows, issue and PR templates, release notes |
| `VERSION` | The version both apps ship as |

## Where to change what

Desktop paths are under `rust/crates/` and phone files under `android/app/src/main/`. [rust/ARCHITECTURE.md](../../rust/ARCHITECTURE.md) lists what each crate holds.

| To change | Start in |
|---|---|
| A desktop card or its settings | Its plugin: `shell/src/plugins/` for the Camera and Preview cards, `effects/` for the picture cards, `setup/`, `audio/`, `outputs/`, `link/` and `system/` for theirs, each with its `.slint` file in `ui/`. Read the rules in [rust/ARCHITECTURE.md](../../rust/ARCHITECTURE.md) first |
| The main window or the Settings window | `shell/src/window.rs`, `doc.rs`, `settings.rs` |
| Colours and styling | `ui-kit/ui/theme.slint`. Shared controls are in `ui-kit/ui/widgets/` |
| Pairing and reaching the phone | `link/src/plugin.rs` (Connection), `pairing.rs`, `phones.rs` (`RouteResolver`) |
| Receiving and decoding video | `link/src/feeds.rs`, `core/src/h264.rs`, `media/src/mjpeg.rs`, `h264.rs`, `reader.rs`, and `shell/src/worker.rs` for the stream worker |
| LensLink Camera (an iPhone as the source) | `streams/src/lenslink/` |
| Cameras with [the camera API](camera-api.md) | `streams/src/network/camera_api.rs` checks what a camera says and `camera.rs` talks to it |
| Moblin (an iPhone as the source) | `streams/src/mobcam/`, where `sound.rs` keeps its sound in time with the picture and `fake_phone.rs` is a stand-in sender for the tests |
| An iPhone's USB cable (LensLink and Moblin) | `streams/src/usbmux/`, and `cable.rs` for what the two plugins share |
| The virtual camera | `outputs/src/v4l2.rs`, `pipewire_camera.rs` and `linux_setup.rs` on Linux, `mf.rs`, `wincam.rs` and `wininstall.rs` on Windows. The Windows 11 camera's DLL is `rust/windows/virtualcamera/` |
| Cameras that behave differently (webcams and DSLRs) | `outputs/src/webcam_capture/quirks.rs`, one table the rest of the code asks by kind of quirk and never by model. Add a camera by its name as `gphoto2 --auto-detect` lists it, with a note of where you saw it, only once confirmed on the real camera. A new kind of quirk is a new variant with a test against the fake camera |
| The microphone | `audio/src/` (`worker.rs`, `denoise.rs`, `virtual_mic.rs`, `plugin.rs`) |
| Saved settings | `core/src/config.rs` |
| Desktop wording | The `tr()` call in the code, then `python tools/i18n.py extract` in `rust/`. See [translating.md](translating.md) |
| Messages between the apps | `kotlin/com/telescope/Protocol.kt` and `link/src/phone_client.rs`, written up in [protocol.md](protocol.md) |
| The phone's camera and encoding | `CameraSessionController.kt`, `CameraStreamService.kt`, `H264Encoder.kt`, `MjpegServer.kt` |
| Phone pairing and TLS | `Pairing.kt`, `PairedComputers.kt`, `TlsIdentity.kt` |
| The phone's screen and Get set up | `MainActivity.kt`, `SetupSteps.kt`, `res/layout/activity_main.xml` |
| Phone wording | `res/values/strings.xml` |
| The Windows installer | `installer/` |

Desktop tests sit next to the code in each crate, with the ones that need several crates together in `rust/app/tests/`. Phone unit tests are in `android/app/src/test/`.

## The Windows 11 camera

Windows 11 added `MFCreateVirtualCamera`, which registers a camera backed by a media source DLL. Windows' Frame Server service loads that DLL and shares the camera with every app, Media Foundation and DirectShow ones alike, which UnityCapture's DirectShow filter can't do. Telescope's DLL is in `rust/windows/virtualcamera/` (C++, built with CMake and MSVC, its structure following Microsoft's VirtualCamera sample).

- **Registering:** `regsvr32 /n /i:<count> TelescopeCamera.dll` as admin registers one COM class per camera slot (`MF_CLSIDS` in `crates/outputs/src/wincam.rs`) and calls `MFCreateVirtualCamera` for each. The cameras last across restarts and are there for every account. If Windows refuses one (Frame Server switched off, for example) the DLL removes them all again and Telescope sets up UnityCapture instead. `regsvr32 /u` removes them. Camera access switched off for the whole computer is a different case. Adding a camera fails but still makes it and Windows won't remove any camera. The DLL then leaves the COM class of each camera it couldn't remove registered, to avoid leaving any camera without its media source. regsvr32 fails as well. The app prompts you to turn camera access on rather than adding UnityCapture on top. The uninstaller leaves `VirtualCamera` in place and offers to try again. `wininstall.rs` does it from the first-run checklist or Settings with the same Program Files checks as UnityCapture. The uninstaller unregisters it
- **Frames:** Frame Server runs as Local Service in session 0 where the DLL can't see into the signed-in user's session. When an app starts reading a camera the DLL creates the shared memory `Global\TelescopeCamera<slot>` (a normal account can open a Global name but not create one) and writes the size and frame rate the app picked into its header. Telescope's `MfCamera` (`mf.rs`) opens it, fits each frame to that size, converts it to NV12 and writes it after the header. A frame counter that's odd while a write is under way lets the DLL skip a half-written frame. The header layout is in `shared_frame.h`
- **Colours:** frames are BT.709 (`outputs/src/bt709.rs`), and the camera's media types are tagged with it. OBS, Chrome and Windows take an untagged camera for BT.709 too. Firefox takes every camera for BT.601
- **Pacing:** while Telescope is sending, the DLL hands each one to the app as soon as it lands in the shared memory, no sooner than three quarters of a frame after the last. Telescope sets the event `Global\TelescopeCameraFrame<slot>` after each frame it writes and the DLL sleeps on it. A frame that arrives without its signal (an older Telescope never sends one) switches the DLL back to looking every millisecond until a signal shows up again. Waiting for a clock of its own instead left a frame half a frame old on average. If no new frame comes within one and a half frames, or Telescope isn't sending, the last picture repeats at the app's frame rate
- **In use:** that shared memory only exists while an app reads the camera and the DLL bumps a heartbeat for every frame it hands over. `CameraWatch` (`watch.rs`) reads both to feed `camera_watched` on the bus, which Automatic streaming, the wait screen and the idle pause of the frame steps use
- **Without Telescope:** the camera remains listed and shows the default wait screen until frames arrive and again once no frame has come for 3 seconds. `telescope-rs camera-wait-screen` renders it (`wait_screen.rs`) and `rust/tools/build_windows.ps1` builds it into the DLL as the lens in NV12 and the name as a mask, which `wait_screen.cpp` resizes for the size an app picks. It has no "Waiting for camera" line, as the camera can't know the user's language
- **Sizes:** the DLL offers NV12 at 1080p (30 and 60 fps), 720p (30 and 60), 4K, 1440p, 540p, 480p, 360p and portrait 1080x1920 and 720x1280. Windows adds YUY2 versions of those for DirectShow apps

## The phone app

On first launch the top card is **Connect to your computer** with one button, **Scan the code**. It asks for the camera (and Local network on Android 17 and newer while **Local only** is off) and opens the scanner. Once a computer is paired, or one of those was refused, **Get set up** lists what is left: camera access, notifications and the battery exemption, each with its reason and an Allow button (plus Microphone once a desktop asks for it). A phone that paired without scanning is asked for the camera right after.

### Servers

A foreground service (type `camera`, plus `microphone` once allowed) owns a Camera2 session and an HTTPS server on port 8080. All of it needs the bearer token issued at pairing. The endpoints (`/v1/video`, `/v1/video.h264`, `/v1/video.udp`, `/v1/audio`, `/v1/audio.udp`, `/v1/sensors`, `/v1/still`, `/v1/state`, `/v1/changes` and `/v1/control`) are in [protocol.md](protocol.md).

A second responder, `SessionServer` on port 7480, runs independently so the desktop can reach the phone while it is idle. It answers `/v1/hello`, `/v1/ping`, `/v1/session` (start or stop the camera) and `/v1/unpair`. That's why the desktop's Start button is the only one that has to be pressed and why a stream can be stopped and restarted from the desktop after the phone's screen went dark.

`SessionServer` remains up while any of four owners holds it (refcounted in `SessionEndpoint`): `MainActivity` is on screen, `CameraStreamService` is running, `WaitingService` is running because **Wait for my computer** is on, or a stream stopped less than 6 seconds ago. With **Wait for my computer** off (the default) a backgrounded idle app can't be told to open the camera, which is also what makes the start legal, as Android 12 and newer blocks starting a camera foreground service from the background. `WaitingService` is the opt-in exception. It owns the port, opens neither camera nor mic and starts `CameraStreamService` as a plain service running under it.

`CameraStreamService` stops itself after 60 seconds with no authorised request and no viewer, to avoid a crashed desktop leaving the camera running. While streaming, Preview lets the phone operator adjust exposure, white balance, focus, zoom and lens locally through `PhoneControls`; each control group carries a revision and origin, and the desktop keeps a `/v1/changes` long poll open (alongside the 15-second `/v1/state` poll) to adopt phone edits live without overwriting saved desktop settings.

The app also enumerates the **physical sub-cameras** of logical multi-camera groups (`CameraCharacteristics.physicalCameraIds`, API 28+), since many phones hide their wide, main and telephoto sensors behind one logical back camera.

### Pairing and TLS

- Both servers speak TLS with a self-signed P-256 certificate made on first run and stored in no-backup storage. A restored or reinstalled phone gets a new one and pairs again. Each server lets at most 4 connections per address (32 in total) sit sending a request. A request has 5 seconds to arrive
- Each paired computer has its own token. Pairing again from the same computer replaces only that token, once the computer has proved it with the old one. Pairing another computer doesn't disturb a running stream
- **QR:** the code contains a list of desktop address candidates ([protocol](protocol.md#qr-pairing-payload)). LAN candidates are tried first over the phone's actual Wi-Fi network (`Network.openConnection()`, to stop a VPN owning the default route swallowing them), then all of them again over the default network. Attempts are capped at 2 seconds each and 12 in total. A dialog lists every address and how it failed if no address answers. The pairing POST is plain HTTP (`usesCleartextTraffic`) but none of it is secret. The logic that doesn't need Android is in `Pairing.kt` and unit tested
- **USB:** no scan. While the Telescope app step of Add a source is open the desktop pushes the same payload with `adb shell am broadcast` to an intent gated on the `DUMP` permission, which `adb shell` holds and ordinary apps can't get. It resends every few seconds since the broadcast only lands while the app is on screen
- While port 7480 is up and **Local only** is off, the app announces `_telescope._tcp` over mDNS with its phone id so the desktop finds its current address. The announcement proves nothing since every connection still authenticates

### Copy diagnostics

Copies the app version, device info, current stream state, recent transitions and errors, what each camera supports and the last 3 streams' reports (stored in a small file). It never includes the pairing token, a URL or raw config.

Tapping the version line five times in phone Settings reveals a developer **Camera probe** action beside **Copy diagnostics**. It opens a standalone screen that measures Camera2 limits, output frame durations, repeating long-exposure behaviour, full-size burst rates, vendor keys, processing modes and session combinations across every lens (main lens first, about 10 to 15 minutes on a stand). It shares an exclusive camera owner (`CameraOwnership`) with stream startup, refuses or stops if the phone gets hot, and persists only its cached report (`camera2_probe.txt`) for manual copying.

### Permissions

| Permission | Reason |
|---|---|
| `CAMERA` | Open the Camera2 device |
| `FOREGROUND_SERVICE`, `FOREGROUND_SERVICE_CAMERA` | The streaming service (camera type is required on Android 14+), including **Wait for my computer** |
| `RECORD_AUDIO`, `FOREGROUND_SERVICE_MICROPHONE` | The desktop's microphone option, asked for only after a desktop wants it |
| `INTERNET` | The HTTP servers |
| `WAKE_LOCK` | Keep the CPU active with the screen off |
| `POST_NOTIFICATIONS` | The persistent streaming notification |
| `ACCESS_NETWORK_STATE` | Show the device IP in the UI |
| `ACCESS_LOCAL_NETWORK` | Android 17 and newer block Wi-Fi traffic to the computer without it. USB doesn't need it |
| `POST_PROMOTED_NOTIFICATIONS` | Ask Android to show the streaming notification as a live one |
| `HIDE_OVERLAY_WINDOWS` | Hide other apps' overlays over a pair request, so nothing covers its code while Accept is tapped |
| `REQUEST_IGNORE_BATTERY_OPTIMIZATIONS` | The Battery step of Get set up |
| `REQUEST_INSTALL_PACKAGES` | Installing its own updates |

## The desktop app

### Stack

| Part | Library |
|---|---|
| UI | Slint, with the cards interpreted at start-up and the result saved for the next one |
| MJPEG decode | zune-jpeg, in `media/src/mjpeg.rs` |
| H.264 and H.265 decode | FFmpeg's libavcodec (VA-API on Linux, D3D11VA on Windows). Without it only MJPEG is offered |
| RTSP, SRT and RTMP streams | FFmpeg's libavformat with libsrt built in, in `media/src/netfeed.rs`. RTMP senders connect to `media/src/rtmp.rs`, which passes them on to FFmpeg and limits the memory a stream may take. Their sound (AAC, Opus or G.711) becomes 48 kHz mono in `media/src/sound.rs` and `netfeed.rs` keeps it in time with the picture. Without FFmpeg the Network stream source can't open |
| Streams over HTTP and HTTPS | `streams/src/network/http.rs` tells what an address holds from its first bytes. `client.rs` does every request (ureq, login, redirects), over connections of its own (`connection.rs`) because shutting a socket down ends no waiting read on Windows. `lookup.rs` stops a stream from the internet leading into the home network. MJPEG goes through `multipart.rs` to the same decoder as the phone's. `hls.rs` and `playlist.rs` follow an HLS playlist's live end. FFmpeg only gets the downloaded bytes (`Media::open_byte_stream`) and `media/src/netfeed/paced.rs` plays HLS at its own speed |
| Frame steps and the preview | wgpu |
| Virtual camera | v4l2loopback on Linux, the Windows 11 camera's shared memory and UnityCapture on Windows |
| Browser camera | str0m (WebRTC) |
| QR code | qrcode |
| Finding phones | mdns-sd, if-addrs (network adapters) |
| Plugins people add | Lua 5.4 through mlua |
| Virtual mic | `pactl` on Linux, cpal into VB-Cable on Windows |

### How it works

- **Plugins.** The window is a thin host. Each part with a card is a `Plugin`. Plugins never call each other. They use the event bus and the host. The rules are in [rust/ARCHITECTURE.md](../../rust/ARCHITECTURE.md)
- **Layout.** A plugin names a column (left, right or center) and the window picks where it lands. Wide windows get three columns, below about 1300 px the left and right columns merge and below about 900 px all of it stacks
- **Frame pipeline.** Each frame runs through every plugin's frame step, in the order of the stages, on the stream's own thread, each on the graphics card or the processor as the step needs. The last step letterboxes it to the canvas. When the picture is still on the graphics card it's letterboxed there and only the canvas's size is read back. A plugin hands out a new step when its settings change. Every stream (shown or not) runs the settings it had when the step was made
- **Several streams.** Each streaming source has its own session and `StreamWorker`, feeding one of up to four virtual cameras. A fifth to ninth stream has no virtual camera. One is focused (the cards show it). `Sessions` holds the bookkeeping and the stream flow does the starting, stopping and focus changes
- **Work off the frame path.** Cinema tools draw on the preview's smaller copy and work out their scopes on their own thread about 12 times a second. The QR code reader looks at a smaller copy about three times a second
- **Spout.** Senders share 8-bit pictures in any byte order. On Windows the graphics card converts them unless it's busy or the conversion fails, and on a laptop with two cards Telescope uses the one the sender draws on
- **3D.** Pictures are paired by capture time, and without one the Timing slider delays one eye. Red/cyan uses the Dubois matrices. Size starts from the ratio of the two lenses' fields of view. Match gives both phones the same manual shutter, adjusts the right one's ISO until the middles are about 3% apart and then fits a colour curve for the right eye
- **Canvas.** The virtual camera size is independent of the phone's resolution and set at stream start. Changing it restarts the stream (and reloads v4l2loopback on Linux). FPS changes reopen the virtual camera but leave the phone connection up. Resolution changes need no restart
- **Reaching the phone.** `RouteResolver` decides on every connect and status check, from scratch each time: USB first (a `/v1/hello` request shows which phone is on the cable), then Wi-Fi addresses probed in parallel. A failed route becomes the reason shown on the Connection card
- **Reconnecting.** A dropped stream retries every second and re-resolves the route every 3 seconds, falling back to Wi-Fi when a cable is pulled. The virtual camera remains open meanwhile and every setting is resent after reconnecting
- **Control client.** One background thread posts commands to `/v1/control` in order. Queued requests for the same action collapse to the latest value, except camera switches. Failed requests retry for up to 15 seconds
- **Config.** One versioned JSON file, saved a moment after the last change on a thread of its own. The window never waits for the drive. Camera, output, transform and monitoring settings are stored per phone id, connection settings and the canvas are global. A config from the previous major version carries over its global settings and drops pairings. An unreadable config is backed up as `telescope_config.json.invalid-<timestamp>`
- **Linux root commands.** Every v4l2loopback operation is one `pkexec sh -c "..."` call so there's one password prompt. Without pkexec or an agent `sudo -n` is tried, and otherwise a command to paste is handed back. `sudo` never runs where it could wait for a password
- **Single instance.** A local lock (a Unix socket on Linux, port 47823 on Windows). A second launch raises the first window
- **Bitrate.** Auto is about 8 Mbps at 1080p30 scaled by size and fps and capped at 30 Mbps. Over Wi-Fi it goes under that while the link can't carry it. Dynamic follows the link too and goes up to about 2.5 times Auto. An encoder that fails mid-stream falls back to Heavy
- **Phone address discovery.** `pairing_addresses()` in `link/src/net.rs` lists the machine's real network adapters instead of asking the routing table, since under a VPN the default route belongs to the VPN. Containers and VM adapters are dropped, the rest are ranked LAN first then Tailscale, and the QR code contains at most 8
