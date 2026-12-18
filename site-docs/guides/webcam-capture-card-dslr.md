+++
title = "Use a webcam, capture card or DSLR with Telescope"
description = "Use a USB webcam, an HDMI capture card or an older DSLR over USB as a camera in Telescope."
weight = 4

[extra]
nav = "Webcam, capture card or DSLR"
group = "Set up"
hint = "Cameras that plug into the computer"
h1 = "Use a webcam or camera"
lede = "Cameras plugged into your computer work in Telescope like a phone does, with every effect. Pick the section for yours."
next = ["guides/look-better-on-calls.md", "guides/several-cameras.md", "guides/colour-grading.md", "reference/sources.md"]
covers = ["docs/features/sources.md"]
checked = "e4e9dc258"
+++

{% <needs> %}
**You need**

- Telescope with its virtual camera set up, which is what other apps see as a webcam. The [Linux guide](@/guides/phone-webcam-linux.md#package) and the [Windows guide](@/guides/phone-webcam-windows.md) have those steps
- Your camera and the cable or capture card it connects with
{% </needs> %}

Which one is yours? A camera with a USB webcam mode goes under **USB webcam**. If it has a clean HDMI output, a capture card usually gives the best picture. An older DSLR with neither can stream its live view over USB.

<!-- Picture wanted: the list at the top of the window with a webcam, a capture card and a DSLR in it. -->

## USB webcam {#webcam}

1. Plug it in. It shows up in the device list at the top left under its own name, with nothing to add.
2. Pick it and click **Start streaming**.
3. In your call app, choose **Telescope** as the camera and your webcam's own microphone as the mic. Telescope doesn't pass that mic through.

Resolution, frame rate and whatever the webcam lets you change (exposure, white balance, focus, zoom and so on) are on the **Webcam** card in the main window. Telescope saves them for each camera.

{% <trouble> %}
It isn't in the list
: Check that another app can see it. On Linux your user also needs access to `/dev/video*`, usually through the `video` group. Virtual cameras are left out on purpose.

The camera is reported as in use
: Close the camera in the other app, including a browser tab with a call. Telescope starts as soon as it's free.

The lights flicker or show bands
: Change anti-flicker on the **Webcam** card to match your mains, 50 or 60 Hz.
{% </trouble> %}

## Capture card {#capture-card}

An HDMI capture card looks like a webcam to the computer. This works for any camera with a clean HDMI output, meaning a picture without the buttons and numbers from its screen.

1. Connect the camera to the card with HDMI and plug the card into the computer.
2. Turn the camera on and switch off the on-screen information in its HDMI settings.
3. Pick the card in the device list and click **Start streaming**.
4. Choose **Telescope** as the camera in your app.

Exposure and focus stay on the camera itself.

## DSLR {#dslr}

Many mirrorless cameras and some DSLRs have a USB webcam mode. If yours does, switch it on and follow [USB webcam](#webcam). Older DSLRs can still stream their live view over USB, with a small picture (about 640 pixels wide) at around 30 fps. On Linux there's nothing to install. On Windows this works with Nikon and Canon cameras in PTP mode, and hasn't been tried on real cameras yet.

1. Plug the camera in with a USB cable and switch live view on. On a Nikon, set the dial to **M**, or you can't change settings from the computer.
2. It shows up in the device list next to the webcams. Pick it.
3. Click **Start streaming**.

The **Webcam** card shows what the camera lets you change right now, such as white balance, focus, aperture and exposure compensation. ISO and shutter speed aren't offered during live view.

{% <trouble> %}
The camera shows up as a drive
: Unmount it in your file manager and start the stream again.

It never shows up
: Some cameras only offer their memory card over USB and can't stream. On Linux your user also needs access to the camera's USB device, which most distros set up for you.

The mirror clicks now and then
: The camera ends live view every few minutes and Telescope starts it again. You lose about a second of picture and the stream carries on.
{% </trouble> %}

Other makes such as Sony, Fuji and Panasonic need a webcam mode or a capture card. A DSLR can also be used to [take photos from your computer](@/guides/things-to-try.md#take-photos-with-a-dslr-from-your-computer). Tried one on Windows? [Reports are welcome](https://github.com/LunarKittyy/Telescope/discussions/categories/q-a).
