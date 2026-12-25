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
checked = "48c6c1683"
+++

{% <first> %}
## Use the cable, or the Light format {#cable}

- **Plug the phone in.** Telescope uses the cable whenever it's in. It needs `adb` and [USB debugging](@/guides/usb-debugging.md), except over the [USB link](@/reference/linux.md#usb-link) on Linux. See [USB](@/reference/connection.md#usb).
- **Set Format to Light.** Heavy sends several times more data.
- **Move closer to the router**, or use 5 GHz. Telescope shows a note when a weak signal or 2.4 GHz is the cause.

{% <pictures> %}
{{ <picture src="steps/format-light.webp" alt="The Stream output card with Light picked and outlined" caption="Light on the Stream output card" /> }}
{{ <picture src="steps/usb-allow.webp" alt="The phone's question about USB debugging with Allow outlined" caption="The question when you plug the phone in" /> }}
{% </pictures> %}
{% </first> %}

## Ask the phone for less {#lower}

- Set **Bitrate**{{ <button_icon name="gauge" /> }} to **Dynamic**, all the way right. It backs off when the connection is too slow.
- Lower the resolution or the frame rate.
- On Heavy, lower **JPEG quality**{{ <button_icon name="gem" /> }}.

{% <pictures> %}
{{ <picture src="steps/bitrate-dynamic.webp" alt="The Stream output card on Light with the bitrate slider all the way right, at Dynamic" caption="Dynamic on Light" /> }}
{{ <picture src="steps/jpeg-quality.webp" alt="The Stream output card on Heavy with the JPEG quality slider at 85 %" caption="JPEG quality on Heavy" /> }}
{% </pictures> %}

## Light freezes for a moment now and then on Wi-Fi {#udp}

Try **Dynamic** bitrate or USB first. Then try **UDP on Wi-Fi** in Settings, on the **Streaming**{{ <button_icon name="bolt" /> }} tab. It's experimental. It skips lost packets instead of waiting for them, and on some networks it stutters more.

{% <upcoming version="5.5.0"> %}
**UDP on Wi-Fi** is on by default with the bitrate on **Auto** or **Dynamic**. If Light still freezes, switch it off and compare.
{% </upcoming> %}

{% <pictures> %}
{{ <picture src="steps/udp-switch.webp" alt="The Streaming settings with the UDP on Wi-Fi switch outlined" /> }}
{% </pictures> %}

## The frame rate is stuck at 30 with 60 picked {#sixty}

Some phones keep their faster modes for their own camera app. They accept 60 and then give other apps 30. Telescope can't change that. Rates a lens doesn't offer at all are greyed out.

To check, click **Copy** next to **Diagnostics** in **Updates & About**{{ <button_icon name="download" /> }} while streaming and look for the "Camera did" line. It reads 33.4 ms with range [60, 60] on these phones.

{% <pictures> %}
{{ <picture src="steps/copy-diagnostics.webp" alt="The Updates & About page with the Copy button next to Diagnostics outlined" /> }}
{% </pictures> %}

## Effects make it choppy {#effects}

Background and Auto framing cost the most. Switch off the one you don't need, or turn on **Power-saving effects** under **Video**{{ <button_icon name="video" /> }} in Settings. **Hardware acceleration** helps with Light on a supported graphics card.

{% <pictures> %}
{{ <picture src="steps/power-saving.webp" alt="The Video settings with the Power-saving effects switch outlined" /> }}
{% </pictures> %}

**Adjusting** in the header bar means Telescope is holding something back to run smoothly. Click it to see what and why.

{% <upcoming version="5.5.0"> %}
**Lighter stream** in that list means the computer couldn't keep up with the resolution or FPS you picked. **Use what I picked** sends them anyway until you close Telescope.
{% </upcoming> %}

{% <upcoming version="5.6.0"> %}
**Lighter cameras** means the computer or the network couldn't carry all your cameras. The less important ones are smaller until it can. Stop a camera you don't need or connect a phone with a cable to make some room.
{% </upcoming> %}

## A webcam is choppy {#webcam}

- Lower the resolution or frame rate on the **Webcam** card.
- In dim light many webcams slow down for a brighter picture. More light helps, or switch off **Slow down in the dark** on the card (darker picture, full frame rate).
- A webcam sharing a USB hub with busy devices can run out of bandwidth. Plug it straight into the computer.

## None of this helped {#ask}

[Camera and quality](@/reference/camera.md#format-and-bandwidth) explains every setting on this page. Copy the diagnostics while the stream is lagging and [report it](@/troubleshooting/report-a-bug.md).
