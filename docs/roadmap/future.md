# Some day

Ideas worth keeping that nobody is about to work on. Move one to [next.md](next.md) once it's planned.

## Optional plugins

More ideas for plugins that start out off, for people who want more out of their webcam than a picture. Most of them need no new dependencies (FFmpeg is already there and the vision download already exists). Same rule as the Camera card. If the phone's camera exposes something, Telescope uses it.

Most of what they need underneath got built as host services along with the plugins in [4.3](4.3.md). A denoised "hold still" scan in document mode could still use the new frame stacking.

### 3D from two phones

An early version is out in [5.1.3](5.1.md#513-16-november-2026) as a Lab plugin. Two phones go out side by side or red/cyan on the Telescope camera, paired by when each frame was taken, with Fine tune sliders to line them up manually and Match for exposure and colour. What's left of the plan:

- **YouTube.** A recording from Telescope could carry the stereo metadata that makes an upload play as real 3D
- **Checking the timing.** Paper can't show time but the desktop screen can. A fast changing code on the monitor filmed by both phones shows the real offset between them, a good test of the clock sync

Small to medium for each. The plugin remains in Lab as a tech demo. Lab describes its state and it doesn't need to graduate.

### More for the MCP server

The MCP server is built (see [5.1](5.1.md#an-mcp-server)). What's left of the idea. `show` is the one to do, `frame` is a maybe:

- `show` opening the right tab and highlighting a setting, for when someone asks where something is
- `frame` sending a small frame, only when the user allows it and off by default. A middle step could blur the person out with the vision mask to let the model see the room and the light but not them. Telescope would show when a model is connected and separately when it's getting frames

## More platforms and devices

### Everything LensLink can do

[LensLink](https://github.com/MyNamesEMurray/LensLink) is the first way we point iPhone people to. Telescope only takes its picture and mic so far. Its [protocol](https://github.com/MyNamesEMurray/LensLink/blob/main/docs/PROTOCOL.md) has commands for nearly everything on the phone and reports which ones the phone supports. With those it can work like a phone with our own app.

- [ ] **The Camera card**: lens, zoom, ISO and shutter (each on auto or by hand), brightness, focus, white balance with a grey card, stabilisation, anti-flicker, flash. Saved per phone and in presets, with keyboard shortcuts and the MCP server like the rest
- [ ] **Click the picture** to set the white balance there
- [ ] **Quality**: resolution, frame rate and bitrate from the **Video** settings
- [ ] **Microphone**: choose which of the phone's mics to use
- [ ] **Start and stop** the camera from the computer with LensLink's remote start
- [ ] **On-air light** on the phone while an app uses the camera, plus the computer's name in LensLink
- [ ] **H.265**, which LensLink needs for HDR and Log

A control the phone doesn't report is hidden. The camera controls come first. They can be built against LensLink's own test phone and need a real iPhone before they leave Lab. Medium.

### macOS

A very early alpha, work in progress and untested on real hardware. It isn't supported and there's no download. The desktop builds from source ([how](../development/building.md#macos)), and the `rust-macos.yml` workflow builds, starts and tests it on GitHub's Apple Silicon runner. Decoding (in software or with VideoToolbox), the preview and the effects are in place, but nobody has tried them on a Mac with a phone.

What's left:
- Trying it on real hardware, which needs a tester with a Mac
- A virtual camera that other apps can open ([design note](../development/macos-virtual-camera.md))
- An app bundle, signing, notarisation and a release build
- A virtual microphone, the tray icon, global shortcuts and opening at sign-in
- The graphics card's load in the Stats panel

It's also a third desktop to test every release on. Big. Nothing gets promised until someone has run it on real hardware.

### ARM64

Moved out of the next release in December 2026. There were no requests for it. We also have no ARM machine to try the virtual camera on. Releases are x86_64 only for now. ARM Linux machines (a Raspberry Pi, Asahi on a Mac, ARM laptops) can't run Telescope. Windows on ARM laptops run x64 programs through Windows' own emulation. The x64 build should work there, untested. The virtual camera is unlikely to work there because the Windows 11 camera runs in a native ARM64 system service that can't load the x64 DLL.

The first step is done. A separate workflow (`rust-arm64.yml`) builds the workspace and runs the tests on GitHub's free ARM64 runners for Linux and Windows 11. It runs after merges to master that touch `rust/` and by hand, not on pull requests, and it isn't a required check. A red run doesn't hold up a merge. Both build and nearly all tests pass (7448 of 7452 tests on Linux and 7261 of 7262 on Windows). Most of the desktop works on ARM.

What's left:
- Linux needs FFmpeg 8 (the code doesn't build against 6.1) and Ubuntu 24.04 doesn't have it. The ARM Linux job runs in a 26.04 container for that reason.
- On Windows the FFmpeg for the tests is BtbN's ARM64 build (GyanD's is x64 only). The packages would need an ARM64 build from `build_ffmpeg.sh` first.
- The Windows camera DLL and the vision pack's libraries still need ARM64 builds. Those builds are untried. The people features are off without the pack.
- No release has an ARM build yet. The ARM builds have only run on CI runners. The picture, capture and the virtual camera on Linux are untested.
- Four Linux tests fail only because the job runs as root, which can read files the tests make unreadable. One Windows pacing test failed once and passed in the next run. It depends on timing on the slower runner.

### A Raspberry Pi as a camera

A small prepared system for a Raspberry Pi or a similar board that streams a camera plugged into it (the board's own or a USB one) to the desktop, like the phone app does. Pair with a code and stream, with no other setup. It wouldn't be a port of the desktop app. The board only captures and sends, and the effects stay on the desktop. Telescope controls the system on the board. That leaves little to test. The board would need to speak the phone's protocol or a trimmed version of it (see `docs/development/protocol.md`). It's separate from the [ARM64](#arm64) desktop builds.

Start with a stock Raspberry Pi OS Lite and a capture program that starts by itself, and only think about a Telescope system image once that works. An image needs security updates, an update route and a way to recover it. Big.

## Smaller things

Decided but small enough that none of them needs its own release.

### Finishing the new sources

The sources that came with 5.4 stop short of what they could do.

For 5.4.1:

- [ ] **Android through scrcpy**: pair a phone over Wireless debugging in Telescope, without a terminal
- [ ] **The real frame rate** of network streams, Moblin and LensLink. They always claim 30 fps and a camera that runs at 25 reads as falling behind
- [ ] **Steadier picture on uneven Wi-Fi** from Telescope's own app, like far from the router or over the phone's hotspot
- [ ] **The USB link without adb** (Linux) offered where you see it. It only shows up in Settings now and a phone on the cable quietly stays on adb. **Set up** belongs on the Connection card while a phone is plugged in
- [ ] **Clear messages** for a wrong RTSP password and for a port another program uses. Both blame the app now

For 5.5:

- [ ] **Sound** from network streams and Moblin on the **Microphone** card, in time with the picture. Both drop it now. AAC first, then Opus and the G.711 many IP cameras use
- [ ] **H.265** from network streams and Moblin, with hardware decoding and a software fallback. Moblin's new streams start on it. The bundled FFmpeg needs its H.265 decoder switched on
- [ ] **Zoom and torch** for Android through scrcpy. Its server can do both. Exposure and focus aren't in there
- [ ] **HTTP streams** as a fourth choice next to RTSP, SRT and RTMP. MJPEG first, which IP Webcam, ESP32-CAM boards, OctoPrint and older IP cameras send, then H.264 in MPEG-TS or FLV
- [ ] **RTSP over UDP** when a camera refuses TCP
- [ ] **Changing a network stream's address** without removing it
- [ ] **Keyboard shortcuts and the MCP server** for a webcam's controls
- [ ] **Anti-flicker for webcams on Windows**, if Windows passes it on
- [ ] **A torch button** in Preview on the phone
- [ ] **Zoom on the Browser camera's page** where the browser allows it

Later: several phones at once through scrcpy, mic only for scrcpy and Browser camera and SRT with a passphrase.

### Browser camera links you can bookmark

Planned for 5.5. The link changes every time Telescope starts and an old laptop or an iPhone has to scan the code again. Each Browser camera you add gets a fixed link instead. You bookmark it once on that device and it connects as the same camera with its settings.

- [ ] The link is saved with the camera. **New link** still replaces it and removing the camera ends it. The card says that a saved link works like a password
- [ ] Two devices with different links never take over each other's camera
- [ ] The link to bookmark has the computer's `.local` name in it instead of its IP address. Most Linux desktops answer to that name already. On Windows it isn't reliable. An Android phone couldn't find a Windows 11 laptop that had its network set to Public. Telescope answers for it while it runs if the computer doesn't. The QR code keeps the IP address
- [ ] With Tailscale there's a link with the computer's Tailscale name too, which works away from home
- [ ] The port and the certificate stay the same. Browsers remember the warning and the camera permission for each address and only ask the first time
- [ ] A page that's already open waits for Telescope and connects when it starts

Networks that block devices from each other, such as guest Wi-Fi, aren't something to work around. Where `.local` names don't work, reserving an address in the router does the job and troubleshooting says how. Small to medium.

### USB without USB debugging on Linux

The USB link doesn't use adb once it runs, but Telescope pairs over adb and finds the phone through it again after every start. Remembering linked phones would do for the second part and is small. Finding and pairing a new phone over the direct link alone is the bigger one. Nobody would need USB debugging for a cable then. Medium.

### USB without adb on Windows

Linux can talk to a plugged-in phone directly since 5.4. Windows still goes through adb, which Telescope downloads from Google after asking. The direct way needs a driver of its own there. Big.

### Windows decoding without a copy through memory

A hardware-decoded picture reaches the effects on the card without a copy through memory on Linux (VA-API) and on Windows when the picture work runs on DX12, falling back to the copy through memory for the rest of a stream if anything fails. On Linux a stream with no effects also converts on the card, which at 4K takes about a third off the processor time with the window open. At 4K the app's processor time on a short clip fell from about 4.3 s to 1.5 s on Windows. What's left is Vulkan, which is what Windows picks first and where sharing is still off. On the test laptop's discrete card, with its current driver, opening the shared texture a second time or taking it from an undefined layout loses the device. Keeping it open and taking it from the general layout doesn't, but then the colour plane reads wrong (zeros on the first picture) while brightness is right. Vulkan also can't wait for the copy on the card yet, since wgpu doesn't switch on semaphore sharing on Windows. A plain stream converting on the card is still off on Windows until it has run on a real card there (`TELESCOPE_PLAIN_ON_CARD=1` tries it). Medium, and partly waiting on wgpu.

### The window's weight and start time

Compiling the cards of hidden tabs only when they open would save more memory. Compiling is about 80 % of the time to the first frame, 600 to 1000 ms depending on how busy the machine is. Compiling ahead of time isn't a small change because the document is written at launch from the cards that are on, in the person's language, and the shell reaches every card by name through the interpreter. A compiled window would be a second path next to the one plugins use. Reusing the Vulkan instance would save 24 ms.

## Carried over from the desktop notes

- **Signed updates:** a changed manifest can name its own package and checksum because the updater relies on the update manifest over HTTPS. Sign the manifest with a key built into the app before anything in it is believed. The Python app worked the same way. Going to a signature needs a release that adds the key first.
- **Offering our Slint fixes upstream:** `rust/vendor/` carries patches to Slint's interpreter and core and to femtovg (each folder's `PATCH.txt` explains what and why). Release them first, wait a while for bugs to show up and only then think about offering them to Slint. The femtovg pipeline cache change goes away once Slint moves to femtovg 0.28.
