+++
title = "Pick Telescope in Discord, Zoom, Teams or OBS"
description = "Choose Telescope as the camera and microphone in Discord, Zoom, Teams, OBS, Meet or a browser."
weight = 7

[extra]
nav = "Pick Telescope in your app"
group = "Set up"
hint = "Where the camera menu is in each app"
h1 = "Pick Telescope in your app"
lede = "Start the stream in Telescope first. Then choose Telescope as the camera (and as the microphone for the phone's mic)."
next = ["guides/look-better-on-calls.md", "guides/phone-microphone.md", "guides/obs.md", "troubleshooting/not-in-camera-list.md"]
covers = ["rust/crates/outputs/src"]
checked = "cd7dcb73c"
+++

{% <needs> %}
**Before you start**

- The stream is running in Telescope. On Linux the camera doesn't exist until you've clicked **Start streaming** once.
- Quit the app you're using fully and open it again. Apps look for cameras when they start.

| | Camera | Microphone |
|---|---|---|
| Linux | **Telescope** | **Telescope Microphone** |
| Windows | **Telescope** (Windows 11 adds "(Windows Virtual Camera)") | **CABLE Output**, after [installing VB-Cable](@/guides/phone-microphone.md) |
{% </needs> %}

## Discord {#discord}

Open **User Settings**, then **Voice & Video**. Pick Telescope under **Camera** and the microphone under **Input Device**. During a call the arrow next to the camera button lists cameras too.

{% <pictures> %}
{{ <picture src="steps/call-discord.webp" alt="A drawing of Discord's Voice & Video settings with Telescope picked as the camera" /> }}
{% </pictures> %}

## Zoom {#zoom}

Click the arrow next to **Video** (**Start Video** or **Stop Video**) and pick Telescope. For the mic use the arrow next to **Audio**, or **Settings**, **Audio**.

{% <pictures> %}
{{ <picture src="steps/call-zoom.webp" alt="A drawing of Zoom's toolbar with the arrow next to Video outlined and Telescope picked in its menu" /> }}
{% </pictures> %}

## Teams {#teams}

Open **Settings**, then **Devices**. Choose Telescope under **Camera** and the mic under **Microphone**.

{% <pictures> %}
{{ <picture src="steps/call-teams.webp" alt="A drawing of the Devices page in Teams with Telescope picked as the camera" /> }}
{% </pictures> %}

## OBS {#obs}

Add a **Video Capture Device** source and pick Telescope as the device.

{% <pictures> %}
{{ <picture src="steps/obs-add-type.webp" alt="The list of source types in OBS with Video Capture Device outlined" caption="The type to pick" /> }}
{{ <picture src="steps/obs-device.webp" alt="The source's properties in OBS with Telescope (Windows Virtual Camera) outlined as the device" caption="The device to pick" /> }}
{% </pictures> %}

[Telescope with OBS](@/guides/obs.md) shows every step and how to get a see-through background.

## Calls in a browser {#browser}

Meet, Teams on the web and others ask which camera to use, usually in the call's settings (the gear or three dots). Choose Telescope and allow the camera and microphone for the site.

{% <pictures> %}
{{ <picture src="steps/call-browser.webp" alt="A drawing of a browser asking to use the camera, with Telescope picked" /> }}
{% </pictures> %}

On Linux, Chrome and Chromium don't list Telescope. Use Firefox or the desktop version of the app.

## Not in the list {#missing}

[Telescope isn't in the app's camera list](@/troubleshooting/not-in-camera-list.md) covers the reasons for each system.
