+++
title = "Put yourself over a game or screen without a green screen: Telescope"
description = "Cut yourself out of the camera picture and lay it over a game or your screen in OBS on Linux and Windows, without a green screen."
weight = 11

[extra]
nav = "Yourself over a game or screen"
group = "Picture and sound"
hint = "Cut out without a green screen"
h1 = "Put yourself over a game or your screen"
lede = "Telescope cuts you out of the camera's picture and OBS lays you over a game, slides or the desktop. You don't need a green screen."
next = ["guides/obs.md", "guides/background.md", "guides/several-cameras.md", "reference/sources.md"]
covers = ["rust/crates/outputs/src/spout_send*", "rust/crates/effects/src/background.rs", "rust/crates/effects/src/composite_plugin.rs"]
checked = "c1d20cc8e"
+++

{% <needs> %}
**You need**

- Telescope with your camera streaming
- OBS
- On Windows, the free [Spout plugin for OBS](https://obsproject.com/forum/resources/obs-spout-bi-directional-video-sharing-with-obs-studio-from-any-spout-program.1384/). Install it and open OBS again
{% </needs> %}

The normal **Telescope** webcam can't be see-through. These steps send OBS the picture another way.

## Switch on two plugins {#plugins .step}

1. Click the settings button{{ <button_icon name="sliders" /> }} next to **Start streaming** and open **Plugins**{{ <button_icon name="plug" /> }}.
2. Turn on **Background** under **Look** and **Spout send** under **Streaming**. It's called that on Linux too.
3. Press **Restart now** at the bottom.
4. If the **Background** card shows a **Download** button, click it.

{% <upcoming version="5.5.0"> %}
On Linux **Spout send** is called **PipeWire output**. **Background** no longer needs a download.
{% </upcoming> %}

## Share the cut-out {#share .step}

Start the stream. On the **Spout send** card on the right, turn on **Share this stream** and then **Transparent background**.

{% <pictures> %}
{{ <picture src="steps/spout-transparent.webp" alt="The Spout send card with Transparent background switched on and outlined" /> }}
{% </pictures> %}

Telescope's own preview shows a blurred room now. Only OBS gets the see-through picture.

With a green screen, [Chroma key](@/guides/background.md#chroma-key) in place of Background gives sharper edges.

## Add yourself in OBS {#obs .step}

1. Add the game or screen first. Click **+** under **Sources** and pick a game, window or screen capture.
2. Click **+** again and add Telescope:

{% <tabs group="os" label="Your system"> %}
{% <tab key="linux" name="Linux"> %}
Pick **Video Capture Device (PipeWire)**. Under **Device** choose **Telescope** with your camera's name after it.
{% </tab> %}
{% <tab key="windows" name="Windows"> %}
Pick **Spout2 Capture**. Choose the sender called **Telescope** with your camera's name after it and set **Composite mode** to **Default**. It starts on **Opaque**, which shows the room.
{% </tab> %}
{% </tabs> %}

3. In the **Sources** list, drag Telescope above the game. Then move and resize yourself in the picture.

{% <trouble> %}
My room is still there
: On Windows, check **Composite mode**. Then check that the source isn't the **Telescope** webcam and that **Background** is on in Plugins. Colour effects are fine. A [layout with several cameras](@/guides/several-cameras.md) fills the background in.

Telescope isn't listed in OBS
: It's only there while the stream runs with **Share this stream** on. If you use the Flatpak on Linux, see [OBS as a Flatpak](@/reference/linux.md#flatpak).

My hair or hands are cut off
: Switch on **High quality cutout** on the **Background** card. More light on you helps too.
{% </trouble> %}

## Show it in a call {#call}

Click **Start Virtual Camera** in OBS and pick **OBS Virtual Camera** as the camera in Discord, Zoom or another app.

## Without OBS {#without-obs}

This works for programs that share their picture through Spout, like games with a stream camera. Linux needs [Spout2PW](@/reference/sources.md#spout-capture) for that. Telescope has no screen or window capture.

1. In **Plugins**, turn on **Spout capture**, **Several cameras in one picture** and **Background**, then restart.
2. [Start your camera and the game as two sources](@/guides/several-cameras.md#cameras) and turn on the switch on the **One picture** card.
3. Click **Edit picture**{{ <button_icon name="pencil" /> }} and start from **Big and small** with the game in the big one.
4. Click yourself in the picture, scroll down on the right to **Look** and switch on **Cut out**.

{% <upcoming version="5.5.0"> %}
The **One picture** card has no switch any more. For steps 2 and 3, open **Cameras**, click **Telescope** and pick **Several cameras in one picture**, which opens the editor. Press **Show on Telescope** when you're done.
{% </upcoming> %}

Your apps get the result as the normal **Telescope** camera.

{% <upcoming version="5.5.0"> %}
On Linux **Spout capture** is called **PipeWire input** and also lists programs that share through PipeWire, like gamescope.
{% </upcoming> %}
