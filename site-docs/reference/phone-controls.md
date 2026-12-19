+++
title = "Camera controls on the phone: Telescope"
description = "Zoom, focus and exposure from Preview in the phone app. Peaking, zebras, auto-rotate."
weight = 2

[extra]
nav = "Camera controls on the phone"
group = "Picture"
hint = "The same settings from Preview in the phone app"
h1 = "Camera controls on the phone"
lede = "Whoever holds the phone can change zoom, focus, exposure and white balance from Preview in the phone app."
describes = "5.3"
next = ["reference/camera.md", "guides/look-better-on-calls.md"]
covers = ["android/app/src/main/kotlin/com/telescope/PreviewControlsView.kt", "android/app/src/main/kotlin/com/telescope/PhoneCameraControls.kt", "android/app/src/main/kotlin/com/telescope/CogPanel.kt", "rust/crates/effects/src/transforms.rs"]
checked = "cf78e81a2"
+++

## Preview controls {#preview}

While you stream, Preview{{ <button_icon name="eye" app="phone" /> }} shows **EV**, **ISO**, **S** (shutter), **WB** and focus, plus a zoom pill with the lens stops. Without a stream it shows only the cog{{ <button_icon name="cog" app="phone" /> }}.

Rulers
: Tap a control to open its ruler and drag the dial. Tap elsewhere to close it. Shutter runs from slow on the left to fast on the right, and focus from ∞ to **Near**.

A (auto)
: Switches that control between auto and manual. Manual starts from what the picture shows now. On a lens you can't set by hand it reads **Hold** and freezes the automatic value. On **EV** it reads **Reset**.

White balance
: A **K** and **Tint** switch sits next to **A**. Double tap EV or Tint to reset it.

Zoom
: Tap a lens stop, or drag the pill to open an arc marked in millimetres. Let go near a stop and it settles on it. `1x` is the main lens. Zooming past a lens you picked on the computer sets the lens back to **Auto**. Preview also shows any extra crop set on the computer.

Flip camera{{ <button_icon name="flip_camera" app="phone" /> }}
: Hold the button beside the zoom pill for a second. **Hold to flip camera** in the cog turns this into one tap.

Tap to focus
: Tap the picture to focus and measure light there. Focus reads **Tap** until you press **A** for auto or drag the dial.

Back
: Closes what's open first, then Preview.

## With the computer {#with-the-computer}

Changes
: A change on either one shows on the other.

When they differ
: The computer wins. The phone shows a short message when the computer changes something.

Saving
: A change made on the phone isn't saved with the computer's settings.

Computer only
: Bitrate, frame rate, noise reduction and the like can only be changed there.

Greyed out
: If you see **Update Telescope on the computer**, update the desktop app.

## The cog {#cog}

Settings for this phone's Preview. They don't change the stream and are remembered.

Peaking{{ <button_icon name="peaking" app="phone" /> }}
: Outlines sharp edges in red.

Magnify while focusing{{ <button_icon name="magnify" app="phone" /> }}
: Zooms Preview about 5x while your finger is on the focus ruler.

Guides{{ <button_icon name="guides" app="phone" /> }}
: **Thirds**, **Centre cross** and **Safe area**.

Level{{ <button_icon name="level" app="phone" /> }}
: A line that follows the horizon and turns green when the phone is level.

Zebras{{ <button_icon name="zebra" app="phone" /> }}
: Stripes on anything brighter than 95% of white. On some phones they only show with the stream format set to **Heavy**.

  {% <upcoming version="5.4.0"> %}
  On Android 13 and newer, zebras show on **Light** as well.
  {% </upcoming> %}

Hand
: Moves the dial and **A** to suit your left or right thumb.

Picture
: **Fit** shows all of it, **Fill** crops to the screen.

Orientation
: **Auto**, **Portrait**, **Landscape left** or **Landscape right**. Only the phone's screen changes, and auto-rotate still works.

Close preview
: Ends Preview.

Without a stream the cog shows only **Picture**, **Orientation** and **Close preview**.

{% <upcoming version="5.4.0"> %}
A stream opening the camera closes the cog panel.
{% </upcoming> %}

None of these drawings reach the computer or your apps.

## Auto-rotate {#auto-rotate}

Preview doesn't rotate when you turn the phone, only its icons do. The computer knows how you hold it, and **Auto-rotate** under **Transforms** decides what to do, per camera.

Off
: Leaves the picture as it is.

Flip upside down
: The default. Turns the picture over when it would come out upside down.

Any way
: Turns it upright at every quarter turn. The picture changes shape while you stream.

It follows gravity, however you held the phone when you started. A flat phone leaves the last turn in place. A rotation you pick yourself is added on top. The picture catches up a few frames after the phone.
