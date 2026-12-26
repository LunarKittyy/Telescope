+++
title = "Rotate or straighten a webcam picture: Telescope"
description = "Fix a webcam picture that's upside down, crooked or too wide on Linux and Windows, for Discord, Zoom, OBS and other apps."
weight = 10

[extra]
nav = "Rotate or straighten a webcam picture"
group = "Picture and sound"
hint = "For a camera that's upside down, crooked or too wide"
h1 = "Rotate or straighten a webcam picture"
lede = "For a webcam that hangs upside down, stands crooked or shows too much of the room. The other apps get the corrected picture. It works the same with a phone."
next = ["guides/look-better-on-calls.md", "guides/desk-and-whiteboard.md", "reference/camera.md", "reference/framing.md"]
covers = ["rust/crates/effects/src/transforms.rs", "rust/crates/effects/src/desk.rs", "rust/crates/effects/src/sheet.rs"]
checked = "c1d20cc8e"
+++

{% <needs> %}
**You need**

- Telescope with your camera streaming. For a webcam, [plug it in and pick it](@/guides/webcam-capture-card-dslr.md#webcam)
- **Telescope** picked as the camera in your call app. Picking the webcam itself there shows the uncorrected picture
{% </needs> %}

## Upside down or on its side {#rotate}

On the **Transforms** card on the left, click **180°** for a camera that hangs upside down. **90°** and **270°** are for one on its side.

{% <pictures> %}
{{ <picture src="steps/rotate-180.webp" alt="The Transforms card with the 180° button outlined" /> }}
{% </pictures> %}

{% <trouble> %}
Text is backwards
: **Upside down** on the same card flips the picture like a mirror. Switch it off and use **180°**. Check that **Mirror** is off too.

There are black bars left and right
: A picture on its side is tall and apps expect a wide one. Pick a portrait **Canvas size** under **Video**{{ <button_icon name="video" /> }} in Settings.
{% </trouble> %}

## Crooked or looking from the side {#straighten}

**Desk mode** is made for paper. It also straightens anything else you put its four corners around.

1. Click the settings button{{ <button_icon name="sliders" /> }} next to **Start streaming** and open **Plugins**{{ <button_icon name="plug" /> }}. Turn on **Desk and document mode** under **Camera**, then press **Restart now** at the bottom.
2. Start the stream. On the **Desk mode** card on the left, press **Mark the sheet**{{ <button_icon name="corners" /> }}.
3. Drag the four corners on the preview into a box that's as tilted as your room looks. A door frame or a shelf is a good line to follow. What's outside the box is cut off.
4. Press **Done**.

{% <pictures> %}
{{ <picture src="steps/straighten-box.webp" alt="A crooked picture of a plush moth on a chair with a tilted box around it and a handle on each corner" caption="The box follows the tilt" /> }}
{{ <picture src="steps/straighten-done.webp" alt="The same moth upright, filling the picture" caption="After Done" /> }}
{% </pictures> %}

For a camera that looks from the side, put the corners on something flat that should be a rectangle, like a poster or a window.

{% <trouble> %}
It's as crooked as before or worse
: Press **Mark the sheet again**. The box has to lean the same way as the room.

There are bars around the picture
: Your box isn't as wide as the picture. Mark a wider one, or set **Shape** to **Fill**. **Fill** stretches the picture if the box has another shape.

Faces look too wide or too narrow
: Set **Shape** to **Auto**, then use the two sliders below it.

It's still upside down
: Desk mode only fixes a tilt. Use **180°** first and mark the box after that.
{% </trouble> %}

## Too much of the room {#crop}

Drag the zoom slider{{ <button_icon name="zoom" /> }} on the **Transforms** card, or scroll over the preview. Then drag the preview to choose the part that shows.

To cut off one side only, use the box from [Desk mode](#straighten) and leave it level.

A webcam only has so many pixels and cropping enlarges what's left. Pick its highest **Resolution** on the **Webcam** card before you crop far in.

{% <trouble> %}
Zoom is greyed out
: **Auto framing** is moving the picture. Switch it off on its card.
{% </trouble> %}

## Use it again {#again}

Telescope saves all of this for each camera. If the camera moves, mark the box again. To switch between two crops, save each one as a [preset](@/guides/presets-and-shortcuts.md).
