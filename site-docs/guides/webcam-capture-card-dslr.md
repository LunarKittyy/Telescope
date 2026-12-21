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
next = ["guides/look-better-on-calls.md", "guides/several-cameras.md", "guides/colour-grading.md", "reference/sources.md"]
covers = ["rust/crates/outputs/src/webcam*"]
checked = "6beabcc61"
+++

{% <needs> %}
**You need**

- Telescope with its virtual camera set up, the part other apps see as a webcam ([Linux](@/guides/phone-webcam-linux.md#package) or [Windows](@/guides/phone-webcam-windows.md) steps)
- Your camera and the cable or capture card it connects with
{% </needs> %}

Which one is yours?

- A camera with a USB webcam mode, or a plain webcam: [USB webcam](#webcam)
- A camera with a clean HDMI output, which usually gives the best picture: [Capture card](#capture-card)
- An older DSLR with neither, streaming its live view over USB: [DSLR](#dslr)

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
{% </trouble> %}

## Capture card {#capture-card}

An HDMI capture card looks like a webcam to the computer. This works for any camera with a clean HDMI output, meaning a picture without the buttons and numbers from its screen.

1. Connect the camera to the card with HDMI and plug the card into the computer.
2. Turn the camera on and switch off the on-screen information in its HDMI settings.
3. Pick the card in the source picker and click **Start streaming**{{ <button_icon name="play" /> }}.
4. Choose **Telescope** as the camera in your app.

Exposure and focus stay on the camera itself.

## DSLR {#dslr}

Many mirrorless cameras and some DSLRs have a USB webcam mode. If yours does, switch it on and follow [USB webcam](#webcam).

Older DSLRs can still stream their live view over USB, with a small picture (about 640 pixels wide) at around 30 fps.

On Linux there's nothing to install. On Windows this works with Nikon and Canon cameras in PTP mode.

1. Plug the camera in with a USB cable and switch live view on. On a Nikon, set the dial to **M**, or you can't change settings from the computer.
2. It shows up in the source picker next to the webcams. Pick it.
3. Click **Start streaming**{{ <button_icon name="play" /> }}.

The **Webcam** card shows what you can change on the camera right now, such as white balance, focus, aperture and exposure compensation. ISO and shutter speed aren't offered during live view.

{{ <shot src="steps/webcam-dslr.webp" alt="The Webcam card for a DSLR, with a near to far focus slider, a Focus button, aperture, exposure and white balance" /> }}

{% <trouble> %}
The camera shows up as a drive
: Unmount it in your file manager and start the stream again.

It never shows up
: Some cameras only offer their memory card over USB and can't stream. On Linux your user also needs access to the camera's USB device, which most distros set up for you.

The mirror clicks now and then
: The camera ends live view every few minutes and Telescope starts it again. You lose about a second of picture and the stream carries on.
{% </trouble> %}

Other makes such as Sony, Fuji and Panasonic need a webcam mode or a capture card.

A DSLR can also be used to [take photos from your computer](@/guides/things-to-try.md#take-photos-with-a-dslr-from-your-computer).

Tried one on Windows? [Reports are welcome](https://github.com/LunarKittyy/Telescope/discussions/categories/q-a).
