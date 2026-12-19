+++
title = "Lag, freezes or a low frame rate: Telescope"
description = "Lag, stutter, freezes, dropped frames or 30 fps instead of 60. Slow Wi-Fi."
weight = 6

[extra]
nav = "Lag, freezes, low frame rate"
group = "While streaming"
hint = "When the picture can't keep up"
h1 = "Lag, freezes or a low frame rate"
lede = "Try these from the top. The first ones fix the most."
covers = ["docs/troubleshooting.md", "rust/crates/link/src", "rust/crates/media/src"]
checked = "8ca8eafdf"
+++

{% <first> %}
## Use the cable, or the Light format {#cable}

- **Plug the phone in.** USB avoids the Wi-Fi altogether. You need `adb` and USB debugging, see [USB](@/reference/connection.md#usb).
- **Set Format to Light** in Telescope. Heavy sends several times more data.
- **Move closer to the router**, or use 5 GHz. Telescope shows a note when a weak signal or 2.4 GHz is the cause.
{% </first> %}

## Then lower what you're asking for {#lower}

- Set **Bitrate** to **Dynamic**, so it backs off when the connection can't keep up.
- Lower the resolution or the frame rate.
- On Heavy, lower **JPEG quality**.

## Light freezes for a moment now and then on Wi-Fi {#udp}

A busy network loses a packet and everything behind it waits for the resend. Try **Dynamic** bitrate or USB first. **UDP on Wi-Fi**, in Settings on the **Streaming** tab, is experimental and worth a try. It can also stutter more.

## The frame rate is stuck at 30 with 60 picked {#sixty}

Some phones keep their faster modes for their own camera app. They accept 60 and then give other apps 30. Telescope can't change that. Rates a lens doesn't offer at all are greyed out.

**Copy diagnostics** while streaming shows it: the "Camera did" line reads 33.4 ms with range [60, 60].

## Effects make it choppy {#effects}

Background and Auto framing cost the most. Switch off the one you don't need, or turn on **Power-saving effects** under **Video** in Settings. **Hardware acceleration** helps with Light on a supported graphics card.

The top bar shows **Adjusting** when Telescope is holding something back to stay smooth. Click it to see what, and why.

## A webcam is choppy {#webcam}

- Lower the resolution or frame rate on the **Webcam** card.
- In dim light many webcams slow down for a brighter picture. More light helps, or switch off **Slow down in the dark** on the card (darker picture, full frame rate).
- A webcam sharing a USB hub with busy devices can run out of bandwidth. Plug it straight into the computer.

## Back to setup {#back}

[Camera and quality](@/reference/camera.md#format-and-bandwidth) explains every setting here. Still stuck? [Report it](@/troubleshooting/report-a-bug.md). Copy the diagnostics while the stream is running.
