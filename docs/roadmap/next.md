# Next release

The next release follows 5.2.1. Ticked here means merged and not released yet. Everything ticked is in the nightly builds.

- [x] [Camera controls on the phone](#camera-controls-on-the-phone)
- [x] [A Linux install command](#a-linux-install-command)
- [ ] [Stills as raw YUV](#stills-as-raw-yuv)
- [ ] [Doing the picture work on the GPU](#doing-the-picture-work-on-the-gpu)
- [ ] [Cameras from other apps](#cameras-from-other-apps)

## Camera controls on the phone

Preview on the phone has real camera controls: EV, ISO, shutter, white balance and focus as dials, a zoom pill with the lens stops, tap to focus and a hold-to-flip button. A change on the phone shows on the computer's Camera card and zoom within a moment, and a change on the computer moves the phone's controls to match. Both apps use one zoom scale. Auto-rotate in Transforms turns the picture upright from how the phone is held, and Hold keeps auto's last value on a lens that can't be set by hand. The computer needs this release too, or the phone greys the controls out. See [Camera controls on the phone](../features/phone-controls.md).

## A Linux install command

The README has a one-line command (`tools/install.sh`) that asks whether to install or uninstall. Install downloads the AppImage into `~/Applications` and starts it, or asks you to quit and reopen Telescope if it's already running. Uninstall removes the AppImage and any menu entry and autostart entry that point at it, and leaves another copy's shortcuts alone.

## Stills as raw YUV

The camera probe is out in the phone's developer settings. It writes a report of what the phone's camera supports (long exposures, burst rates, full-size YUV). The report decides whether a burst of stills could go as raw YUV rather than JPEG, with no compression and nothing to decode. That is a protocol change and gets its own design first. Nothing is built yet.

## Doing the picture work on the GPU

The heavy steps already run on the graphics card (Background's blur and Picture mode, Chroma key, Desk mode's cleanups, Spout conversion, Cinema's tints in the preview, the view's crop) and on Linux VA-API pictures reach them without a copy through memory. So do the Fun pack's Game Boy, CRT, VHS and ASCII looks, which also run on the processor while a game keeps the card busy. What's left is the steps still written for the CPU that change the picture partway through, mainly the rest of the Fun pack (the 1998 webcam, which squashes the picture through JPEG, and the effects that keep earlier frames or a mask: clones, the cloak, light painting, slit-scan, the stick figure and datamosh) and the combined picture. Each one brings the frame down and makes the next shader send it up again. That extra copy down and up costs 4 to 7 ms per 4K frame on a desktop and 28 to 50 ms on a 4-core laptop with an NVIDIA card. Privacy blur, Name tag and the wait screen come after the colour stage. The frame has to come down for the virtual camera there anyway. They add no copy and stay as they are. On Windows a decoded picture comes down to memory first unless the steps run on DX12 (see [Windows decoding](future.md#windows-decoding-without-a-copy-through-memory)).

The card isn't always the faster place though. 5.0.2 and 5.0.3 moved mirroring, flipping, zoom and stretch back to the CPU, since they're cheap there and a card busy with a game or OBS held up every frame. A step is only worth moving to the card when it's heavy enough to make up for that.

The view's crop (a zoom or Auto framing) now runs either way, since at 4K it cost the CPU about 40% of a core. Flips, turns, the stretch and Lens correction stay on the CPU. Right now the balancer picks the card or the CPU for every such step in a frame at once (colour grading is the other one). With the card picked, a lone crop or grade sends the frame up only for itself, which was still cheaper than the CPU for the crop at 1080p and 4K.

Measure first with the transfer counter (`crates/media/src/transfers.rs`). Run a heavy stack on a weak laptop and see where the time goes before moving anything. Laptops whose GPU shares memory with the CPU copy almost for free and they're also the ones whose CPU struggles first. Medium. Sharing one working frame and doing effects on the YUV planes were measured and dropped, see [dropped.md](dropped.md).

## Cameras from other apps

An iPhone only works through Browser camera now, which has no lens choice or camera controls and needs the page open with the screen on. Several free iPhone camera apps already stream H.264 to a computer over Wi-Fi or USB. Telescope takes those streams as a source. The picture then goes through the same effects and virtual camera as a phone's, with no iPhone app of Telescope's own. Android streaming apps and IP cameras work the same way.

They come in this order.
- **LensLink** over Wi-Fi first. Its protocol is documented and carries lens and camera controls. Telescope has its own receiver, written from the protocol description.
- **One network stream source** for the standard protocols: RTSP (Telescope pulls from the phone or camera), SRT and RTMP (the app sends to Telescope). That covers OctoStream, Phone RTSP Camera, Moblin, Larix and most IP cameras. The bundled FFmpeg gets its network and stream reading parts back for these protocols only, plus libsrt for SRT. Telescope only listens on a port while a source that needs one is added.
- **Mobcam**, Moblin's USB mode, as the first way in over a cable. It needs usbmuxd on Linux and Apple's device driver on Windows.
- **Audio** from these streams, for apps that send it, in sync with the picture.
- **H.265** for apps that send it, with hardware decoding and a software fallback. The output is 8-bit as before.

Controls a stream doesn't offer are hidden, not faked. Packet sizes and framing have bounds, since a stream is untrusted input. Apps with no published protocol (Iriun, iVCam, Camo) are left out.

Large. The first two reach the nightly before they reach a stable release. Nothing about lenses, audio or frame rates gets claimed for an app before it's been seen working on a real phone.

The same source could take an Android phone through scrcpy's camera mode, with no Telescope app on the phone. That would be optional next to the app, which stays the main route. Some phones don't let scrcpy open every lens and the app can, and scrcpy needs Android 12 or later with USB debugging on. Medium once the source above exists.
