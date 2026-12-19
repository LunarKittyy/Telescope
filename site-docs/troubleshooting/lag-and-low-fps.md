+++
title = "Lag, freezes or a low frame rate: Telescope"
description = "Lag, stutter, freezes, dropped frames or 30 fps instead of 60. Slow Wi-Fi."
weight = 6

[extra]
nav = "Lag, freezes, low frame rate"
group = "While streaming"
hint = "When the picture can't keep up"
h1 = "Lag, freezes or a low frame rate"
lede = "Slow Wi-Fi is behind most of it. Try these from the top."
covers = ["rust/crates/link/src", "rust/crates/media/src"]
checked = "8ca8eafdf"
+++

{% <first> %}
## Use the cable, or the Light format {#cable}

- **Plug the phone in.** Telescope uses the cable whenever it's in. It needs `adb` and [USB debugging](@/guides/usb-debugging.md). See [USB](@/reference/connection.md#usb).
- **Set Format to Light.** Heavy sends several times more data.
- **Move closer to the router**, or use 5 GHz. Telescope shows a note when a weak signal or 2.4 GHz is the cause.
{% </first> %}

## Ask the phone for less {#lower}

- Set **Bitrate**{{ <button_icon name="gauge" /> }} to **Dynamic**, all the way right. It backs off when the connection is too slow.
- Lower the resolution or the frame rate.
- On Heavy, lower **JPEG quality**{{ <button_icon name="gem" /> }}.

## Light freezes for a moment now and then on Wi-Fi {#udp}

Try **Dynamic** bitrate or USB first. Then try **UDP on Wi-Fi** in Settings, on the **Streaming**{{ <button_icon name="bolt" /> }} tab. It's experimental. It skips lost packets instead of waiting for them, and on some networks it stutters more.

## The frame rate is stuck at 30 with 60 picked {#sixty}

Some phones keep their faster modes for their own camera app. They accept 60 and then give other apps 30. Telescope can't change that. Rates a lens doesn't offer at all are greyed out.

To check, click **Copy diagnostics** while streaming and look for the "Camera did" line. It reads 33.4 ms with range [60, 60] on these phones.

## Effects make it choppy {#effects}

Background and Auto framing cost the most. Switch off the one you don't need, or turn on **Power-saving effects** under **Video**{{ <button_icon name="video" /> }} in Settings. **Hardware acceleration** helps with Light on a supported graphics card.

**Adjusting** in the top bar means Telescope is holding something back to run smoothly. Click it to see what and why.

## A webcam is choppy {#webcam}

- Lower the resolution or frame rate on the **Webcam** card.
- In dim light many webcams slow down for a brighter picture. More light helps, or switch off **Slow down in the dark** on the card (darker picture, full frame rate).
- A webcam sharing a USB hub with busy devices can run out of bandwidth. Plug it straight into the computer.

## None of this helped {#ask}

[Camera and quality](@/reference/camera.md#format-and-bandwidth) explains every setting on this page. Copy the diagnostics while the stream is lagging and [report it](@/troubleshooting/report-a-bug.md).
