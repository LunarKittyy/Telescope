+++
title = "Use an iPhone as a webcam on Linux or Windows: Telescope"
description = "Use an iPhone or iPad as a webcam on Linux or Windows with the free LensLink app or from its browser. iOS, Safari, USB cable."
weight = 3

[extra]
nav = "iPhone or iPad"
group = "Set up"
hint = "With the free LensLink app or from its browser"
h1 = "Your iPhone as a webcam"
lede = "There's no Telescope app for iPhone. Use a free camera app called LensLink or stream from the browser."
next = ["guides/pick-telescope-in-your-app.md", "guides/several-cameras.md", "guides/look-better-on-calls.md", "reference/sources.md"]
covers = ["rust/crates/link/web", "rust/crates/link/src/browser"]
checked = "48c6c1683"
+++

{% <needs> %}
**You need**

- A computer with Linux or Windows
- An iPhone or iPad
- Both on the same network, usually your Wi-Fi, or a USB cable for LensLink

The video goes straight from one to the other. Nothing passes through a server on the internet.
{% </needs> %}

## Get Telescope on your computer {#computer}

Install it and set up the virtual camera, which is what other apps see as a webcam. The [Linux guide](@/guides/phone-webcam-linux.md#package) and the [Windows guide](@/guides/phone-webcam-windows.md) have those steps. Skip the parts about the phone app.

## Pick a way {#ways}

| | LensLink app | Browser |
|---|---|---|
| **To install** | A free app from the App Store | Nothing |
| **Connection** | Wi-Fi or USB cable | Wi-Fi |
| **Lens and exposure** | In the app | Automatic, with a button for the front or back camera |

Try LensLink first. Somebody else makes the app and Telescope's support for it is an early version that may change. If it gives you trouble, use the browser. Both can send the phone's sound too.

## With the LensLink app {#lenslink}

1. Get [LensLink from the App Store](https://apps.apple.com/app/lenslink-camera/id6790673163), open it and start the camera.
2. In Telescope choose **Add a source**{{ <button_icon name="plus" /> }}, then **iPhone and iPad** and **LensLink**.
3. Press **Add** next to the iPhone under **Found on your network**. With a cable, plug it in, tap **Trust** if prompted, then press **Add** under **Plugged in**.
4. For sound, turn on **Send phone mic to OBS** in LensLink and the **Microphone** card in Telescope.

LensLink has its own controls for the lens, zoom and exposure.

{% <upcoming version="5.5.0"> %}
You can also change the lens, exposure, white balance, focus and resolution from Telescope, as far as your iPhone and LensLink version allow. [What you can change](@/reference/sources.md#lenslink).

Start the camera in LensLink to stream right away. Or tap **Arm Remote Start** and leave LensLink open on the screen. Start and Stop in Telescope then turn the camera on and off.
{% </upcoming> %}

{% <trouble> %}
The iPhone isn't in the list
: Check that LensLink is open with its camera running and that both are on the same network. The iPhone also has to allow **Local Network** for LensLink in its Settings. If it doesn't, type the iPhone's IP address.

It doesn't show up on the cable
: Unlock the iPhone and use a cable that carries data. LensLink has to be open on the screen. Windows needs Apple Devices or iTunes for this and Linux needs `usbmuxd`.

Telescope shows a message about the format
: Turn off HEVC, HDR and Log in LensLink.
{% </trouble> %}

## From the browser {#browser}

### Pick Browser camera {#pick-source}

In Telescope, open the source picker at the top left and choose **Browser camera**. A code appears in the **Browser camera** card in the main window.

{% <pictures> %}
{{ <picture src="steps/list-browser-camera.webp" alt="The source picker with Browser camera outlined" /> }}
{% </pictures> %}

Browser camera is in the picker from the start. If you've removed it, add it again with **Add a source**{{ <button_icon name="plus" /> }}.

### Open the page on the iPhone {#open}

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

### Tap Start {#start}

Tap **Start** on the page and let it use the camera and microphone. Telescope starts streaming and the picture shows up on your computer.

{{ <shot src="steps/browser-page.webp" alt="The page in the phone's browser, with a short note and a Start button at the bottom" /> }}

Leave the page open with the screen on. Switching apps or locking the phone pauses the camera. The page then shows that capture is paused, with a **Resume** button. Open the page again and tap it. If the picture keeps stopping, turn off Low Power Mode and set Auto-Lock to a longer time in the iPhone's Settings. [The browser camera doesn't work](@/troubleshooting/browser-camera.md#locked) has the steps.

{% <upcoming version="5.5.0"> %}
**Bookmark it.** Each camera has its own link, which works after Telescope restarts. On the card press **Copy**{{ <button_icon name="copy" /> }} next to **Link**, send it to the iPhone, open it and bookmark it. Safari may show the certificate warning once more, since this can be a different address from the one in the code. Anyone who has the link can send video to your computer.
{% </upcoming> %}

### What you can do from the page {#page}

Black screen
: Turns the page black while the camera carries on, which saves battery on OLED screens. Double tap to get the page back. An iPhone plays a black video in its own player instead, and closing the player returns you to the page.

Light
: Gives you a white screen to light your face with the front camera. The flash works if the browser allows it.

Flip camera
: Switches between the front and back camera.

{% <upcoming version="5.5.0"> %}
**Zoom.** A slider under the picture, if the browser lets the page zoom that camera.
{% </upcoming> %}

### What you don't get {#limits}

You can't change the lens, exposure, focus or zoom from the computer. Resolution (480p to 1080p) and frame rate (15 to 30) are on the **Browser camera** card. The phone's mic works with the **Microphone** card.

## Pick Telescope in your app {#pick}

Choose **Telescope** as the camera in Discord, Zoom, OBS or whatever you're using. [Pick Telescope in your app](@/guides/pick-telescope-in-your-app.md) shows where the menu is.

## If you already stream with Moblin {#moblin}

[Moblin](https://github.com/eerimoq/moblin) 34.2137.0 or newer can send its picture to Telescope over a USB cable, without sound. This is an early version too. Choose **Add a source**{{ <button_icon name="plus" /> }}, then **iPhone and iPad** and **Moblin**. The [sources page](@/reference/sources.md#moblin) has the Moblin settings it needs and the way without a cable.

{% <upcoming version="5.5.0"> %}
You can use its sound with the **Microphone** card.
{% </upcoming> %}
