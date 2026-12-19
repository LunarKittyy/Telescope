+++
title = "Use an iPhone as a webcam on Linux or Windows: Telescope"
description = "Use an iPhone, iPad, tablet or another laptop as a webcam through its browser. iOS, Safari, browser camera."
weight = 3

[extra]
nav = "iPhone, tablet or laptop"
group = "Set up"
hint = "Stream from its browser with nothing to install on it"
h1 = "Your iPhone as a webcam"
lede = "There's no Telescope app for iPhone. The iPhone streams from its own browser instead, and the same works with an iPad, a tablet or another laptop."
next = ["guides/pick-telescope-in-your-app.md", "guides/several-cameras.md", "guides/look-better-on-calls.md", "reference/sources.md"]
covers = ["rust/crates/link/web", "rust/crates/link/src/browser"]
checked = "e4e9dc258"
+++

{% <needs> %}
**You need**

- A computer with Linux or Windows
- An iPhone, iPad or anything else with an up-to-date browser
- Both on the same network, usually your Wi-Fi

The video goes straight from one to the other. Nothing passes through a server on the internet.
{% </needs> %}

## Get Telescope on your computer {#computer .step}

Install it and set up the virtual camera, which is what other apps see as a webcam. The [Linux guide](@/guides/phone-webcam-linux.md#package) and the [Windows guide](@/guides/phone-webcam-windows.md) have those steps. Skip the parts about the phone app.

## Pick Browser camera {#pick-source .step}

In Telescope, open the device list at the top left and choose **Browser camera**. A code appears in the **Browser camera** card in the main window.

{% <pictures> %}
{{ <picture src="steps/list-browser-camera.webp" alt="The list at the top left of the window with Browser camera outlined" /> }}
{% </pictures> %}

{% <upcoming version="5.4.0"> %}
The list is called the source picker. Browser camera is in it from the start. If you've removed it, add it again with **Add a source**{{ <button_icon name="plus" /> }}.
{% </upcoming> %}

## Open the page on the iPhone {#open .step}

Point the iPhone's camera at the code and open the link.

Safari warns that the connection isn't private. That's expected. Your computer made the security certificate itself and nobody else vouches for it. The connection is still encrypted. To get past the warning:

- **Safari:** tap **Show Details**, then **visit this website**.
- **Chrome:** tap **Advanced**, then **Proceed**.

{% <pictures> %}
{{ <picture src="steps/safari-details.webp" alt="A drawing of Safari's warning with Show Details outlined" caption="In Safari, first" /> }}
{{ <picture src="steps/safari-visit.webp" alt="A drawing of the details with the link visit this website outlined" caption="In Safari, then" /> }}
{% </pictures> %}

{% <trouble> %}
The page won't load
: Check that the iPhone is on the same network as the computer, and that the computer's firewall lets through port 7481. If that port was taken, the link on the card shows the one in use. See [The browser camera doesn't work](@/troubleshooting/browser-camera.md).

The camera can't scan the code
: Press **Copy**{{ <button_icon name="copy" /> }} on the card and send yourself the link.
{% </trouble> %}

## Tap Start {#start .step}

Tap **Start** on the page and let it use the camera and microphone. Telescope starts streaming and the picture shows up on your computer.

{{ <shot src="steps/browser-page.webp" alt="The page in the phone's browser, with a short note and a Start button at the bottom" /> }}

Leave the page open with the screen on. Switching apps or locking the phone pauses the camera until you return to the page.

## Pick Telescope in your app {#pick .step}

Choose **Telescope** as the camera in Discord, Zoom, OBS or whatever you're using. [Pick Telescope in your app](@/guides/pick-telescope-in-your-app.md) shows where the menu is.

## What you can do from the page {#page}

Black screen
: Turns the page black while the camera carries on, which saves battery on OLED screens. Double tap to get the page back. An iPhone plays a black video in its own player instead, and closing the player returns you to the page.

Light
: Turns on the flash where the browser allows it, which is mostly Chrome on Android. With the front camera you get a white screen to light your face.

Flip camera
: Switches between cameras, on devices with more than one.

## What you don't get {#limits}

The browser camera can't change lenses, exposure, focus or zoom from the computer the way [the Android app](@/reference/camera.md) can. Resolution (480p to 1080p) and frame rate (15 to 30) are on the **Browser camera** card. Effects on the computer work as usual, and the phone's mic works with the **Microphone** card.

## Other ways with an iPhone {#other}

Camera apps made by other people are another route.

{% <upcoming version="5.4.0"> %}
Two apps made by other people can send an iPhone's picture to Telescope. Both are Lab plugins in Telescope (early versions that may change) and they're on by default. Neither gives you camera controls from the computer.

- [LensLink](https://github.com/MyNamesEMurray/LensLink) sends the picture and the phone's mic over Wi-Fi or a USB cable. Open it on the iPhone, then in Telescope choose **Add a source**{{ <button_icon name="plus" /> }} and **iPhone with LensLink**. The [sources page](@/reference/sources.md#lenslink) has the rest.
- [Moblin](https://github.com/eerimoq/moblin) sends the picture only, over a USB cable. In Telescope choose **Add a source**{{ <button_icon name="plus" /> }} and **iPhone with Moblin**. The [sources page](@/reference/sources.md#moblin) has the Moblin settings it needs and the way without a cable.
{% </upcoming> %}
