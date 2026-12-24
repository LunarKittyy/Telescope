+++
title = "Use Telescope with OBS"
description = "Use Telescope in OBS as a webcam or a video source. Spout, PipeWire, Flatpak."
weight = 8

[extra]
nav = "Telescope with OBS"
group = "Set up"
hint = "As a webcam or as a video source"
h1 = "Telescope with OBS"
lede = "Add Telescope to a scene as a webcam. There's also a way to hand OBS the picture directly, without going through the webcam."
next = ["guides/several-cameras.md", "guides/phone-microphone.md", "reference/sources.md", "troubleshooting/not-in-camera-list.md"]
covers = ["rust/crates/outputs/src/spout*", "rust/crates/outputs/src/pipewire/sender.rs"]
checked = "48c6c1683"
+++

{% <needs> %}
**You need**

- Telescope set up and streaming
- OBS
{% </needs> %}

## Set the size before you open OBS {#size .step}

**Canvas size** under **Video**{{ <button_icon name="video" /> }} in Telescope's settings decides the size of the picture other apps get. On Linux, close OBS before you change it, or Telescope keeps the old size.

{% <pictures> %}
{{ <picture src="steps/canvas-size.webp" alt="The Video settings with the Canvas size menu outlined" /> }}
{% </pictures> %}

## Add Telescope as a webcam {#webcam .step}

In OBS, click **+** under **Sources** and choose **Video Capture Device**. Newer versions of OBS show a window where you also click **Add a new Video Capture Device**. Then pick **Telescope** as the device. Windows 11 lists it as **Telescope (Windows Virtual Camera)**.

{% <pictures> %}
{{ <picture src="steps/obs-plus.webp" alt="The bottom of the Sources list in OBS with the plus button outlined" caption="The plus under Sources" /> }}
{{ <picture src="steps/obs-add-type.webp" alt="The list of source types in OBS with Video Capture Device outlined" caption="The type to pick" /> }}
{{ <picture src="steps/obs-add-new.webp" alt="The Add Source window in OBS with Add a new Video Capture Device outlined" caption="In newer versions of OBS" /> }}
{{ <picture src="steps/obs-device.webp" alt="The source's properties in OBS with Telescope (Windows Virtual Camera) outlined as the device" caption="The device to pick" /> }}
{% </pictures> %}

On Linux the list also has **OBS Virtual Camera**. Telescope adds that one for OBS to send to. Leave it alone here.

{% <trouble> %}
Telescope isn't listed and OBS is a Flatpak
: It isn't allowed to see cameras until you let it. Run `flatpak override --user --device=all com.obsproject.Studio` and open OBS again.

Still not listed
: [Telescope isn't in the camera list](@/troubleshooting/not-in-camera-list.md).
{% </trouble> %}

## Give each camera its own source {#several .step}

With [several cameras](@/guides/several-cameras.md) running, each has its own device: **Telescope**, **Telescope #2** and so on. Add one source for each and arrange them in your scenes. A phone gets the same device as last time where it can, which saves redoing scenes.

## Send the picture straight to OBS {#spout-send}

OBS can also take the picture as a video source. It can be see-through behind you, to [put yourself over a game or your screen](@/guides/over-a-game.md).

1. Click the settings button{{ <button_icon name="sliders" /> }} next to **Start streaming** and open **Plugins**{{ <button_icon name="plug" /> }}. Switch on **Spout send** under **Streaming**, then click **Restart now**.
2. Start the stream and switch on **Share this stream** on the **Spout send** card.
3. Add it in OBS.

{% <upcoming version="5.5.0"> %}
On Linux the plugin and its card are called **PipeWire output**. On Windows they're still **Spout send**.
{% </upcoming> %}

{% <tabs group="os" label="Your system"> %}
{% <tab key="linux" name="Linux"> %}
In OBS, add a **Video Capture Device (PipeWire)** source (OBS marks it BETA). Under **Device**, pick **Telescope** with your phone's name after it. It's only listed while **Share this stream** is on.
{% </tab> %}
{% <tab key="windows" name="Windows"> %}
It's a Spout sender called **Telescope** followed by your phone's name. OBS needs the [Spout plugin](https://obsproject.com/forum/resources/obs-spout-bi-directional-video-sharing-with-obs-studio-from-any-spout-program.1384/) to receive it, which adds a **Spout2 Capture** source. For a [see-through background](#see-through), set **Composite mode** in that source's properties to **Default**. It starts on **Opaque**.
{% </tab> %}
{% </tabs> %}

### A see-through background {#see-through}

Turn on **Transparent background** on the same card. It needs the **Background** or **Chroma key** plugin switched on. Whether it shows through depends on the program reading it.

{% <upcoming version="5.5.0"> %}
Press **Switch on** on the card if the Background plugin is off.
{% </upcoming> %}

## The other direction {#from-obs}

Telescope can also take a picture *from* OBS through [Spout capture](@/reference/sources.md#spout-capture). That needs OBS to share through Spout.

{% <upcoming version="5.5.0"> %}
On Windows this needs a Spout plugin in OBS. On Linux click **Start Virtual Camera** in OBS and pick **OBS Virtual Camera** in Telescope's source picker. It's listed while OBS is sending.

Leave Telescope's camera out of the scene you send back, or the picture repeats inside itself.
{% </upcoming> %}
