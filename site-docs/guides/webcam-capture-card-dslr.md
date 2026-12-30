+++
title = "Use a webcam, capture card or DSLR with Telescope"
description = "Use a USB webcam, an HDMI capture card or an older DSLR over USB as a camera in Telescope."
weight = 6

[extra]
nav = "Webcam, capture card or DSLR"
group = "Set up"
hint = "Cameras that plug into the computer"
h1 = "Use a webcam or camera"
lede = "Cameras plugged into your computer work in Telescope like a phone does, with every effect. Pick the section for yours."
next = ["guides/dslr-webcam.md", "guides/straighten-a-webcam.md", "guides/several-cameras.md", "reference/sources.md"]
covers = ["rust/crates/outputs/src/webcam*"]
checked = "48c6c1683"
+++

{% <needs> %}
**You need**

- Telescope with its virtual camera set up, the part other apps see as a webcam ([Linux](@/guides/phone-webcam-linux.md#package) or [Windows](@/guides/phone-webcam-windows.md) steps)
- Your camera and the cable or capture card it connects with
{% </needs> %}

Which one is yours?

- A camera with a USB webcam mode, or a plain webcam: [USB webcam](#webcam)
- A camera with a clean HDMI output, which usually gives the best picture: [Capture card](#capture-card)
- A DSLR or mirrorless camera without a capture card: [Over USB](@/guides/dslr-webcam.md)

## USB webcam {#webcam}

1. Plug it in. It shows up in the source picker at the top left under its own name, with nothing to add.
2. Pick it and click **Start streaming**{{ <button_icon name="play" /> }}.
3. In your call app, choose **Telescope** as the camera and your webcam's own microphone as the mic. Telescope doesn't pass that mic through.

{% <pictures> %}
{{ <picture src="steps/list-webcam.webp" alt="The source picker with a USB camera outlined" /> }}
{% </pictures> %}

Resolution, frame rate and whatever the webcam lets you change (exposure, white balance, focus, zoom and so on) are on the **Webcam** card in the main window. Telescope saves them for each camera.

{{ <shot src="steps/webcam-usb.webp" alt="The Webcam card with resolution, frame rate, exposure, white balance and focus settings" /> }}

{% <trouble> %}
It isn't in the source picker
: Check that another app can see it. On Linux your user also needs access to `/dev/video*`, usually through the `video` group. Virtual cameras are left out on purpose.

The camera is reported as in use
: Close the camera in the other app, including a browser tab with a call. Telescope starts as soon as it's free.

The lights flicker or show bands
: On Linux, change anti-flicker on the **Webcam** card to match your mains, 50 or 60 Hz. Telescope can't set it on Windows yet. A shutter speed of 1/50 or 1/60 can help there if your webcam has manual exposure.

  {% <upcoming version="5.5.0"> %}
  On Windows, some cameras now let Telescope set anti-flicker too.
  {% </upcoming> %}
{% </trouble> %}

## Capture card {#capture-card}

An HDMI capture card looks like a webcam to the computer. This works for any camera with a clean HDMI output, meaning a picture without the buttons and numbers from its screen.

1. Connect the camera to the card with HDMI and plug the card into the computer.
2. Turn the camera on and switch off the on-screen information in its HDMI settings.
3. Pick the card in the source picker and click **Start streaming**{{ <button_icon name="play" /> }}.
4. Choose **Telescope** as the camera in your app.

Exposure and focus stay on the camera itself.

## DSLR or mirrorless camera over USB {#dslr}

Cameras with a USB webcam mode work like a [USB webcam](#webcam). Many older Nikon and Canon cameras can send their live view over the USB cable. [Without a capture card](@/guides/dslr-webcam.md) has the steps for both.
