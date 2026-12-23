+++
title = "The picture is black or looks wrong: Telescope"
description = "A black, blank, frozen, mirrored, sideways or upside down picture, or wrong colours."
weight = 7

[extra]
nav = "The picture is black or looks wrong"
group = "While streaming"
hint = "Black, frozen, mirrored or the wrong colours"
h1 = "The picture is black or looks wrong"
lede = "Look for what you see in the other app or in Telescope."
covers = ["rust/crates/outputs/src", "rust/crates/core/src/gpu_marker.rs"]
checked = "6beabcc61"
+++

{% <first> %}
## It shows the wait screen or a blank picture {#blank}

- Click **Start streaming**{{ <button_icon name="play" /> }} in Telescope. Other apps only get a picture while it streams.
- On Linux pick **Telescope** in the app, not **OBS Virtual Camera**. That one is blank until OBS sends a picture to it.
- Quit the other app fully and open it again if it was open before you started.

{% <pictures> %}
{{ <picture src="steps/wait-screen.webp" alt="Telescope's logo with the text Waiting for camera" caption="The wait screen. Telescope isn't streaming yet" /> }}
{{ <picture src="steps/pick-not-obs.webp" alt="A camera menu with Telescope picked and OBS Virtual Camera greyed out" caption="The right camera in the other app" /> }}
{% </pictures> %}
{% </first> %}

## The picture is mirrored {#mirrored}

Most call apps only mirror your own preview. Others see you the right way round. Switch on **Mirror**{{ <button_icon name="mirror" /> }} on the **Transforms** card if they don't.

{% <pictures> %}
{{ <picture src="steps/mirror.webp" alt="The Transforms card with the Mirror button outlined" /> }}
{% </pictures> %}

## It's sideways or upside down {#rotated}

Set **Auto-rotate**{{ <button_icon name="auto_rotate" /> }} on the **Transforms** card to **Any way**, or pick the angle above it.

{% <pictures> %}
{{ <picture src="steps/auto-rotate.webp" alt="The Transforms card with Any way outlined in the Auto-rotate row" /> }}
{% </pictures> %}

## The colours are wrong {#colours}

Set **White balance**{{ <button_icon name="thermometer" /> }} on the **Camera** card back to **Auto**. Then check whether a filter or **Colour grading** is on. The Reset button{{ <button_icon name="reset" /> }} in a card's header sets that card back to default.

{% <pictures> %}
{{ <picture src="steps/white-balance-auto.webp" alt="The Camera card with Auto outlined in the White balance row" /> }}
{% </pictures> %}

{% <upcoming version="5.5.0"> %}
If only one app shows them wrong:

- **OBS on Windows:** open the camera's properties in OBS and set **Color Space** to **Default**.
- **OBS on Linux:** close other apps that read the camera. With a browser open too, the colours are right in the browser and a little off in OBS.
- **Firefox on Windows:** its greens come out a little too bright. Chrome and Edge show them right.
{% </upcoming> %}

## A webcam or capture card shows black {#capture}

Set the camera's HDMI output to a resolution the capture card accepts and pick the same one on the **Webcam** card. [Capture cards](@/guides/webcam-capture-card-dslr.md#capture-card) has the camera's other settings.

## The window or effects look wrong on Windows {#graphics}

Open **Video**{{ <button_icon name="video" /> }} in Settings, set **Graphics API** to **DirectX 12 first** and restart.

{% <pictures> %}
{{ <picture src="steps/graphics-api.webp" alt="The Video settings on Windows with the Graphics API menu outlined" /> }}
{% </pictures> %}

"No graphics card Telescope can use"
: Hardware acceleration has nothing to work with. Telescope still decodes Light on the processor.

"Telescope switched graphics card"
: Telescope closed while it was opening that card last time. It uses another card or the processor for 3 starts or a day, then tries the card again. Updating the graphics driver makes it try sooner.

Telescope uses the other graphics card
: Pick the right one under **Graphics card** in **Video**{{ <button_icon name="video" /> }} settings and restart. **Automatic** follows what Windows has set for Telescope (**Settings**, **System**, **Display**, **Graphics**) and takes the high performance card if there's nothing set.

{% <fold title="Forget the skipped card now"> %}
Delete `gpu_skipped.json` from Telescope's settings folder (`%APPDATA%\Telescope` on Windows, `~/.config/telescope` on Linux) and start Telescope again. The wait doubles each time the card fails again, up to 48 starts or 16 days.
{% </fold> %}

{% <fold title="Making Windows convert the picture on the graphics card"> %}
With no effects on, Windows converts the picture on the processor. Set the variable `TELESCOPE_PLAIN_ON_CARD` to `1` (`setx TELESCOPE_PLAIN_ON_CARD 1`) to use the card. Some cards use more processor that way.
{% </fold> %}

## None of this helped {#ask}

[Report it](@/troubleshooting/report-a-bug.md) with a screenshot of what the other app shows. For a setting you can't change see [missing lenses and controls](@/troubleshooting/missing-lenses-and-controls.md).
