+++
title = "Why some phone lenses and controls don't show up: Telescope"
description = "A lens, ISO, shutter or focus is missing or greyed out. Telephoto, ultra-wide, macro."
weight = 10

[extra]
nav = "Missing lenses and controls"
group = "Features"
hint = "What your phone shares with other apps"
h1 = "Which lenses and controls your phone shares"
lede = "Phone makers decide which lenses and controls other apps get. Telescope shows everything your phone shares with it."
covers = ["docs/device-compatibility.md", "android/app/src/main/kotlin/com/telescope"]
checked = "8ca8eafdf"
+++

{% <first> %}
## A lens is missing {#lens}

Some phones reserve the ultra-wide, telephoto or macro lens for their own camera app. Telescope can't open a lens the phone doesn't share.

Look for yours on [Tested phones](@/reference/tested-phones.md) to see what others have found.

{% <pictures> %}
{{ <picture src="steps/lenses-three.webp" alt="The Camera card with buttons for a 13, 24 and 113 mm lens" caption="This phone shares three lenses" /> }}
{{ <picture src="steps/lenses-one.webp" alt="The Camera card with a single button for a 24 mm lens" caption="This one only shares its main lens" /> }}
{% </pictures> %}
{% </first> %}

## A control is greyed out {#greyed}

Try another lens. Some front cameras and telephoto lenses have no manual exposure or white balance. Hover **Full manual control** or **Limited manual control** on the **Camera** card to see what the current lens can do.

{% <pictures> %}
{{ <picture src="steps/camera-manual.webp" alt="The Camera card with Exposure on Manual and the ISO and shutter dials active" caption="A back camera with manual exposure" /> }}
{{ <picture src="steps/camera-hold.webp" alt="The Camera card for a front camera, with Hold in place of Manual and the dials greyed out" caption="A front camera that only has Hold" /> }}
{% </pictures> %}

Brightness
: Only works while **Exposure** is on **Auto**.

Hold
: This lens can't lock the automatic exposure, focus or white balance.

Zoom and Pan on the **Transforms** card
: Auto framing is moving them. Switch it off on its card to use your own zoom and pan.

## Everything in the phone's Preview is greyed out {#preview}

The computer has an older Telescope that doesn't accept changes from the phone. Update it to the same version.

## A webcam isn't in the list {#webcam-list}

- **Webcams** has to be on in **Plugins**{{ <button_icon name="plug" /> }}, and the camera has to work in another app.
- On Linux your user needs access to `/dev/video*`, usually through the `video` group.
- A camera that only offers H.264, or another format Telescope can't read, is left out. So are virtual cameras, like OBS Virtual Camera.
- On Windows a camera that only newer-style (Media Foundation) apps can open, like a phone through Phone Link, isn't listed either.

You may have hidden it too:

{% <upcoming version="5.4.0"> %}
Open Settings{{ <button_icon name="sliders" /> }}, go to **Sources** and click the crossed-out eye{{ <button_icon name="eye_off" /> }} next to the webcam.

{% <pictures> %}
{{ <picture src="steps/sources-eye-off.webp" alt="The Sources page in settings with the crossed-out eye next to a hidden webcam marked" /> }}
{% </pictures> %}
{% </upcoming> %}

## A webcam setting does nothing {#webcam}

Some webcams list a setting and ignore it. Others only take it in one mode. Pan and tilt usually need some zoom first and exposure time needs **Exposure** on **Manual**. **Reset**{{ <button_icon name="reset" /> }} restores the camera's defaults.

{% <pictures> %}
{{ <picture src="steps/webcam-manual.webp" alt="The Webcam card with Manual marked in the Light part and the exposure time slider greyed out under Auto" /> }}
{% </pictures> %}

## Your phone isn't on the list {#report}

[Tell me how it does](@/help-out.md#phones), even if all you tried was one stream. It helps the next person with the same phone.
