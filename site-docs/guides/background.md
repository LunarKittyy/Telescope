+++
title = "Blur or replace your background: Telescope"
description = "Blur the room behind you or replace it, with or without a green screen."
weight = 7

[extra]
nav = "Blur or replace the background"
group = "Picture and sound"
hint = "With or without a green screen"
h1 = "Blur or replace your background"
lede = "Hide a messy room behind a blur or a picture. It runs on the computer and works with any phone, a webcam or a browser."
meta = "Set up [your camera](@/guides/_index.md) first and get a picture in the window."
next = ["guides/look-better-on-calls.md", "guides/colour-grading.md", "reference/framing.md"]
covers = ["rust/crates/effects/src/background.rs", "rust/crates/effects/src/chroma_key.rs"]
checked = "cf78e81a2"
+++

## Pick the way that fits {#pick .step}

**Background** needs nothing but your camera
: Blurs the room or puts a picture there. Edges and hair are good (better with High quality). It works the computer harder and downloads something once (about 47 MB on Linux, 28 MB on Windows).

**Chroma key** needs a green or blue screen
: Swaps the screen for a colour or a picture. Edges are sharper if the screen is lit evenly, it's much easier on the computer and there's nothing to download.

Neither one is a privacy tool. The room can still show for a moment or at the edges.

## Background: switch it on {#background .step}

1. Open Settings, go to the Plugins tab and switch on **Background** under **Look**
2. Let it download what it needs, the first time only
3. On the Background card pick **Blur** or **Picture**. For a picture, choose a PNG, JPEG, WebP or BMP file

{{ <shot src="chroma-poster.webp" alt="The camera picture with the room behind blurred" /> }}

**Edges** makes the outline around you softer or harder.

{% <trouble> %}
My hair or hands get cut off
: Switch on **High quality cutout** on the card. It's a second download (about 25 MB on Linux, 20 MB on Windows) and uses more of the processor. Better light on you also helps.

It's greyed out or won't download
: It needs a 64-bit Intel or AMD computer.
{% </trouble> %}

## Or use a green screen {#chroma-key .step}

1. Hang the screen and light it as evenly as you can
2. Switch on **Chroma key** under **Look** in the Plugins tab of Settings
3. Under **Screen** pick **Green** or **Blue**. If your screen is another shade, pick **Picked** and click the screen in the preview
4. Choose a **Colour** or a **Picture** to go behind you
5. Raise **Tolerance** until the creases disappear. Lower it if bits of you vanish. **Spill** takes the green glow off your skin

<!-- Picture wanted: a green screen behind someone, next to the result. -->

Every setting is in [Framing and background](@/reference/framing.md).
