<!-- covers: rust/Cargo.toml rust/app/src/dev.rs rust/crates/media/build.rs android/build.gradle android/app/build.gradle rust/tools/build_windows.ps1 rust/tools/fake_phone.py rust/tools/measure.py rust/tools/stress rust/windows/virtualcamera rust/crates/outputs/src/wincam.rs rust/crates/link/src/aoa rust/crates/link/tests/page_harness.js rust/crates/streams/tests/lenslink .github/workflows/lenslink.yml; checked: 68d0870fd -->
# Building

## Build the Android app

Needs JDK 21 and the Android SDK with `platform-tools` and `platforms;android-37.0`. Gradle downloads the build tools it needs once you have accepted the SDK licences.

```bash
cd android
echo "sdk.dir=$ANDROID_SDK_ROOT" > local.properties
./gradlew assembleDebug
# output: app/build/outputs/apk/debug/app-debug.apk
adb install app/build/outputs/apk/debug/app-debug.apk
```

This is a self-signed debug build for development.

## Run the desktop app from source

The desktop app is a Rust workspace in `rust/`. You need a recent stable Rust (from [rustup](https://rustup.rs)). On Linux it also needs FFmpeg's headers (bindgen reads them and needs `clang` too), fontconfig and a few fonts. On Debian and Ubuntu:

```bash
sudo apt-get install clang pkg-config libavcodec-dev libavformat-dev libavutil-dev libswscale-dev libswresample-dev \
  libavfilter-dev libavdevice-dev libfontconfig1-dev libxkbcommon-dev fonts-inter fonts-noto-core fonts-noto-cjk libegl1 libgl1 libdbus-1-3
```

Then from the repository root:

```bash
cd rust
cargo run -p telescope-app                      # the app (a build from source keeps its settings in a profile of its own)
cargo nextest run --workspace --locked          # the tests, run side by side as CI does (cargo install cargo-nextest)
cargo clippy --workspace --all-targets -- -D warnings   # the lints CI checks
python tools/i18n.py extract                    # after adding or changing a text, see translating.md
```

Windows needs MSVC and an FFmpeg build, see [Package the app](#package-the-app). The tests need `RUST_MIN_STACK=8388608`, since building a window this size can overflow the 2 MB a test thread gets. Add `CARGO_BUILD_WARNINGS=deny` to build the way CI does, where a compiler warning fails the check. Some tests start a real copy of the app. `a_new_copy_cleans_up_once_it_has_the_lock` fails while another copy of Telescope is running on the machine.

The tests want `node` on the path, as the page of the Browser camera is checked in Node (`rust/crates/link/tests/page_harness.js`). They skip when it's missing and fail on CI (where `CI` is set).

Most crates build the files in their `tests/` folder into one program, listed in `tests/all.rs`. A change then links that program once instead of once per file. A new test file needs a line there. To run one file, filter by its name: `cargo nextest run -p telescope-app stream_two::`.

`app/tests/plugin_removal.rs` leaves half of the optional plugins out at a time, to be quick. CI sets `TELESCOPE_FULL_SWEEPS=true`, which leaves out each one alone.

A test that needs a folder takes one from `telescope_core::testing::scratch_dir`. It is deleted when the test ends, passed or not. To look into a failure, set `TELESCOPE_KEEP_TEST_FOLDERS=1` and the folders stay in the temp folder as `telescope-test-*`.

Debug builds only have line numbers for backtraces, because full debug info filled most of the build folder. Set `CARGO_PROFILE_DEV_DEBUG=2` to see variables in a debugger. Cargo doesn't delete old build data. Run `cargo clean` in `rust/` when the folder gets too big.

Tests don't touch your phones. A test build doesn't look for `adb`. To give it one anyway, name it with `TELESCOPE_ADB`.

Linux still needs the [virtual camera setup](https://telescope.webcam/reference/linux/) for a real stream. Plugins are Lua, see [Writing a plugin](writing-plugins.md).

### macOS

macOS is a very early alpha, work in progress and untested on real hardware. There is no download. There is no virtual camera either ([what that would take](macos-virtual-camera.md)): the picture only shows in the window. There's no virtual microphone, tray icon or global shortcuts either. To build it, install FFmpeg 8 and the fonts from Homebrew:

```bash
brew install ffmpeg@8 pkgconf
brew install --cask font-inter font-noto-sans font-noto-sans-arabic
export PKG_CONFIG_PATH="$(brew --prefix ffmpeg@8)/lib/pkgconfig"
cd rust
cargo run -p telescope-app
```

USB needs `adb` on the path (`brew install android-platform-tools`). `rust/tools/check_macos.sh` type-checks the workspace for macOS from Linux, with no Mac needed. It only type-checks. The `rust-macos.yml` workflow builds, starts and tests the app on GitHub's Apple Silicon runner.

## The Windows 11 camera

The camera Telescope installs on Windows 11 is a small C++ DLL in `rust/windows/virtualcamera/` (how it works is in [Architecture](architecture.md#the-windows-11-camera)). Builds need Visual Studio 2022 or its Build Tools with the C++ workload, a Windows 11 SDK and CMake (the C++ workload ships one). The DLL has the camera's wait screen built in. Because the app draws it itself, `rust/tools/build_windows.ps1` first runs `telescope-rs camera-wait-screen` and hands the file to CMake. To build the DLL alone from `rust/` in a Developer PowerShell:

```powershell
cargo run -p telescope-app -- camera-wait-screen target\wait_screen.bin
cmake -S windows\virtualcamera -B target\camera -A x64 -DTELESCOPE_WAIT_SCREEN=target\wait_screen.bin
cmake --build target\camera --config Release
```

That writes `target\camera\Release\TelescopeCamera.dll`. **Install driver** copies it into Program Files and registers it, from the `virtualcamera\` folder next to `TelescopeDesktop.exe`.

Change the DLL in a way an installed copy has to be replaced for (anything but comments) and raise `kCameraVersion` in `camera.h` and `MF_VERSION` in `crates/outputs/src/wincam.rs` together. Settings then offers **Update** to people who have the old one.

## Try a change without touching your real install

A dev phone app and a dev desktop run next to the real ones and pair only with each other.

```bash
(cd android && ./gradlew installDev)                 # "Telescope (dev)", package com.telescope.dev
(cd rust && cargo run -p telescope-app -- dev --keep)
```

Run both from the repository root.

- The dev app has its own data, pairings and phone identity. The dev desktop stores its config and log in a profile folder in your temp dir, runs alongside the real desktop, writes no menu or sign-in entries and uses its own virtual mic ("Telescope Microphone (dev)")
- **Install over USB** installs the dev APK once `assembleDev` or `installDev` has built it
- Without `--keep` the profile is fresh on every run and you pair again each time. With it the profile remains (in `telescope-dev-profile-<user>` under your temp dir) until `telescope-rs dev --reset`
- On Linux the desktop may switch a plugged-in phone into USB accessory mode (see [the USB link](https://telescope.webcam/reference/linux/#usb-link)). With several phones on the cable, `TELESCOPE_AOA_SERIAL=<usb serial>` limits that to one of them. `TELESCOPE_ADB=/nonexistent` makes the desktop act as if there were no adb, to try a phone as if its USB debugging were off.
- `--plugin FOLDER` loads a plugin you're writing straight from its folder and restarts the dev desktop on every save. See [Writing a plugin](writing-plugins.md#checking-your-plugin)
- `--lenslink IP` adds a LensLink Camera source (an iPhone app that streams over Wi-Fi or USB) pointed at that phone, without saving it. `--lenslink` alone (or `--lenslink auto`) connects to the first phone that announces itself on the network. `--lenslink usb` uses the iPhone on a cable through usbmuxd (Linux) or Apple's device service (Windows, installed by iTunes or Apple Devices). The Microphone card takes the phone's mic while **Send phone mic to OBS** is on in LensLink. **Add a source** adds phones on the network or on a cable without the flag and keeps what you add. `USBMUXD_SOCKET_ADDRESS` (`host:port` or `UNIX:/path`) points Telescope at another usbmuxd, as with libimobiledevice
- `--mobcam` adds a Moblin source that takes the first iPhone on a USB cable that answers, without saving it. Add a source already adds plugged-in iPhones with Moblin. Both go through usbmuxd (Linux) or Apple's device service (Windows, installed by iTunes or Apple Devices), and `USBMUXD_SOCKET_ADDRESS` points them at another one. In Moblin, create a Mobcam stream and go live
- `--rtsp URL`, `--srt-listen PORT` or `--rtmp-listen PORT` (one at a time) adds a [Network stream](https://telescope.webcam/reference/sources/#network-stream) source to the source picker without saving it:
  - `--rtsp rtsp://192.168.1.20:8554/stream` pulls from a phone or camera over TCP. A user name and password go in the address (`rtsp://user:password@host/path`) and never show in the log
  - `--srt-listen 9000` listens for an app sending SRT (MPEG-TS) to that UDP port. The app has to be the caller and can't use a passphrase
  - `--rtmp-listen 1935` listens for one app publishing RTMP to that TCP port, with any application path and stream key (`rtmp://this-computer:1935/live/key`)
  - A listening port opens only while that source is streaming and closes when it stops. The sound (AAC, Opus or G.711) goes to the Microphone card. The picture can be 8-bit H.264 or H.265. Reading RTSPS isn't there yet. Windows asks to allow the firewall the first time

`rust/tools/measure.py` times the first painted window and the CPU, memory and delivered frame rate of a streaming desktop. `rust/tools/stress/` runs it beside game-like loads. `rust/tools/fake_phone.py` is a stand-in phone that serves a recorded clip, takes photos (JPEG only, the same small picture each time), and emulates grouped controls, Camera2 lock capabilities, device orientation and `/v1/changes` long polling so you can exercise phone controls and Photos without hardware. `python3 -m unittest discover -s rust/tools -p 'test_fake_*.py'` checks it, and `rust/app/tests/fake_phone_photos.rs` runs a photo from it through the desktop's own client into Stargazer's stack.

The LensLink receiver is also checked against LensLink's own test phone. `python3 rust/crates/streams/tests/lenslink/fetch.py rust/target/lenslink-upstream` downloads it at a pinned commit (its files are never kept in this repository) and `cargo test -p telescope-streams -- --ignored fake_phone` in `rust/` runs it. A daily job runs the same test against their newest main and opens an issue called "LensLink changed upstream" when their test phone or protocol document changed.

`docs/development/pretend_camera.py` is a camera with [the camera API](camera-api.md), to try a network camera with controls. Add it as a **Network stream** over **HTTP**. `python3 docs/development/pretend_camera.py --all` starts every kind it has on port 8088 and the ones after it. `--help` lists the kinds. The tests of `telescope-streams` and `rust/app/tests/camera_kinds.rs` run them too.

To try the Webcam plugin without a webcam, add a spare v4l2loopback device, feed it a test picture and start the dev desktop with `TELESCOPE_WEBCAM_LOOPBACK=1`, which lists loopback cameras. Don't use Telescope's own camera or ones named as virtual cameras (like OBS Virtual Camera on `/dev/video10`), as they are left out:

```bash
sudo v4l2loopback-ctl add -n "Test Webcam" -x 1 /dev/video20
```

```bash
ffmpeg -re -f lavfi -i testsrc2=size=1280x720:rate=30 -pix_fmt yuyv422 -f v4l2 /dev/video20
```

`-c:v mjpeg` instead of `-pix_fmt yuyv422` makes it an MJPEG camera. Stopping ffmpeg unplugs it.

`telescope mcp` (the [MCP server](https://telescope.webcam/reference/mcp/)) speaks the protocol on stdin and stdout. You can try it by hand while Telescope is running with the plugin switched on:

```bash
echo '{"jsonrpc":"2.0","id":1,"method":"tools/list"}' | telescope mcp
```

A dev desktop (`telescope-rs dev`) has its own socket. Start the command with the same `TELESCOPE_RS_PROFILE` and it talks to that one.

Some things are shared because there's only one of them:

- Only one of the phone apps can be open at a time because they use the same ports. The one you open takes the ports over within a few seconds of the other closing
- Only one desktop can stream at a time because both stream into the same virtual camera. The dev desktop leaves that camera alone while nothing streams (it shows no wait screen and doesn't watch who reads it); pass `--device /dev/videoN` to give it a camera of its own
- Settings actions that change the system (loading v4l2loopback, installing the Windows driver) affect both

## Versions

Both apps share one version, the `VERSION` file at the repo root. The build number is the commit count on `master` and only grows. It's the Android `versionCode` and what the update check compares.

A build is stable (`3.0.0`), nightly (`3.0.0-nightly.123`) or a source checkout (`3.0.0 dev`). The version shows under Updates & About in Settings and in both apps' Copy diagnostics.

## Package the app

Moved to [Packaging and CI](packaging.md#package-the-app).

### The vision pack

Moved to [Packaging and CI](packaging.md#the-vision-pack).

### The matting pack

Moved to [Packaging and CI](packaging.md#the-matting-pack).

## CI

Moved to [Packaging and CI](packaging.md#ci).

### `release.yml`

Moved to [Packaging and CI](packaging.md#releaseyml).

### The workflows for pull requests

Moved to [Packaging and CI](packaging.md#the-workflows-for-pull-requests).

### `pages.yml`

Moved to [Packaging and CI](packaging.md#pagesyml).
