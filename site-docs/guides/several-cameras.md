+++
title = "Multi-camera studio for Linux and Windows: Telescope"
description = "Run up to four cameras and put them in one picture, with layouts and transitions."
weight = 13

[extra]
nav = "Several cameras in one picture"
group = "More cameras"
hint = "Side by side, in a corner or in your own layout"
h1 = "Several cameras in one picture"
lede = "Put your face and your desk on screen at once, show two angles, or send up to four cameras to OBS separately."
next = ["guides/desk-and-whiteboard.md", "guides/presets-and-shortcuts.md", "guides/obs.md", "reference/layouts.md"]
covers = ["rust/crates/shell/src/extra_cameras.rs", "rust/crates/effects/src/composite*", "rust/crates/effects/src/compositor*"]
checked = "48c6c1683"
+++

{% <needs> %}
**You need**

- Telescope set up with one camera already working
- Up to three more: a phone, a [laptop or tablet](@/guides/laptop-tablet-webcam.md) or a [webcam](@/guides/webcam-capture-card-dslr.md)
{% </needs> %}

{{ <shot src="one-picture-poster.webp" alt="One picture with a plush moth filling the frame and a small view of a handwritten page in the bottom right corner" /> }}

## Switch on one picture {#switch-on .step}

Skip this if you only want each camera to stay separate.

Click the settings button{{ <button_icon name="sliders" /> }} next to **Start streaming** and open **Plugins**{{ <button_icon name="plug" /> }}. Switch on **Several cameras in one picture** under **Streaming**, then click **Restart now**.

## Start your cameras {#cameras .step}

Start the first one as usual. Then click the plus button{{ <button_icon name="plus" /> }} next to **Stop** and pick another phone, browser or webcam. Do that for each camera, up to four.

The first time, Telescope adds a virtual camera for each extra one (**Telescope #2** to **#4**) and shows a password prompt on Linux or a permission prompt on Windows.

{% <upcoming version="5.5.0"> %}
Ubuntu 24.04 and Mint 22 can only add virtual cameras [while nothing uses one](@/troubleshooting/virtual-camera-wont-load.md#differently). Pick all your cameras before you start the first one there, or stop all streams first.

**Cameras**{{ <button_icon name="grid" /> }} replaces the plus button and is there before you start. It opens a window with a place for each virtual camera. Click an empty one to pick what goes to it and press **Start streaming** to start them all. Your picks are saved.

When a camera can't start, its place shows why and the others start anyway. Drag one picture onto another to swap them, or select it with Tab and press an arrow key.

### More than four

With all four virtual cameras in use, **More cameras** at the bottom of the **Cameras** window adds five places. Those cameras have no virtual camera of their own and need no password. Each one goes into **One picture**, to OBS through **PipeWire output** (Linux) or **Spout send** (Windows), or both. The buttons for that are on its place. Until you press one, the camera is off.

Phones from the fifth on send 720p to save power and Wi-Fi. For another size, click its tile and pick one in **Stream output**.
{% </upcoming> %}

A row of small tiles shows every stream and where it goes. Click a tile to get that camera's settings. Its **x** stops only that one.

{% <upcoming version="5.5.0"> %}
OBS can also get each camera [as its own video source](@/guides/obs.md#spout-send), without the extra virtual cameras. Use **PipeWire output** on Linux or **Spout send** on Windows and switch on **Share this stream** for each camera.
{% </upcoming> %}

{% <trouble> %}
The phone won't join
: It needs to be paired first. A webcam that another app is using can't start either.

Every camera shows the first one's picture in your browser
: Happens on Windows 10 with cameras set up in Telescope 5.4.1 or older. OBS shows the right pictures.
  {% <upcoming version="5.5.0"> %}
  Open **Virtual camera & phone**{{ <button_icon name="phone" /> }} in Settings and click **Reinstall** next to **Driver**. Then quit the browser fully, open it again and pick the camera once more.
  {% </upcoming> %}
{% </trouble> %}

## Arrange them {#arrange .step}

Turn on the switch on the **One picture** card and click **Edit picture**{{ <button_icon name="pencil" /> }}. **Start from** at the top gives you **Side by side**, **Big and small** or a **Grid** of your running cameras. For face and desk, take **Big and small** and put your face in the big one.

Then fine-tune it. Drag a stream to move it and pull its corners or sides to resize it. Scroll over it to zoom in. There's more in [the editor's controls](@/reference/layouts.md#editor).

The combined picture goes out on the **Telescope** camera, the one your apps already use.

{% <upcoming version="5.5.0"> %}
All of this is in the **Cameras** window. Click **Telescope** there and pick **Several cameras in one picture**. The editor opens and your apps keep getting the old picture until you press **Show on Telescope**. For one camera again, click **Telescope** and pick it.

**Add a camera** in the editor puts one in the picture without a virtual camera of its own.
{% </upcoming> %}

## Save layouts and switch between them {#layouts .step}

**Save as** in the same window saves the layout under a name. Make another, then switch between them on the card. Pick the **Transition** it plays there too. A [keyboard shortcut](@/guides/presets-and-shortcuts.md) can switch layouts while you're in another app.

{% <upcoming version="5.5.0"> %}
**Save as** is now called **Save as new**. The layouts are in a list beside the picture. Click one to open it and change it before anyone sees it. If you'd rather have it show at once, turn on **Show a layout as soon as it's clicked**. Shortcuts and the tile in the main window always switch right away.

The keyboard button{{ <button_icon name="keyboard" /> }} under the list gives a layout its own shortcut. A shortcut can also be for [one of your cameras](@/guides/presets-and-shortcuts.md#more).
{% </upcoming> %}

With two saved layouts you can also turn on **Auto director**, which switches to your desk when it sees your hands there.

## Show your desk or a whiteboard {#desk}

Set [Desk mode](@/guides/desk-and-whiteboard.md) on the desk camera's tile to straighten the page or board, then place it in the picture. Every effect belongs to the camera you set it on.

{% <trouble> %}
The picture froze
: It pauses while the camera going to **Telescope** is off, or while no stream goes there. It also needs at least two of its cameras running.
{% </trouble> %}
