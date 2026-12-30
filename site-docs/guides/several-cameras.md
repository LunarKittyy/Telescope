+++
title = "Multi-camera studio for Linux and Windows: Telescope"
description = "Run up to nine cameras and put them in one picture, with layouts and transitions."
weight = 13

[extra]
nav = "Several cameras in one picture"
group = "More cameras"
hint = "Side by side, in a corner or in your own layout"
h1 = "Several cameras in one picture"
lede = "Put your face and your desk on screen at once, show two angles, or send each camera to OBS separately."
next = ["guides/desk-and-whiteboard.md", "guides/presets-and-shortcuts.md", "guides/obs.md", "reference/layouts.md"]
covers = ["rust/crates/shell/src/extra_cameras.rs", "rust/crates/effects/src/composite*", "rust/crates/effects/src/compositor*"]
checked = "cd7dcb73c"
+++

{% <needs> %}
**You need**

- Telescope set up with one camera already working
- Up to eight more: a phone, a [laptop or tablet](@/guides/laptop-tablet-webcam.md) or a [webcam](@/guides/webcam-capture-card-dslr.md)
{% </needs> %}

{{ <shot src="one-picture-poster.webp" alt="One picture with a plush moth filling the frame and a small view of a handwritten page in the bottom right corner" /> }}

## Switch on one picture {#switch-on .step}

Skip this if you only want each camera to stay separate.

Click the settings button{{ <button_icon name="sliders" /> }} next to **Start streaming** and open **Plugins**{{ <button_icon name="plug" /> }}. Switch on **Several cameras in one picture** under **Streaming**, then click **Restart now**.

## Start your cameras {#cameras .step}

Click **Cameras**{{ <button_icon name="grid" /> }} at the top. The window has a place for each virtual camera. Click an empty one to pick another phone, browser or webcam, then press **Start streaming** to start them all. Your picks are saved.

The first time, Telescope adds a virtual camera for each extra one (**Telescope #2** to **#4**) and shows a password prompt on Linux or a permission prompt on Windows.

Ubuntu 24.04 and Mint 22 can only add virtual cameras [while nothing uses one](@/troubleshooting/virtual-camera-wont-load.md#differently). Pick all your cameras before you start the first one there, or stop all streams first.

When a camera can't start, its place shows why and the others start anyway. Drag one picture onto another to swap them, or select it with Tab and press an arrow key.

### More than four

With all four virtual cameras in use, **More cameras** at the bottom of the **Cameras** window adds five places. Those cameras have no virtual camera of their own and need no password. Each one goes into **One picture**, to OBS through **PipeWire output** (Linux) or **Spout send** (Windows), or both. The buttons for that are on its place. Until you press one, the camera is off.

Phones from the fifth on send 720p to save power and Wi-Fi. For another size, click its tile and pick one in **Stream output**.

A row of small tiles shows every stream and where it goes. Click a tile to get that camera's settings. Its **x** stops only that one.

OBS can also get each camera [as its own video source](@/guides/obs.md#spout-send), without the extra virtual cameras. Use **PipeWire output** on Linux or **Spout send** on Windows and switch on **Share this stream** for each camera.

{% <trouble> %}
The phone won't join
: It needs to be paired first. A webcam that another app is using can't start either.

Every camera shows the first one's picture in your browser
: Happens on Windows 10 with cameras set up in Telescope 5.4.1 or older.
  {% <upcoming version="5.5.0"> %}
  Open **Virtual camera & phone**{{ <button_icon name="phone" /> }} in Settings and click **Reinstall** next to **Driver**. Then quit the browser fully, open it again and pick the camera once more.
  {% </upcoming> %}
{% </trouble> %}

## Arrange them {#arrange .step}

Open **Cameras**{{ <button_icon name="grid" /> }}, click **Telescope** and pick **Several cameras in one picture**. The editor opens and your apps get the old picture until you press **Show on Telescope**. For one camera again, click **Telescope** and pick it. **Start from** at the top of the editor gives you **Side by side**, **Big and small** or a **Grid** of your running cameras. For face and desk, take **Big and small** and put your face in the big one.

Then fine-tune it. Drag a stream to move it and pull its corners or sides to resize it. Scroll over it to zoom in. There's more in [the editor's controls](@/reference/layouts.md#editor).

The combined picture goes out on the **Telescope** camera, the one your apps already use.

**Add a camera** in the editor puts one in the picture without a virtual camera of its own.

## Save layouts and switch between them {#layouts .step}

**Save as new** in the same window saves the layout under a name. The layouts are in a list beside the picture. Click one to open it and change it before anyone sees it. If you'd rather have it show at once, turn on **Show a layout as soon as it's clicked**.

You can also switch layouts with the tile in the main window, where you pick the **Transition** too, or with a [keyboard shortcut](@/guides/presets-and-shortcuts.md) while you're in another app. Both switch right away.

The keyboard button{{ <button_icon name="keyboard" /> }} under the list gives a layout its own shortcut. A shortcut can also be for [one of your cameras](@/guides/presets-and-shortcuts.md#more).

With two saved layouts you can also turn on **Auto director**, which switches to your desk when it sees your hands there.

## Show your desk or a whiteboard {#desk}

Set [Desk mode](@/guides/desk-and-whiteboard.md) on the desk camera's tile to straighten the page or board, then place it in the picture. Every effect belongs to the camera you set it on.

{% <trouble> %}
The picture froze
: It pauses while the camera going to **Telescope** is off, or while no stream goes there. It also needs at least two of its cameras running.
{% </trouble> %}
