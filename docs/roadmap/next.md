# Next release

The next release follows 5.4.1. Ticked here means merged and not released yet. Everything ticked is in the nightly builds.

- [ ] [Doing the picture work on the GPU](#doing-the-picture-work-on-the-gpu)
- [x] [Finishing the new sources](#finishing-the-new-sources)
- [x] [Everything LensLink can do](#everything-lenslink-can-do)
- [x] [Browser camera links you can bookmark](#browser-camera-links-you-can-bookmark)

## Doing the picture work on the GPU

The heavy steps already run on the graphics card (Background's blur and Picture mode, Chroma key, Desk mode's cleanups, Spout conversion, Cinema's tints in the preview, the view's crop) and on Linux VA-API pictures reach them without a copy through memory. So do the Fun pack's Game Boy, CRT, VHS and ASCII looks, which also run on the processor while a game keeps the card busy. What's left is the steps still written for the CPU that change the picture partway through, mainly the rest of the Fun pack (the 1998 webcam, which squashes the picture through JPEG, and the effects that keep earlier frames or a mask: clones, the cloak, light painting, slit-scan, the stick figure and datamosh) and the combined picture. Each one brings the frame down and makes the next shader send it up again. That extra copy down and up costs 4 to 7 ms per 4K frame on a desktop and 28 to 50 ms on a 4-core laptop with an NVIDIA card. Privacy blur, Name tag and the wait screen come after the colour stage. The frame has to come down for the virtual camera there anyway. They add no copy and stay as they are. On Windows a decoded picture comes down to memory first unless the steps run on DX12 (see [Windows decoding](future.md#windows-decoding-without-a-copy-through-memory)).

The card isn't always the faster place though. 5.0.2 and 5.0.3 moved mirroring, flipping, zoom and stretch back to the CPU, since they're cheap there and a card busy with a game or OBS held up every frame. A step is only worth moving to the card when it's heavy enough to make up for that.

The view's crop (a zoom or Auto framing) now runs either way, since at 4K it cost the CPU about 40% of a core. Flips, turns, the stretch and Lens correction stay on the CPU. Right now the balancer picks the card or the CPU for every such step in a frame at once (colour grading is the other one). With the card picked, a lone crop or grade sends the frame up only for itself, which was still cheaper than the CPU for the crop at 1080p and 4K.

Measure first with the transfer counter (`crates/media/src/transfers.rs`). Run a heavy stack on a weak laptop and see where the time goes before moving anything. Laptops whose GPU shares memory with the CPU copy almost for free and they're also the ones whose CPU struggles first. Medium. Sharing one working frame and doing effects on the YUV planes were measured and dropped, see [dropped.md](dropped.md).

## Finishing the new sources

What the sources that came with 5.4 still couldn't do.

- [x] **Sound** from network streams on the **Microphone** card, in time with the picture (AAC, Opus and the G.711 many IP cameras use)
- [x] **Sound from Moblin over USB** on the **Microphone** card, in time with the picture (AAC and Opus)
- [x] **H.265** from network streams and Moblin, with hardware decoding and a software fallback. 8-bit only
- [x] **Zoom and torch** for Android through scrcpy. Its server can do both. Exposure and focus aren't in there
- [x] **HTTP streams** as a fourth choice next to RTSP, SRT and RTMP, for MJPEG, HLS, MPEG-TS, FLV, MP4 and Matroska
- [x] **RTSP over UDP** when a camera refuses TCP
- [x] **Changing a network stream's address** without removing it
- [x] **Keyboard shortcuts and the MCP server** for a webcam's controls
- [x] **Anti-flicker for webcams on Windows**, if Windows passes it on
- [x] **A torch button** in Preview on the phone
- [x] **Zoom on the Browser camera's page** where the browser allows it
- [x] **Steadier picture on uneven Wi-Fi** from Telescope's own app, over UDP with a bitrate that fits the connection

## Everything LensLink can do

[LensLink](https://github.com/MyNamesEMurray/LensLink) is the first way we point iPhone people to. Its [protocol](https://github.com/MyNamesEMurray/LensLink/blob/main/docs/PROTOCOL.md) has commands for nearly everything on the phone and reports which ones the phone supports. With those it works much like a phone with our own app.

- [x] **The Camera card** has lens, zoom, ISO and shutter (each on auto or by hand), brightness, focus, white balance with a grey card, stabilisation, anti-flicker, flash. They're saved per phone and in presets, with keyboard shortcuts and the MCP server like the rest
- [x] **Click the picture** to set the white balance there
- [x] **Quality** is picked with resolution, frame rate and bitrate from the **Video** settings
- [x] **Microphone** can be any of the phone's mics
- [x] **Start and stop** the camera from the computer with LensLink's remote start
- [x] **On-air light** on the phone while an app uses the camera, plus the computer's name in LensLink

A control the phone doesn't report is hidden. It's a Lab plugin until it has been tried more on real iPhones. H.265 is in [future.md](future.md#h-265-from-lenslink).

## Browser camera links you can bookmark

The link used to change every time Telescope starts and an old laptop or an iPhone had to scan the code again. Each Browser camera you add gets a fixed link instead. You bookmark it once on that device and it connects as the same camera with its settings.

- [x] The link is saved with the camera. **New link** still replaces it and removing the camera ends it. The card warns that anyone who has the link can send video to the computer
- [x] Two devices with different links never take over each other's camera
- [x] The card's **Link** has the computer's `.local` name in it instead of its IP address. Most Linux desktops answer to that name already. On Windows it isn't reliable. An Android phone couldn't find a Windows 11 laptop that had its network set to Public. Telescope answers for it while it runs if the computer doesn't. The QR code keeps the IP address
- [x] With Tailscale there's a link with the computer's Tailscale name too, which works away from home
- [x] The port and the certificate don't change. Browsers remember the warning and the camera permission for each address and only ask the first time
- [x] A page that's already open waits for Telescope and connects when it starts

Networks that block devices from each other, such as guest Wi-Fi, aren't something to work around. Reserving an address in the router covers networks where `.local` names don't work, and troubleshooting has that. Small to medium.
