+++
title = "Effects and overlays: Telescope"
description = "Fun pack, VHS, clones, Cinema tools, QR codes, teleprompter and name tag."
weight = 5

[extra]
nav = "Effects and overlays"
group = "Picture"
hint = "Fun pack, Cinema tools, QR codes and name tags"
h1 = "Effects and overlays"
lede = "Fun effects, looks and things drawn over the picture. Each one is off until you switch it on in Settings, under **Plugins**. Press **Restart now** afterwards."
describes = "5.4"
next = ["reference/colour.md", "reference/photos.md", "guides/things-to-try.md"]
covers = ["rust/crates/effects/src/fun_*", "rust/crates/effects/src/cinema*", "rust/crates/effects/src/mosh.rs", "rust/crates/effects/src/qr_reader*", "rust/crates/effects/src/notes*", "rust/crates/effects/src/name_tag*"]
checked = "48c6c1683"
+++

## Fun pack {#fun-pack}

One **Effect** picker with all the toys below. It's under **Look**.

{{ <shot src="fun-poster.webp" alt="The picture in the green Game Boy look, with the Fun pack picker" /> }}

Clone party
: Copies you into the picture after a three second countdown. Move and add another, up to eight. With the vision download your outline is found for you. Without it, take a shot of the empty room first.

Invisibility cloak
: Take a shot of the empty room, step back in and you're gone. A plain wall that isn't the colour of your clothes works best. The vision download gives cleaner edges.

Light painting
: Bright things leave trails. Wave a torch or a phone screen in a dark room. **Trails** sets how long they stay and **Brightness** how bright a light has to be.

Slit-scan
: Each band of the picture shows a little later than the one before, which bends anything that moves. **Spread** sets how many frames that covers.

Stick figure
: Draws you as a stick figure on the empty room, or on paper. Needs the vision download.

Retro looks
: **Game Boy**, **1998 webcam**, **VHS**, **CRT** and **ASCII**, with no settings.

Datamosh
: Movement smears over the old picture. **Smear** repeats the movement up to three more times and **Clean up** brings back a clear picture.

  {% <fold title="When Datamosh doesn't work"> %}
  It needs the stream format set to **Light** and doesn't work with the browser camera. On phones that refresh the picture gradually it heals within about a second and looks more like a flicker.
  {% </fold> %}

The shot of the empty room isn't saved. Take it again after the phone moves.

{% <upcoming version="5.5.0"> %}
An effect stays on its camera when you select another one. Each camera has its own empty room, clones and light trails. The empty room and the clones also stay when the stream restarts, until you close Telescope.

After you zoom or flip the picture, the empty room and the clones no longer match it and aren't used. They work again when you go back to the old view.

**Stick figure** has been removed.
{% </upcoming> %}

## Cinema tools {#cinema-tools}

Helps you judge focus and exposure while you set the camera by hand. What it draws shows only on your preview, never in apps. It's under **Preview tools**.

Focus peaking
: Outlines what's sharp in red, green, blue or white.

Zebras
: Stripes on parts about to clip to white, from 95% brightness. **Zebras from** under Video in Settings moves that between 70 and 100%.

False colour
: Paints the picture by brightness: purple and blue for too dark, green for middle grey, pink for skin, yellow for nearly clipped and red for clipped. Well exposed areas in between turn grey.

Guides
: **Thirds**, **Centre cross**, a **4 × 4** grid or the **Golden ratio**.

Scope
: A histogram, waveform, RGB parade or vectorscope in the corner. The vectorscope has a line for skin tones.

Level
: The horizon, read from the phone's motion sensors. Line it up with the two marks and it turns green. The numbers show the tilt and how far the camera looks up or down. It follows your flip and rotation and needs an up-to-date phone app.

Peaking colour, sensitivity and scope size are under Video in Settings.

## QR codes {#qr-codes}

Reads a QR code you show to the camera and copies what's in it. Switch on **QR code reader** under **Preview tools**. Its card is called **QR codes**.

Wi-Fi codes
: The password goes to the clipboard, or the network's name if it has none.

Links and text
: Copied as they are.

After reading
: The code gets a green outline on the preview. You also get a notification, which **Notify me when a code is read** turns off.

The same code again
: Not copied until it's been out of view for a few seconds.

{% <fold title="Nothing lands on the clipboard on Linux"> %}
On Wayland a window in the background may not be allowed to change the clipboard. Click **Copy** on the card instead.
{% </fold> %}

## Teleprompter {#teleprompter}

Shows your notes next to the lens. Type on the **Teleprompter** card and **Send to phone**{{ <button_icon name="send_phone" /> }} puts the text in big letters right under the front camera. It's under **On screen**.

Needs
: The front camera, the phone facing you and matching versions of both apps.

Moving through
: Each line is one step for **Next** and **Previous**, which can go on keys or a presenter clicker. **Auto** scrolls at your **Speed** after **Play**. **By hand** moves only with **Next**, **Previous** or a drag on the text on the phone.

Text size
: Changes on the phone straight away. Edits to the text show after you send again.

Saved sets
: You can save a few sets of notes on the card, named after their first line.

The phone's screen stays on, black behind the text. With the phone sideways in a holder, the text sits next to the lens. On the phone, Back closes the notes until you send again, and stopping the stream removes them.

{% <fold title="The notes don't appear"> %}
An app can only open a screen on Android while it's in front. Open Telescope on the phone when the card shows that it's needed. With Preview open on the phone, the notes wait until you close it.
{% </fold> %}

## Name tag {#name-tag}

Puts your name and pronouns in a corner, with a smaller second line for something like your role. Each camera can have its own tag or none. It's under **On screen**.

Style
: **Bar**, **Pill**, **Light** or **Shadow**.

Position and size
: Click a corner or the bottom centre in the small frame. Size follows the height of the picture and looks the same at 720p and 4K.

Presets
: Save the tag too, for example on in one and off in another.

Scripts
: Names in any script work. Arabic and Hebrew start from the right.

Long text
: Cut off with "…".

Mirroring
: Mirroring the picture doesn't mirror the text. If it looks backwards in your own view of a call, the call app is mirroring your self view. Others see it right.

{% <fold title="The tag sits oddly on a different canvas shape"> %}
The tag is added before the picture is fitted to the **Canvas size**. A different shape puts it in the corner of the picture, not of the canvas. A low resolution on a big canvas also makes the text a bit soft.
{% </fold> %}
