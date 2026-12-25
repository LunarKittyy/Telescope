+++
title = "Use an old laptop or tablet as a webcam: Telescope"
description = "Use another laptop, a tablet or a Chromebook as a webcam on Linux or Windows through its browser, with nothing to install on it."
weight = 4

[extra]
nav = "Another laptop or tablet"
group = "Set up"
hint = "Stream from its browser with nothing to install on it"
h1 = "Another laptop or tablet as a webcam"
lede = "Anything with a camera and an up-to-date browser can stream to Telescope. There's nothing to install on it."
next = ["guides/pick-telescope-in-your-app.md", "guides/several-cameras.md", "reference/sources.md"]
covers = ["rust/crates/link/web", "rust/crates/link/src/browser"]
checked = "48c6c1683"
+++

{% <needs> %}
**You need**

- A computer with Linux or Windows
- The laptop or tablet, on the same network

On an Android tablet, [the phone app](@/guides/phone-webcam-linux.md#phone) gives you more control over the camera. For an iPad see [the iPhone guide](@/guides/iphone-webcam.md).
{% </needs> %}

## Get Telescope on your computer {#computer .step}

Install it and set up the virtual camera, which is what other apps see as a webcam. The [Linux guide](@/guides/phone-webcam-linux.md#package) and the [Windows guide](@/guides/phone-webcam-windows.md) have those steps. Skip the parts about the phone app.

## Pick Browser camera {#pick-source .step}

In Telescope, open the source picker at the top left and choose **Browser camera**. A code appears in the **Browser camera** card in the main window.

{% <pictures> %}
{{ <picture src="steps/list-browser-camera.webp" alt="The source picker with Browser camera outlined" /> }}
{% </pictures> %}

Browser camera is in the picker from the start. If you've removed it, add it again with **Add a source**{{ <button_icon name="plus" /> }}.

## Open the page {#open .step}

On a tablet, scan the code. On a laptop, press **Copy**{{ <button_icon name="copy" /> }} on the card and send yourself the link.

The browser warns that the connection isn't private. That's expected. Your computer made the security certificate itself and nobody else vouches for it. The connection is still encrypted. In Chrome or Edge click **Advanced**, then **Proceed**. In Firefox click **Advanced**, then **Accept the Risk and Continue**.

{% <trouble> %}
The page won't load
: Check that both are on the same network and that your computer's firewall lets through port 7481. See [The browser camera doesn't work](@/troubleshooting/browser-camera.md).
{% </trouble> %}

## Start it {#start .step}

Press **Start** on the page and let it use the camera and microphone. The picture shows up in Telescope.

Leave the page open with the screen on. Resolution (480p to 1080p) and frame rate (15 to 30) are on the **Browser camera** card in Telescope.

{% <upcoming version="5.5.0"> %}
To use it again later, open the **Link** from the card on that device and bookmark it. It still works after a restart of Telescope and connects as the same camera with its settings. Anyone who has it can send video to your computer.

If the browser can zoom that camera, the page has a **Zoom** slider under the picture. The browser may ask to let the page move the camera, which covers zoom.
{% </upcoming> %}

## Pick Telescope in your app {#pick .step}

Choose **Telescope** as the camera in Discord, Zoom, OBS or whatever you're using. [Pick Telescope in your app](@/guides/pick-telescope-in-your-app.md) shows where the menu is.
