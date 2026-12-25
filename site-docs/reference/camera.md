+++
title = "Camera and quality settings: Telescope"
description = "Every camera, picture and quality setting in Telescope: lenses, exposure, focus, zoom, presets, resolution, formats and bandwidth."
weight = 1

[extra]
nav = "Camera and quality"
group = "Picture"
hint = "Lenses, exposure, resolution and quality"
h1 = "Camera and quality"
lede = "Every setting for the lens, the exposure, the shape of the picture and how much bandwidth it uses."
describes = "5.4"
meta = "Looking for steps? [Look better on calls](@/guides/look-better-on-calls.md) and [the setup guide](@/guides/phone-webcam-linux.md) have them."
next = ["guides/look-better-on-calls.md", "troubleshooting/lag-and-low-fps.md", "reference/phone-controls.md"]
covers = ["rust/crates/shell/src/plugins/camera_control.rs", "rust/crates/shell/src/plugins/presets.rs", "rust/crates/link/src/controls.rs", "rust/crates/effects/src/transforms.rs", "rust/crates/core/src/gpu_pick.rs", "android/app/src/main/kotlin/com/telescope/CameraSessionController.kt", "android/app/src/main/kotlin/com/telescope/H264Encoder.kt"]
checked = "48c6c1683"
+++

## Camera control {#camera-control}

These are under **Camera** on the right of the window. Anything the current lens can't do is greyed out. Hover a control to see why, or read [why lenses and controls go missing](@/troubleshooting/missing-lenses-and-controls.md).

Lens
: Switches between the phone's real wide, main and telephoto lenses. On **Auto** the phone picks the lens as you zoom.

{% <pictures> %}
{{ <picture src="steps/lenses-three.webp" alt="The Camera card with buttons for a 13, 24 and 113 mm lens outlined" caption="One button for each lens" /> }}
{{ <picture src="steps/camera-manual.webp" alt="The Camera card with Exposure on Manual and the ISO and shutter dials active" caption="ISO and shutter on Manual" /> }}
{% </pictures> %}

ISO and shutter
: Set with a slider or by typing a value. The range follows the lens. Switching Exposure to **Manual** starts from the current exposure and the picture doesn't jump.

  {% <fold title="Lenses without manual exposure"> %}
  **Hold** freezes the automatic exposure where the lens can lock it. Telescope also falls back to Hold if the camera can't settle.
  {% </fold> %}

Brightness{{ <button_icon name="sun" /> }}
: Makes the automatic exposure brighter or darker, usually up to 8 EV either way. Only on while Exposure is on **Auto**.

White balance{{ <button_icon name="thermometer" /> }}
: 2000 to 10000 K, with a green to magenta tint. **Manual** starts from the current white balance.

{% <pictures> %}
{{ <picture src="steps/white-balance-manual.webp" alt="The Camera card with Manual outlined in the White balance row" /> }}
{% </pictures> %}

Focus{{ <button_icon name="focus" /> }}
: **Auto**, **Tap a point** (click the picture to focus and measure the light there) or **Manual**.

  {% <fold title="What the focus numbers mean"> %}
  They're the phone's own focus numbers rather than metres, since few phones report real distances. ∞ is far away and bigger numbers are nearer.
  {% </fold> %}

Low light{{ <button_icon name="moon" /> }}
: Lets the automatic exposure slow the camera down, usually to 10 fps at the lowest, to catch more light in each frame.

Torch{{ <button_icon name="torch" /> }}
: Turns on the flash as a light, on lenses that have one. It stays switched on when you change lens and lights up whenever the lens has a flash.

More
: Stabilisation, noise reduction, sharpening and black level lock, on lenses that have them.

## Transforms {#stream-transforms}

These change the picture without restarting the camera. Double-click a slider to reset it.

Mirror and rotate
: Flip the picture either way or turn it in steps of 90°. **Auto-rotate** follows [how you hold the phone](@/reference/phone-controls.md#auto-rotate).

{% <pictures> %}
{{ <picture src="steps/mirror.webp" alt="The Transforms card with the Mirror button outlined" caption="Mirror" /> }}
{{ <picture src="steps/auto-rotate.webp" alt="The Transforms card with Any way outlined in the Auto-rotate row" caption="Auto-rotate" /> }}
{% </pictures> %}

Zoom and pan
: `1x` is the main lens. Scroll over the picture to zoom and drag to pan. Dots on the slider mark where a longer lens takes over. On **Auto** the slider covers every lens and switches as you drag. With one lens picked it stays within that lens. The pan pad takes the arrow keys (Shift for bigger steps) and Home centres it.

  {% <fold title="Why zooming in can get sharper"> %}
  Telescope crops from the full sensor first and moves to the telephoto lens once your framing fits inside it. Past that lens it crops on the computer.

  **Max zoom** under Video in Settings raises the end of the slider, up to 30x.
  {% </fold> %}

Width and height
: Stretch or squash the picture from 50% to 200%.

Lens correction{{ <button_icon name="distortion" /> }}
: Straightens the curved lines of a wide lens and stops faces near the edge from looking stretched. 0% leaves the picture as it is.

## Presets {#presets}

The **Presets**{{ <button_icon name="bookmark" /> }} button saves your camera, output and transform settings under a name, along with the picture effects that are on. A webcam's size, frame rate and picture settings, the microphone's gain, **Auto level** and noise reduction (not whether it's on) and a Spout sender's frame rate are saved too. Each phone has its own presets and each preset can have a [keyboard shortcut](@/reference/desktop-app.md#keyboard-shortcuts).

{% <fold title="What a preset leaves out"> %}
Layouts you saved for several cameras in one picture aren't part of it. When the Save box shows the choice, pick **Bring this layout** to have the preset restore the current layout, or **Leave the layout** to not touch it.

A preset only changes the source it was saved for.
{% </fold> %}

{% <upcoming version="5.5.0"> %}
The button has the name of the preset in use, with **changed** next to it when something was changed since. What Auto framing and automatic exposure do on their own doesn't count. The menu has:

Update
: Saves how everything is set now in the preset in use. Cards the preset leaves alone stay out of it.

Edit presets
: Opens a window with every preset. Drag them into another order (or Alt and an arrow key), rename, copy or delete them, or give one a keyboard shortcut. **Undo update** and **Undo delete** work until you close the window. On the right is what the preset saved, with a switch for each card. A card that is switched off stays the way it is when you pick the preset.

Cards under **All cameras**, like Several cameras in one picture, are off in a new preset, since they change more than its own camera. Switch them on to have the preset bring them back too. This replaces the choice in the Save box.

Privacy blur isn't part of a preset. Applying one leaves it as it is, on or off.
{% </upcoming> %}

## Resolution and frame rate {#resolution-and-fps}

Resolution{{ <button_icon name="grid" /> }}
: The list shows what the current lens supports. On **Light** it only has sizes the phone's encoder can take.

FPS{{ <button_icon name="film" /> }}
: 15 to 60, for the phone and the virtual camera together. Some phones offer 60 and still give other apps 30.

{% <upcoming version="5.5.0"> %}
Many phones only give apps 30 fps although their own camera app does more. **Overdrive**, in Settings under **Streaming**{{ <button_icon name="bolt" /> }}, adds the rates of the phone's slow motion mode to this list as **60 fps (Overdrive)** and **120 fps (Overdrive)**, on lenses that have them. It's off by default because those rates take more power, warm the phone up and look grainier in dim light. The switch itself doesn't change the picture. Only picking one of those rates does.

They usually come at 720p or 1080p only. Android doesn't let apps control everything in that mode. Manual exposure, white balance and focus, noise reduction, sharpening, Low light and black level lock are locked until you pick 30 fps. Then your old values are used again. Hold, brightness, zoom, focus points, the torch and stabilisation still work. It needs **Light** and streams in H.264, not H.265. Taking a photo pauses the video for a moment.

If the phone can't do it after all, the stream continues at the usual frame rate with a message. When the phone gets too hot it also runs at the usual rate, until about five minutes after it has cooled down.
{% </upcoming> %}

Canvas size
: The size of the picture other apps get, under Video in Settings. 720p, 1080p, 4K, portrait, 4:3 or your own (with even numbers).

  {% <fold title="Changing it on Linux"> %}
  It reloads the driver and you enter your password once. Close OBS first. If the driver can't be reloaded the size stays as it was.
  {% </fold> %}

{% <pictures> %}
{{ <picture src="steps/canvas-size.webp" alt="The Video settings with the Canvas size menu outlined" /> }}
{% </pictures> %}

## Format and bandwidth {#format-and-bandwidth}

Leave this on **Light** unless you have a reason to change it.

| Format | Good for | Needs |
|---|---|---|
| **Light** | Most things. It's H.264 and the default | About 8 Mbps at 1080p and 30 fps, fine on slower Wi-Fi |
| **Heavy** | Sharper fast motion. It's MJPEG | USB or strong Wi-Fi |

A phone that can't do Light switches to Heavy.

{% <pictures> %}
{{ <picture src="steps/format-light.webp" alt="The Stream output card with Light picked and outlined" caption="Light, with its bitrate below" /> }}
{{ <picture src="steps/jpeg-quality.webp" alt="The Stream output card on Heavy with the JPEG quality slider outlined" caption="Heavy, with its quality below" /> }}
{% </pictures> %}

Bitrate{{ <button_icon name="gauge" /> }}
: For Light. **Auto**, a fixed 1 to 100 Mbps, or **Dynamic**, which sends as much as the connection can carry and backs off before the video starts to lag. If that isn't enough it lowers the frame rate too, down to 15.

{% <upcoming version="5.5.0"> %}
Over Wi-Fi **Auto** backs off in the same way and rises again once the connection allows it. It never goes higher than it did before.
{% </upcoming> %}

JPEG quality{{ <button_icon name="gem" /> }}
: For Heavy. Lower it if the picture lags.

Hardware acceleration
: Decodes Light on the graphics card, which helps most at 4K or on a laptop. The line under the switch shows which card it found.

  {% <fold title="What it runs on"> %}
  Any graphics card on Windows. VA-API or NVIDIA's CUDA on Linux. It's on by default on Linux with VA-API and off everywhere else. If the card falls behind, Telescope decodes on the processor for a few minutes and then tries the card again.
  {% </fold> %}

{% <upcoming version="5.5.0"> %}
Light format
: **Automatic** starts every stream in H.264 and changes to H.265 when the bitrate is low for the size: on slow Wi-Fi, at 4K and 60 fps, or with a low bitrate you picked. The picture is sharper at the same bitrate then. **Always H.264** turns it off.

  The phone needs Android 10 or newer and an H.265 encoder. The computer needs a graphics card that decodes H.265, with **Hardware acceleration** on. If H.265 fails or runs late, the stream returns to H.264. That phone gets H.265 again a day later, after another failure a week later, then once a month. **Try again** under **Adjusting** in the header bar skips the wait.
{% </upcoming> %}

Graphics card
: Picks which card Telescope uses, after a restart. **Automatic** follows the system.

  {% <fold title="Graphics API on Windows"> %}
  **Vulkan first** is the default. **DirectX 12 first** can use less processor with effects on, and more memory. Intel cards ignore it.
  {% </fold> %}

{% <pictures> %}
{{ <picture src="steps/graphics-card.webp" alt="The Video settings with the Graphics card menu outlined" /> }}
{% </pictures> %}

UDP on Wi-Fi
: Experimental, in Settings on the Streaming tab. Worth a try if Light keeps freezing on Wi-Fi. It's encrypted, falls back to the usual connection if a firewall blocks it and isn't used over USB or for Heavy.

{% <upcoming version="5.5.0"> %}
**UDP on Wi-Fi** is on by default with the bitrate on Auto or Dynamic. It's no longer experimental.
{% </upcoming> %}

{% <pictures> %}
{{ <picture src="steps/udp-switch.webp" alt="The Streaming settings with the UDP on Wi-Fi switch outlined" /> }}
{% </pictures> %}
