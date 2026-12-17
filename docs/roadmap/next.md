# Next release

The next release follows 5.2.1. Ticked here means merged and not released yet. Everything ticked is in the nightly builds.

- [x] [Camera controls on the phone](#camera-controls-on-the-phone)
- [x] [A Linux install command](#a-linux-install-command)
- [ ] [Stills as raw YUV](#stills-as-raw-yuv)
- [ ] [ARM64](#arm64)
- [ ] [Doing the picture work on the GPU](#doing-the-picture-work-on-the-gpu)
- [ ] [Cameras from other apps](#cameras-from-other-apps)

## Camera controls on the phone

Preview on the phone has real camera controls: EV, ISO, shutter, white balance and focus as dials, a zoom pill with the lens stops, tap to focus and a hold-to-flip button. A change on the phone shows on the computer's Camera card and zoom within a moment, and a change on the computer moves the phone's controls to match. Both apps use one zoom scale. Auto-rotate in Transforms turns the picture upright from how the phone is held, and Hold keeps auto's last value on a lens that can't be set by hand. The computer needs this release too, or the phone greys the controls out. See [Camera controls on the phone](../features/phone-controls.md).

## A Linux install command

The README has a one-line command (`tools/install.sh`) that asks whether to install or uninstall. Install downloads the AppImage into `~/Applications` and starts it. Uninstall removes it along with its menu entry and autostart.

## Stills as raw YUV

The camera probe is out in the phone's developer settings. It writes a report of what the phone's camera supports (long exposures, burst rates, full-size YUV). The report decides whether a burst of stills could go as raw YUV rather than JPEG, with no compression and nothing to decode. That is a protocol change and gets its own design first. Nothing is built yet.

## ARM64

Not decided. Releases are x86_64 only for now. ARM Linux machines (a Raspberry Pi, Asahi on a Mac, ARM laptops) can't run Telescope. Windows on ARM laptops run x64 programs through Windows' own emulation. The x64 build should work there, untested. The virtual camera is unlikely to work there because the Windows 11 camera runs in a native ARM64 system service that can't load the x64 DLL.

The first step is done. A separate workflow (`rust-arm64.yml`) builds the workspace and runs the tests on GitHub's free ARM64 runners for Linux and Windows 11. It runs after merges to master that touch `rust/` and by hand, not on pull requests, and it isn't a required check. A red run doesn't hold up a merge. Both build and nearly everything passes (7448 of 7452 tests on Linux and 7261 of 7262 on Windows). Most of the desktop works on ARM.

What's left:
- Linux needs FFmpeg 8 (the code doesn't build against 6.1) and Ubuntu 24.04 doesn't have it. The ARM Linux job runs in a 26.04 container for that reason.
- On Windows the FFmpeg for the tests is BtbN's ARM64 build (GyanD's is x64 only). The packages would need an ARM64 build from `build_ffmpeg.sh` first.
- The Windows camera DLL and the vision pack's libraries still need ARM64 builds. Nothing has been tried there. The people features are off without the pack.
- No release has an ARM build yet and nothing has run on a real ARM machine. The picture, capture and the virtual camera on Linux are untested.
- Four Linux tests fail only because the job runs as root, which can read files the tests make unreadable. One Windows pacing test failed once and passed in the next run. It depends on timing on the slower runner.

## Doing the picture work on the GPU

The heavy steps already run on the graphics card (Background's blur and Picture mode, Spout conversion, Cinema's tints in the preview, the view's crop) and on Linux VA-API pictures reach them without a copy through memory. What's left is the steps still written for the CPU that change the picture partway through, like Chroma key, Privacy blur, the combined picture, the Fun pack, Name tag and the wait screen. Each one brings the frame down and makes the next shader send it up again. Turning the heaviest of them into shaders, or into steps that can run either way, would leave one copy up and one down, which is all the virtual camera needs. On Windows a decoded picture comes down to memory first unless the steps run on DX12 (see [Windows decoding](future.md#windows-decoding-without-a-copy-through-memory)).

The card isn't always the faster place though. 5.0.2 and 5.0.3 moved mirroring, flipping, zoom and stretch back to the CPU, since they're cheap there and a card busy with a game or OBS held up every frame. A step is only worth moving to the card when it's heavy enough to make up for that.

The view's crop (a zoom or Auto framing) now runs either way, since at 4K it cost the CPU about 40% of a core. Flips, turns, the stretch and Lens correction stay on the CPU. Right now the balancer picks the card or the CPU for every such step in a frame at once (colour grading is the other one). With the card picked, a lone crop or grade sends the frame up only for itself, which was still cheaper than the CPU for the crop at 1080p and 4K.

Measure first with the transfer counter (`crates/media/src/transfers.rs`). Run a heavy stack on a weak laptop and see where the time goes before moving anything. Laptops whose GPU shares memory with the CPU copy almost for free and they're also the ones whose CPU struggles first. Medium. Sharing one working frame and doing effects on the YUV planes were measured and dropped, see [dropped.md](dropped.md).

## Cameras from other apps

Not decided. An iPhone only works through Browser camera now, which has no lens choice or camera controls and needs the page open with the screen on. Several free iPhone camera apps already stream H.264 to a computer over USB or Wi-Fi. The idea is for Telescope to take those streams as a source, so the picture goes through the same effects and virtual camera as a phone's, without Telescope needing an iPhone app of its own. It would be a general source for any camera that sends a stream, so an IP camera could use it later.

The first step is research and one small prototype. Compare what the apps send (framing, pairing, lens and exposure controls, licences, what's free), pick one and feed its H.264 straight into the existing decoder, with no virtual camera in between. The source would sit next to the webcam ones (`rust/crates/shell/src/sources.rs`, `rust/crates/outputs/src/webcam_capture`). Controls a stream doesn't offer are hidden, not faked. It stays H.264 only, since H.265 is in [dropped.md](dropped.md#h265-november-2026).

What could make it bigger:
- The bundled FFmpeg only decodes, with no demuxers or network code. SRT or RTSP would need those added to the package
- USB on an iPhone needs usbmuxd on Linux and Apple's device driver on Windows, which may be awkward to ship
- A stream is untrusted input, so packet sizes and framing need bounds and a listener shouldn't be open without a reason

Large. If it works, it's iPhone support through those apps, not an iPhone app from Telescope. Nothing about lenses, audio or frame rates gets claimed before it's been seen working on a real iPhone.

The same source could take an Android phone through scrcpy's camera mode, with no Telescope app on the phone. That would be optional next to the app, which stays the main route. Some phones don't let scrcpy open every lens and the app can, and scrcpy needs Android 12 or later with USB debugging on. Medium once the source above exists.
