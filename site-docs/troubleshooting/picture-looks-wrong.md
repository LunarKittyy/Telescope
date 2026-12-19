+++
title = "The picture is black or looks wrong: Telescope"
description = "A black, blank, frozen, mirrored or upside down picture, or wrong colours."
weight = 7

[extra]
nav = "The picture is black or looks wrong"
group = "While streaming"
hint = "Black, frozen, mirrored or the wrong colours"
h1 = "The picture is black or looks wrong"
lede = "What you see in the other app is the clue."
covers = ["docs/troubleshooting.md", "docs/features/effects.md", "rust/crates/outputs/src"]
checked = "8ca8eafdf"
+++

{% <first> %}
## It shows the wait screen or a blank picture {#blank}

- Telescope has to be running and streaming. Click **Start streaming**.
- On Linux, pick **Telescope** in the app, not **OBS Virtual Camera**. That one stays blank until OBS sends to it.
- If a browser tab or app had the camera open before you started, quit it fully and open it again.
{% </first> %}

## The picture is mirrored {#mirrored}

Most video call apps mirror your own preview, and others see you the right way round. To flip the picture itself use **Mirror** on the **Transforms** card. **Mirror** on the wait screen is for apps that flip it.

## It's sideways or upside down {#rotated}

Turn **Auto-rotate** on the **Transforms** card on, or pick the angle yourself.

## The colours are wrong {#colours}

Check **White balance** on the **Camera** card (set it back to **Auto**), and whether a filter or **Colour grading** is on. Each card has a Reset button in its header.

## A webcam or capture card shows black {#capture}

Check the camera's HDMI output is clean (no menus on top) and set to a resolution the capture card accepts, then pick that resolution on the **Webcam** card.

## The window or effects look wrong on Windows {#graphics}

Open **Video** in Settings, set **Graphics API** to **DirectX 12 first** and restart.

"No graphics card Telescope can use"
: Hardware acceleration has nothing to work with. Telescope still decodes Light on the processor.

"Telescope switched graphics card"
: The last start closed while opening the card, or it couldn't draw the window. Telescope uses another one, or the processor, until 3 starts or a day have passed, then tries it again. A driver update also gives it another go.

{% <fold title="Forget the skipped card now"> %}
Delete `gpu_skipped.json` from Telescope's settings folder (`%APPDATA%\Telescope` on Windows, `~/.config/telescope` on Linux) and start Telescope again. If the card keeps failing, the wait doubles each time, up to 48 starts or 16 days.
{% </fold> %}

Telescope uses the other graphics card
: Pick it under **Graphics card** in **Video** settings and restart. With **Automatic**, Windows' own setting decides (**Settings**, **System**, **Display**, **Graphics**). With no setting there, or **Let Windows decide**, Telescope takes the high performance card. **Power saving** keeps everything on the integrated one.

{% <fold title="Making Windows convert the picture on the graphics card"> %}
With no effects on, Windows converts the picture on the processor. Set the variable `TELESCOPE_PLAIN_ON_CARD` to `1` (`setx TELESCOPE_PLAIN_ON_CARD 1`) to use the card. On some cards that uses more processor, not less.
{% </fold> %}

## Controls are greyed out {#greyed}

See [missing lenses and controls](@/troubleshooting/missing-lenses-and-controls.md).

Still stuck? [Report it](@/troubleshooting/report-a-bug.md).
