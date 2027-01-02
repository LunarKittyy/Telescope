+++
title = "Blur or replace your background: Telescope"
description = "Blur the room behind you or replace it, with or without a green screen."
weight = 10

[extra]
nav = "Blur or replace the background"
group = "Picture and sound"
hint = "With or without a green screen"
h1 = "Blur or replace your background"
lede = "Hide a messy room behind a blur or a picture."
meta = "Set up [your camera](@/guides/_index.md) first and get a picture in the window."
next = ["guides/look-better-on-calls.md", "guides/colour-grading.md", "reference/framing.md"]
covers = ["rust/crates/effects/src/background.rs", "rust/crates/effects/src/chroma_key.rs"]
checked = "48c6c1683"
+++

## Pick the way that fits {#pick .step}

**Background**
: Needs nothing but your camera. Blurs the room or puts a picture there. Edges and hair are good (better with High quality). It works the computer harder and can need a download.

**Chroma key**
: Needs a green or blue screen. Swaps the screen for a colour or a picture. Edges are sharper if the screen is lit evenly, it's much easier on the computer and there's nothing to download.

Neither one is a privacy tool. The room can still show for a moment or at the edges.

## Background: switch it on {#background .step}

1. To switch it on, click the settings button{{ <button_icon name="sliders" /> }} next to **Start streaming** and open **Plugins**{{ <button_icon name="plug" /> }}. Turn on **Background** under **Look**.
2. Press **Restart now** in the bar at the bottom. A running stream stops for a few seconds.
3. If the card shows a **Download** button, click it. That's only the first time.
4. On the Background card pick **Blur** or **Picture**. For a picture, choose a PNG, JPEG, WebP or BMP file.

{% <pictures> %}
{{ <picture src="steps/background-blur.webp" alt="The Background card with Blur outlined" /> }}
{% </pictures> %}

**Edges**{{ <button_icon name="edges" /> }} makes the outline around you softer or harder.

{% <upcoming version="5.5.0"> %}
Background works without a download and takes far less of the processor on a computer with a graphics card. The outline flickers far less than before and follows you when you move, lie down or turn the phone. The colour of the wall behind you shows far less in your hair. Keep the camera still for the best result.

If a bed, pillow or chair next to you stays sharp, set **Cutout** on the card to **Strict**. Less of the furniture shows then but the outline flickers more than with **Steady** and a hand can go missing. **High quality** in the same place replaces the High quality cutout switch.

**Picture** has 18 backgrounds to pick from, like a bookshelf, a rainy window and northern lights. Pictures you open yourself stay in the same list, up to 15.
{% </upcoming> %}

{% <trouble> %}
My hair or hands get cut off
: Switch on **High quality cutout** on the card. It's a second download (about 25 MB on Linux, 20 MB on Windows) and uses more of the processor. Better light on you also helps.

It's greyed out or won't download
: The download is only for 64-bit Intel and AMD computers.
{% </trouble> %}

## Or use a green screen {#chroma-key .step}

1. Hang the screen and light it as evenly as you can.
2. To switch it on, click the settings button{{ <button_icon name="sliders" /> }} next to **Start streaming** and open **Plugins**{{ <button_icon name="plug" /> }}. Turn on **Chroma key** under **Look** then press **Restart now** in the bar at the bottom. A running stream stops for a few seconds.
3. Under **Screen** pick **Green** or **Blue**. If your screen is another shade, pick **Picked** and click the screen in the preview.
4. Choose a **Colour** or a **Picture** to go behind you.
5. Raise **Tolerance**{{ <button_icon name="sliders" /> }} until the creases disappear. Lower it if bits of you vanish. **Spill**{{ <button_icon name="tint" /> }} takes the green glow off your skin.

{% <pictures> %}
{{ <picture src="steps/chroma-screen.webp" alt="The Chroma key card with the Green, Blue and Picked buttons outlined" /> }}
{% </pictures> %}

{{ <shot src="steps/green-screen.webp" alt="A plush moth in front of a lilac paper backdrop, with most of the paper already swapped for a picture of a planet" /> }}

Every setting is in [Framing and background](@/reference/framing.md).
