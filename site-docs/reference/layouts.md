+++
title = "Several cameras and 3D: Telescope"
description = "Several cameras at once, One picture layouts, transitions and 3D from two phones."
weight = 8

[extra]
nav = "Several cameras and 3D"
group = "Sources and outputs"
hint = "One picture, its layouts and 3D from two phones"
h1 = "Several cameras and 3D"
lede = "Running more than one camera, putting them in one picture and making 3D from two phones."
describes = "5.4"
meta = "Looking for steps? [Several cameras in one picture](@/guides/several-cameras.md)."
next = ["guides/several-cameras.md", "reference/sources.md", "guides/presets-and-shortcuts.md"]
covers = ["rust/crates/shell/src/extra_cameras.rs", "rust/crates/effects/src/composite*", "rust/crates/effects/src/compositor*", "rust/crates/effects/src/stereo*"]
checked = "48c6c1683"
+++

## Several cameras at once {#several-cameras-at-once}

Click the plus button{{ <button_icon name="plus" /> }} next to **Stop** while streaming to add another phone, browser camera or webcam, up to four.

{% <upcoming version="5.5.0"> %}
**Cameras**{{ <button_icon name="grid" /> }} replaces the plus button. Pick a source for each virtual camera there and press **Start streaming** to start them all.

Up to nine cameras can run. The [fifth to ninth](@/guides/several-cameras.md) have no virtual camera of their own.
{% </upcoming> %}

Virtual cameras
: **Telescope** and **Telescope #2** to **#4**, one each. Adding them needs your password (Linux) or permission (Windows) once. A phone gets the same one as last time if it's free.

  {% <fold title="Removing them or keeping them after a restart"> %}
  **Extra cameras** under **Virtual camera & phone**{{ <button_icon name="phone" /> }} in Settings removes them. On Linux, **Load when the computer starts** brings them back after a restart.
  {% </fold> %}

Tiles
: A row shows every stream, its camera and whether it's live. Click one for its settings. The **x** stops that stream and **Stop** stops all of them.

Effects
: They belong to the camera you set them on.

Microphone
: One stream has it at a time, the first one started. To move it, click another tile and turn on **Phone mic**.

Limits
: With more than one stream there's no mic-only mode, the canvas size can't change and automatic stopping waits until all of them have stopped. Extra cameras use the **Canvas size** under **Video** (1920x1080 on Auto), with black bars for other shapes.

## Several cameras in one picture {#several-cameras-in-one-picture}

For apps that only take one camera. In Settings, under **Plugins**{{ <button_icon name="plug" /> }}, switch on **Several cameras in one picture** (under **Streaming**) and click **Restart now**. The switch on the **One picture** card turns it on and **Edit picture**{{ <button_icon name="pencil" /> }} opens the editor with a live preview.

{% <upcoming version="5.5.0"> %}
The card has no switch any more. In the **Cameras** window, pick **Several cameras in one picture** for **Telescope** to turn it on and a camera to turn it off. The pencil{{ <button_icon name="pencil" /> }} there opens the editor.
{% </upcoming> %}

Where it goes
: Out on the **Telescope** camera, whichever stream is using it. The other streams also go to their own cameras, for OBS scenes that use them one by one.

{% <upcoming version="5.5.0"> %}
A camera can also be only in the picture. It uses no virtual camera and stops when the picture is turned off, unless you have the editor open.
{% </upcoming> %}

Needs
: At least two of its streams running, or one with **Cut out** on. One that drops leaves the picture after 3 seconds and rejoins when it reconnects.

Pauses
: While nothing goes to **Telescope** or that camera is off.

Size and frame rate
: The canvas size, at the frame rate of the stream on **Telescope**.

{% <upcoming version="5.5.0"> %}
A layout can have nine cameras. **Grid** adds columns as it fills up. A version before 5.5 only shows the first four of a layout.
{% </upcoming> %}

### The editor {#editor}

Move
: Drag a stream, or nudge it with the arrow keys (Shift moves ten pixels). Edges snap to the picture and the other streams. Hold Ctrl to place it freely.

Resize
: Drag a corner or side to scale it. Shift stretches it and Alt crops the side you drag.

Zoom
: Scroll over a stream to zoom in, up to **Max zoom** under **Video**, and drag with the right mouse button to choose which part shows.

Streams list
: Front layer on top. The eye adds or removes a stream and the lock stops it being changed (clicks pass through it). Drag rows to reorder, or use **Send back** and **Bring forward**.

Picked stream
: **Place** takes exact X, Y, W and H in pixels. **Trade places with** swaps position, size and layer with another. **Crop in %** trims each side and **Reset crop** clears it. **Fit its shape** shows its real shape.

Looks
: Each stream can have a border and rounded corners, over a background colour or picture. **Cut out** shows only the person, using that stream's Background or Chroma key. Until there's a cut-out, the tile shows nothing. If it stays empty, look at the One picture card for the reason.

{% <upcoming version="5.5.0"> %}
The Streams list also has the cameras that aren't running, with the virtual camera each one uses or **Only here**. **Add a camera** adds up to nine in all. The trash button{{ <button_icon name="trash" /> }} on a camera that is only here and hidden stops it.
{% </upcoming> %}

### Layouts and transitions {#layouts}

In the editor, **Start from** lays out the running streams **Side by side**, **Big and small** or in a **Grid**. **Save as** saves a layout under a name, for you to pick on the card. A keyboard shortcut can switch to one, and a preset brings back the layout it was saved with without changing your saved ones. Choose **Leave the layout** in the preset to keep the current one.

{% <upcoming version="5.5.0"> %}
A new preset leaves the layout as it is. To have it bring one back, switch **Several cameras in one picture** on for it in **Edit presets**.

If a camera is already streaming, a preset, shortcut or layout you pick also starts the other cameras in that layout. Cameras that are off or unplugged are left out. You can see which in the **Cameras** window.
{% </upcoming> %}

Switching layouts plays the **Transition** from the card. **Length** is 0.1 to 3 seconds and **Easing** is **Springy**, **Smooth**, **Bouncy** or **Even**.

{% <upcoming version="5.5.0"> %}
Everything about layouts is in the editor. Clicking a layout opens it there, and **Show on Telescope** puts it on. Changes to the layout marked **On now** are seen at once. **Update** saves your changes. Clicking that layout again, or opening another one, drops them. **Undo** brings dropped changes and deleted layouts back until you close the window. Drag the rows to set the order the next and previous shortcuts follow.

**Show a layout as soon as it's clicked** makes a click switch the picture right away.

While the picture is on, the preview in the main window shows it, whichever camera you pick there. The cards still change the camera you picked.
{% </upcoming> %}

{% <fold title="What each transition does"> %}
- **Glide** moves tiles that are in both layouts to their new places while the rest fade.
- **Shuffle** moves them one after another, lifting them on the way. **Bounce** is a Glide where tiles land with small hops.
- **Crossfade**, **Slide**, **Push**, **Zoom** and **Wipe** mix the old picture with the new.
- **Iris** opens the new picture in a circle, **Curtain** from the middle sideways, **Blinds** in eight slats and **Dissolve** in small squares. **Pixelate** breaks both into big squares that shrink again.
- **Cut** switches at once.
{% </fold> %}

With **Motion** set to Reduced under **General** in Settings, every transition is a short crossfade. With motion off it's a cut. Changes made in the editor apply straight away.

### Auto director {#auto-director}

Switches layouts as people move. It's off by default.

Needs
: Two saved layouts and the download that finds people.

Switches when
: Hands stay in view of another camera for 3 seconds, such as yours on a desk. It picks the saved layout that shows that camera biggest.

Returns
: To the layout you picked, after 6 seconds without hands. Switches are at least 5 seconds apart.

You take over
: By picking a layout or opening the editor. It doesn't listen to audio.

## 3D from two phones {#3d-from-two-phones}

Two phones streaming at once become one 3D picture on the **Telescope** camera. It's a Lab plugin: in Settings, under **Plugins**{{ <button_icon name="plug" /> }}, switch on **3D** (under **Streaming**), click **Restart now** and turn on the switch on the **3D** card. The first stream started is the left eye. Both phones need a recent phone app, and two phones of the same model work best.

Look
: **Red/cyan** for glasses or **Side by side** for a headset or 3D screen. On a 16:9 canvas side by side squeezes each eye. Set 3840x1080 under **Video** for full width.

Swap eyes
: Fixes a picture that looks inside out.

Sync
: Pictures are paired by when they were taken. The card reads **In sync**, **Rough sync** or **Not synced** (an older phone app, a webcam or the browser camera, where the newest pictures are used). If one stream stalls, you get the other phone flat and the card reads **Waiting**.

Fine tune
: Sliders to line the pictures up. Double-click one to reset it.

  {% <fold title="What each slider does"> %}
  **Depth** slides the pictures against each other, changing how far forward the 3D reaches. **Height** raises or lowers the right eye. **Size** zooms whichever phone sees more, set from the two lenses the first time. **Left tilt** and **Right tilt** straighten each eye. **Timing** shifts the right eye by up to 200 ms for a phone that runs late. Use the same zoom on both phones.
  {% </fold> %}

Match
: Evens out two different phones. Point both at the same light with something in the middle. It sets their exposure to match, then their colour.

  {% <fold title="What Match changes and reports"> %}
  Both phones go to manual exposure with the same shutter and the right phone's ISO is adjusted. **Brightness** then moves both together. The card reads **Matched**, **Partly matched** or **Match failed**. **Reset match** drops the colour fix. Phones without manual exposure only get the colour fix.
  {% </fold> %}

Reset
: The button at the top of the card restores the default look, eye order and sliders and drops the match.

Other effects
: Each eye can use that phone's own **Transforms** and **Colour grading**. Leave Auto framing, Background, auto colour grading and Fun pack off, or set both eyes alike, or they disagree. Leave **One picture** off too.

### In a headset {#headset}

The **Headset** switch on the **3D** card, off by default, shows the picture in a headset's browser with each eye getting its own half. It needs 3D on and two streams.

1. Switch on **Headset**. The card shows a code, a link and its address.
2. On the headset, on the same Wi-Fi as the computer, open the link. The browser warns that the connection isn't private because the certificate is your computer's own. Accept it once.
3. Press **Enter VR**.

The picture hangs about 2 metres in front of you. Press **B** or **Y**, or squeeze a grip, to leave. **A** or **X** puts it in front of you again. It needs Wi-Fi 5 or newer (about 30 to 60 Mbit/s).

The link stays the same after restarting until you press **New link**, which disconnects anyone on the old one. After a restart the switch is off. Two headsets can watch at once, and Privacy blur and the wait screen apply to what they see. It uses port 7484, or another free one shown in the link, which a firewall has to let through.
