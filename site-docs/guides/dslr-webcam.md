+++
title = "Use a DSLR or mirrorless camera as a webcam without a capture card"
description = "Use a Nikon, Canon or other DSLR or mirrorless camera as a webcam over USB on Linux and Windows, without a capture card."
weight = 6

[extra]
nav = "DSLR without a capture card"
group = "Set up"
hint = "A DSLR or mirrorless camera over USB"
h1 = "A DSLR or mirrorless camera as a webcam without a capture card"
lede = "Telescope can take the picture from a camera over its USB cable. Newer cameras have a webcam mode for that and many older Nikon and Canon ones work through live view."
next = ["guides/webcam-capture-card-dslr.md", "guides/pick-telescope-in-your-app.md", "guides/background.md", "reference/sources.md"]
covers = ["rust/crates/outputs/src/webcam_capture*", "rust/crates/outputs/src/webcams*"]
checked = "cd7dcb73c"
+++

{% <needs> %}
**You need**

- Telescope with its virtual camera set up, the part other apps see as a webcam ([Linux](@/guides/phone-webcam-linux.md#package) or [Windows](@/guides/phone-webcam-windows.md#driver))
- The camera's USB cable. Some cables only charge and can't carry a picture
- A charged battery or a mains adapter, as live view drains batteries quickly
{% </needs> %}

## See if your camera has a webcam mode {#webcam-mode .step}

Look for a USB setting in the camera's menu. Sony calls it **USB Streaming** and Fujifilm **USB Webcam**. On other makes, look for a similar name.

If it's there, switch it on. The picture is sharper that way and any make works, on Linux and Windows.

Without a webcam mode it depends on the make.

| | Linux | Windows |
|---|---|---|
| Nikon and Canon | Live view over USB | Live view over USB, with the camera in PTP mode if it has a choice |
| Other makes | Some work. Plug it in and see if it's listed | Needs a webcam mode or a [capture card](@/guides/webcam-capture-card-dslr.md#capture-card) |

Live view is a small picture, about 640 pixels wide at around 30 fps. That's fine for a small window in a call. For a sharp full screen you need the webcam mode or a capture card.

## Plug it in {#plug-in .step}

1. Turn the camera on and connect the USB cable. There's nothing to install on Linux or Windows.
2. For live view on a Nikon, turn the dial to **M**. In other modes you can't change its settings from the computer.
3. Set the camera's auto power off to the longest time it has.

## Pick it and start {#start .step}

1. Open the source picker at the top left of Telescope and click your camera's name.
2. Click **Start streaming**{{ <button_icon name="play" /> }} at the top right.
3. In your call app, choose **Telescope** as the camera. For sound, pick another microphone there. The camera's own isn't passed on.

{% <trouble> %}
It isn't in the source picker
: Try another USB cable first. If the camera's USB setting is on mass storage, change it to PTP. Some cameras only share their memory card over USB and can't stream.

Telescope shows that something else has the camera mounted as a drive
: Unmount it in your file manager and start the stream again. This happens on Linux.

The picture stops for a second now and then
: The camera ends live view every few minutes and Telescope starts it again. You can hear the mirror click.
{% </trouble> %}

## Change its settings {#settings .step}

The **Webcam** card has what the camera lets a computer change right now. In live view that can be focus, aperture, exposure compensation and white balance. Set ISO and shutter speed on the camera before you start.

{{ <shot src="steps/webcam-dslr.webp" alt="The Webcam card for a DSLR, with a near to far focus slider, a Focus button, aperture, exposure and white balance" /> }}

Drag the focus slider towards **Near** or **Far**, or press **Focus** to let the camera focus once.

You can also [take photos from the computer](@/guides/things-to-try.md#take-photos-with-a-dslr-from-your-computer).

If you've used a DSLR on Windows, [tell me how it went](https://github.com/LunarKittyy/Telescope/discussions/categories/q-a).
