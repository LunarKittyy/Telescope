+++
title = "Colour grade a webcam or camera live: Telescope"
description = "Colour grade a live camera with wheels, curves and .cube LUT files."
weight = 11

[extra]
nav = "Colour grade your picture"
group = "Picture and sound"
hint = "A first grade, then LUT files"
h1 = "Colour grade your picture live"
lede = "Change the colours while you stream and every app gets the graded picture. It works with a phone, a webcam, a camera or a browser."
meta = "Set up [your camera](@/guides/_index.md) first and get a picture in the window."
next = ["guides/look-better-on-calls.md", "guides/presets-and-shortcuts.md", "reference/colour.md"]
covers = ["rust/crates/effects/src/colour_grading.rs", "rust/crates/effects/src/cube.rs"]
checked = "cf78e81a2"
+++

## Get the camera right first {#camera .step}

Set exposure and white balance under **Camera** so the picture is neither too dark nor tinted. A grade works on top of what the camera sends and can't bring back detail that's burnt out.

## Switch Colour grading on {#switch-on .step}

To switch it on, click the settings button{{ <button_icon name="sliders" /> }} next to **Start streaming** and open **Plugins**{{ <button_icon name="plug" /> }}. Turn on **Colour grading** under **Look** then press **Restart now** in the bar at the bottom. A running stream stops for a few seconds. After that its card is in the window. It needs no download.

{{ <shot src="grading-poster.webp" alt="The Colour grading card with its four colour wheels next to the picture" /> }}

## Try Auto {#auto .step}

While streaming, press **Auto**{{ <button_icon name="sparkle" /> }} at the top of the card. The colours are worked out from about a second of the picture. The first time it asks to download the part that finds faces, for natural skin.

{% <trouble> %}
The button reads **Looks fine**
: There was nothing to correct. Carry on by hand.
{% </trouble> %}

## Grade by hand {#wheels .step}

On **Primaries** there are four wheels:

- **Lift** changes the dark parts.
- **Gamma** changes the middle.
- **Gain** changes the bright parts.
- **Offset** changes everything.

Drag a wheel towards a colour to push the picture that way and use the slider under it to make that part lighter or darker. A small move goes a long way. Double-click anything to reset it.

Switch on **Compare** to see the picture before and after, side by side. Only your preview is split.

## Load a LUT {#lut .step}

A LUT is a ready-made look in a `.cube` file. Go to **LUT**, pick your file and use **Strength** to tone it down.

To take your look into video editing or other software, **Export grade…** saves all of it, LUT included, as a `.cube` file.

## Save the look {#save .step}

Grades are remembered for each phone. To switch between looks, save [a preset](@/reference/camera.md#presets) for each one. The switch at the top of the card turns the grade off without losing it.

Curves, vibrance and the filters are in [Colour grading and filters](@/reference/colour.md).
