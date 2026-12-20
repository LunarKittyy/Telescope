+++
title = "Colour grading and filters: Telescope"
description = "Lift, gamma and gain wheels, curves, LUT files, vibrance, denoise, sharpen and filters."
weight = 4

[extra]
nav = "Colour grading and filters"
group = "Picture"
hint = "Wheels, curves, LUTs and filters"
h1 = "Colour grading and filters"
lede = "Everything that changes the look of the picture. Both run on the computer and work with any phone, a webcam or a browser."
describes = "5.4"
meta = "Looking for steps? [Colour grade your picture](@/guides/colour-grading.md) has them."
next = ["guides/colour-grading.md", "reference/effects.md", "reference/camera.md"]
covers = ["rust/crates/effects/src/colour_grading.rs", "rust/crates/effects/src/cube.rs", "rust/crates/effects/src/filters.rs"]
checked = "cf78e81a2"
+++

## Colour grading {#colour-grading}

Switch it on in Settings, under **Plugins**{{ <button_icon name="plug" /> }} (**Look**), then press **Restart now** to get its card. Each phone has its own grade, saved in presets. The switch at the top of the card turns it off without losing it, and a double-click resets any wheel, slider or curve.

Primaries
: Four wheels. **Lift** is the shadows, **Gamma** the midtones, **Gain** the highlights and **Offset** all of it. Drag a wheel towards a colour and use the slider under it for the level.

Sliders
: Temperature and Tint, Contrast with its Pivot, Saturation, Vibrance, Shadows and Highlights. Shadows and Highlights change only the darker or brighter parts.

Vibrance{{ <button_icon name="sparkle" /> }}
: Like Saturation but pushes dull colours more than strong ones and goes easy on skin. Drag it left to calm loud colours.

Auto{{ <button_icon name="sparkle" /> }}
: Sets Temperature, Tint, Gamma, Gain, Lift, Contrast, Highlights and Saturation from about a second of the picture. You need to be streaming. It asks to download the face finder the first time. **Looks fine** means nothing needed fixing.

Curves
: The RGB curves (together, or red, green and blue on their own), Hue vs sat and Hue vs hue. On the last two, pulling a hue up gives it more colour or turns it towards the next hue. Click to add a point, double-click a point to remove it.

  {% <fold title="Using the wheels and curves with a keyboard"> %}
  Arrows move a wheel's dot and Home centres it. In a focused curve, **[** and **]** pick a point, arrows move it and Delete removes it.
  {% </fold> %}

LUT
: A `.cube` file on top of the grade, 1D or 3D with up to 65 points a side, with a Strength slider. **Export grade…** saves the whole grade, LUT included, as a 33 or 65 point `.cube`.

Compare{{ <button_icon name="compare" /> }}
: Splits your preview with the ungraded picture left of the line. Apps always get the graded one.

Keys
: Each wheel, slider, Compare, the switch and the LUT strength can go on a [keyboard shortcut](@/reference/desktop-app.md).

## Filters {#filters}

The basic filters of a photo editor. Switch **Filters** on in Settings, under **Plugins**{{ <button_icon name="plug" /> }} (**Look**), then press **Restart now**. A filter at 0 is off and costs nothing. The switch at the top of the card sets them all aside. Each phone has its own settings and presets save them. No download needed, except for skin smoothing.

Denoise
: Smooths noise without touching the edges. **Over time** also averages still parts of the picture with the frames before, which cleans up a dim room far better than blurring. Moving things are left out to avoid ghosts.

Dehaze
: Takes the washed-out look off a dirty lens, a window behind you or a cheap camera.

Skin smoothing
: Softens skin and leaves eyes, brows, hair and edges sharp. It needs the [vision download](@/reference/framing.md#the-vision-download).

Sharpen
: **Amount**, **Radius** and a **Threshold** that leaves flat areas like skin and walls alone.

Clarity
: Adds contrast to mid-sized detail to make a flat picture less flat. Below 0 it softens.

Vignette
: Darkens the corners, or lightens them below 0, with a **Size** and a **Roundness**.

Glow and Film grain
: A soft bloom around bright parts, and grain that moves every frame.

{% <fold title="Order and performance"> %}
Denoise, dehaze, skin smoothing, clarity and sharpen happen before Colour grading. Vignette, glow and grain come after it and aren't graded. They run on the graphics card and move to the processor while something like a game keeps the card busy.

**Camera** has the phone's own sharpening and noise reduction. Use one or the other, since sharpening twice looks worse than once.
{% </fold> %}
