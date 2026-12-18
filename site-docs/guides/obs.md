+++
title = "Use Telescope with OBS"
description = "Use Telescope in OBS as a webcam or a video source. Spout, PipeWire, Flatpak."
weight = 12

[extra]
nav = "Telescope with OBS"
group = "More cameras"
hint = "As a webcam or as a video source"
h1 = "Telescope with OBS"
lede = "Add Telescope to a scene as a webcam. There's also a way to hand OBS the picture directly, without going through the webcam."
next = ["guides/several-cameras.md", "guides/phone-microphone.md", "reference/sources.md", "troubleshooting/not-in-camera-list.md"]
covers = ["docs/features/sources.md", "docs/setup.md"]
checked = "e4e9dc258"
+++

{% <needs> %}
**You need**

- Telescope set up and streaming
- OBS
{% </needs> %}

<!-- Picture wanted: an OBS scene with a Video Capture Device source showing the Telescope camera. -->

## Add Telescope as a webcam {#webcam .step}

In OBS, add a source under **Sources** with **+**, choose **Video Capture Device** and pick **Telescope** as the device. Windows 11 lists it as **Telescope (Windows Virtual Camera)**.

On Linux the list also has **OBS Virtual Camera**. Telescope adds that one for OBS to send to. Leave it alone here.

{% <trouble> %}
Telescope isn't listed and OBS is a Flatpak
: It isn't allowed to see cameras until you let it. Run `flatpak override --user --device=all com.obsproject.Studio` and open OBS again.

Still not listed
: [Telescope isn't in the camera list](@/troubleshooting/not-in-camera-list.md).
{% </trouble> %}

## Give each camera its own source {#several .step}

With [several cameras](@/guides/several-cameras.md) running, each has its own device: **Telescope**, **Telescope #2** and so on. Add one source for each and arrange them in your scenes. A phone gets the same device as last time where it can, which saves redoing scenes.

## Set the size before you open OBS {#size .step}

**Canvas size** under **Video** in Telescope's settings decides the size of the picture other apps get. On Linux, close OBS before you change it, or Telescope keeps the old size.

## Send the picture straight to OBS {#spout-send}

OBS can also take the picture as a video source. It can be see-through behind you, for laying yourself over a game without a green screen. This is a Lab feature (an early version that may change).

1. Open **Plugins** in Telescope's settings, switch on **Spout send** under **Streaming and devices** and restart.
2. Start the stream and switch on **Share this stream** on the **Spout send** card.
3. Add it in OBS.

{% <tabs group="os" label="Your system"> %}
{% <tab key="linux" name="Linux"> %}
It's a PipeWire video source called **Telescope** followed by your phone's name. In OBS add a PipeWire video capture source, which lists it as a camera.
{% </tab> %}
{% <tab key="windows" name="Windows"> %}
It's a Spout sender called **Telescope** followed by your phone's name. OBS needs a Spout plugin to receive it, which adds a Spout source.
{% </tab> %}
{% </tabs> %}

For a see-through background, turn on **Transparent background** on the same card. It uses the cut-out from Background or Chroma key and switches Background to Blur if neither is on. Switch transparency on in OBS too, if your source has a setting for it.

{% <upcoming version="5.4.0"> %}
Spout send isn't a Lab plugin any more. It's still off until you switch it on.
{% </upcoming> %}

## The other direction {#from-obs}

Telescope can also take a picture *from* OBS through [Spout capture](@/reference/sources.md#spout-capture). That needs OBS to share through Spout.
