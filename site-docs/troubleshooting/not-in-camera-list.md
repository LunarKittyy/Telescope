+++
title = "Telescope isn't in the camera list in Discord, Zoom or OBS"
description = "What to do when Discord, Zoom, OBS, Teams or a browser doesn't show Telescope as a camera, on Linux and Windows."
weight = 3

[extra]
nav = "Telescope isn't in the camera list"
group = "Getting started"
hint = "In Discord, Zoom, OBS or a browser"
h1 = "Telescope isn't in the app's camera list"
lede = "You open the camera menu in Discord, Zoom, OBS or a browser and Telescope isn't one of the choices."
covers = ["rust/crates/outputs/src"]
checked = "5145677a5"
+++

{% <first> %}
## Quit the app and open it again {#restart}

Most apps only look for cameras when they start. Closing the window often isn't enough. Discord, for one, stays in the tray, where you right-click its icon and pick **Quit**. If that doesn't help, restart the computer.

{% <pictures> %}
{{ <picture src="steps/quit-from-tray.webp" alt="Drawing of an app's icon next to the clock with its menu open and Quit marked" caption="Quit it from its icon next to the clock" /> }}
{{ <picture src="steps/pick-telescope.webp" alt="Drawing of a camera menu with Telescope picked" caption="Open it again and look for Telescope" /> }}
{% </pictures> %}
{% </first> %}

## Still not there {#still}

Pick your system and look for what you see.

{% <tabs group="os" label="Your system"> %}
{% <tab key="linux" name="Linux"> %}
### You haven't started a stream yet {#not-started}

The camera only exists once Telescope has switched it on. Click **Start streaming**{{ <button_icon name="play" /> }} in Telescope, then open the other app.

{% <pictures> %}
{{ <picture src="steps/start-streaming.webp" alt="The top right of Telescope's window with Start streaming marked" /> }}
{% </pictures> %}

### There's only "OBS Virtual Camera", or it shows nothing {#obs-virtual-camera}

Pick **Telescope** instead. Telescope makes the OBS one for OBS to use, even on a computer without OBS. It stays blank until OBS sends a picture to it.

{% <pictures> %}
{{ <picture src="steps/pick-not-obs.webp" alt="Drawing of a camera menu with OBS Virtual Camera and Telescope, and Telescope picked" /> }}
{% </pictures> %}

### You're in Chrome or Chromium {#chrome}

On Linux they skip the kind of camera Telescope makes. Use Firefox for calls in the browser, or the desktop version of the app.

### The list has "Phone Camera" {#phone-camera}

That's Telescope under its old name. Open Settings{{ <button_icon name="sliders" /> }}, go to **Virtual camera & phone**{{ <button_icon name="phone" /> }}, click **Unload** and then **Load**. Pick the camera again in your app afterwards.

{% <pictures> %}
{{ <picture src="steps/module-buttons.webp" alt="The Virtual camera card in settings with the Load and Unload buttons marked" /> }}
{% </pictures> %}

### OBS is installed as a Flatpak {#flatpak}

It isn't allowed to see cameras until you let it. Run this and open OBS again.

```sh
flatpak override --user --device=all com.obsproject.Studio
```

### Telescope shows an error about the virtual camera {#wont-load}

Then the camera isn't there for any app. [The virtual camera won't load](@/troubleshooting/virtual-camera-wont-load.md) covers the missing package, Secure Boot and other apps using it.
{% </tab> %}
{% <tab key="windows" name="Windows"> %}
### The camera driver isn't installed {#driver}

Open Settings{{ <button_icon name="sliders" /> }} in Telescope and go to **Virtual camera & phone**{{ <button_icon name="phone" /> }}. If it offers **Install driver**, click it and allow the admin prompt.

{% <pictures> %}
{{ <picture src="steps/driver-install.webp" alt="The Virtual camera card in settings with Install driver marked and Not installed under it" caption="In Telescope's settings" /> }}
{{ <picture src="steps/win-camera-list.webp" alt="The Cameras page in Windows Settings with Telescope (Windows Virtual Camera) marked" caption="Windows lists it once it's installed" /> }}
{% </pictures> %}

### Telescope's settings say "Some apps can't see the camera" {#media-foundation}

You're on Windows 11 with the older driver. Open Settings{{ <button_icon name="sliders" /> }} in Telescope, go to **Virtual camera & phone**{{ <button_icon name="phone" /> }} and click **Update** next to **Driver**. Then open the other app again.

### You're on Windows 10 and only some apps list it {#windows-10}

On Windows 10 some apps, like OBS, can use Telescope's camera and others, like the Windows Camera app, can't. Windows 11 doesn't have this limit.

### The list has a name you don't recognise {#other-names}

Windows 11 shows it as **Telescope (Windows Virtual Camera)**. **Unity Video Capture** is Telescope too, from an older version. Click **Rename** under **Virtual camera & phone**{{ <button_icon name="phone" /> }} to give it its current name.
{% </tab> %}
{% </tabs> %}

## It's in the list now {#after}

Carry on with [picking Telescope in your app](@/guides/phone-webcam-linux.md#pick). If it's there with a black or frozen picture, see [The picture is black or looks wrong](@/troubleshooting/picture-looks-wrong.md).

## None of this helped {#ask}

Open Settings{{ <button_icon name="sliders" /> }} in Telescope, go to **Updates & About**{{ <button_icon name="download" /> }} and click **Copy** next to **Diagnostics**. It leaves out addresses, tokens and your home folder. Paste it into a question in [Q&A](https://github.com/LunarKittyy/Telescope/discussions/categories/q-a) with the name of the app that doesn't list Telescope.

{% <pictures> %}
{{ <picture src="steps/copy-diagnostics.webp" alt="The About card in settings with the Copy button next to Diagnostics marked" /> }}
{% </pictures> %}
