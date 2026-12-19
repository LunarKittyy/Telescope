+++
title = "Why some phone lenses and controls don't show up: Telescope"
description = "A lens, ISO, shutter or focus is missing or greyed out. Telephoto, ultra-wide, macro."
weight = 10

[extra]
nav = "Missing lenses and controls"
group = "Features"
hint = "What your phone shares with other apps"
h1 = "Which lenses and controls your phone shares"
lede = "Phone makers choose what apps other than their own camera app get. Telescope shows what your phone hands over."
covers = ["docs/device-compatibility.md", "android/app/src/main/kotlin/com/telescope"]
checked = "8ca8eafdf"
+++

{% <first> %}
## A control is greyed out {#greyed}

The lens you're on doesn't support it. Some front cameras and telephoto lenses have no manual exposure or white balance. Hover **Full manual control** or **Limited manual control** on the **Camera** card to see what the lens can do. Switching to another lens may bring it back.
{% </first> %}

## A lens is missing {#lens}

Telescope asks Android for its cameras, including the separate lenses behind a combined one, and lists what it gets. If the phone has a lens but apps can't open it, Telescope can't either. Some phones keep the telephoto or macro lens for their own camera app. [Tested phones](@/reference/tested-phones.md) shows what people have found.

## Brightness is greyed out {#brightness}

It only works while **Exposure** is on **Auto**.

## Hold is greyed out {#hold}

The lens can't lock automatic exposure either.

## Zoom and Pan are greyed out on the Transforms card {#zoom}

Auto framing is moving them. Switch it off on its card and your own zoom and pan return.

## Everything in the phone's Preview is greyed out {#preview}

The computer is running an older Telescope that doesn't accept changes from the phone. Update it, so both sides match.

## A webcam isn't in the list {#webcam-list}

- **Webcams** has to be on in **Plugins**, and the camera has to work in another app.
- On Linux your user needs access to `/dev/video*`, usually through the `video` group.
- A camera that only offers H.264, or another format Telescope can't read, is left out. So are virtual cameras, like OBS Virtual Camera.
- On Windows a camera that only newer-style (Media Foundation) apps can open, like a phone through Phone Link, isn't listed either.

{% <upcoming version="5.4.0"> %}
Also check its eye isn't crossed out in the **Sources** tab.
{% </upcoming> %}

## A webcam setting does nothing {#webcam}

Some webcams list a setting they ignore, or only take it in some modes. Pan and tilt usually only move once you've zoomed in, and exposure time only works with **Exposure** on **Manual**. **Reset** restores the camera's defaults.

## Help others {#report}

If your phone isn't on [the list](@/reference/tested-phones.md), or it's wrong, a report there helps the next person. [Help out](@/help-out.md) says how.
