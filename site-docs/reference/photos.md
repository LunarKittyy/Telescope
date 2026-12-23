+++
title = "Photos, Phototrap and Stargazer: Telescope"
description = "Full-quality photos, RAW, brackets, motion-triggered photos and night sky stacking."
weight = 6

[extra]
nav = "Photos, Phototrap and Stargazer"
group = "Picture"
hint = "Full-quality photos saved on the computer"
h1 = "Photos and night sky stacking"
lede = "Take real photos on the phone or camera while it streams. They're saved on your computer. Switch them on in Settings, under **Plugins** (**Camera**), then press **Restart now** to get their cards."
describes = "5.4"
next = ["reference/camera.md", "reference/effects.md", "guides/things-to-try.md"]
covers = ["rust/crates/effects/src/photos*", "rust/crates/effects/src/stargazer*", "rust/crates/effects/src/phototrap.rs"]
checked = "48c6c1683"
+++

## Photos {#photos}

{{ <shot src="steps/photos-phone.webp" alt="The Photos card with Take photo, the format and shot type choices and Customise camera" /> }}

**Take photo** takes a photo at the camera's full quality, not a frame of the video, using the lens, focus and exposure the video has. It also works as a [keyboard shortcut](@/reference/desktop-app.md), even with Telescope in the background.

{% <upcoming version="5.5.0"> %}
A frame of the video from when you pressed is saved right away. The full photo replaces it under the same name when it arrives. Press again whenever you like. Up to eight photos wait their turn.

If the connection drops or the computer's disk is full, the photo stays on the phone for up to 30 days. It's saved to your folder the next time that phone streams. Removing the computer on the phone deletes the photos still waiting for it.
{% </upcoming> %}

The card shows only what your lens can do. Many phones offer JPEG and a burst, while high-end ones offer everything below.

Format
: JPEG with a quality setting, HEIC, Ultra HDR (Android 14) or RAW as DNG, alone or with a JPEG.

Mode
: **Full resolution** uses the sensor's real size, such as 50 MP. **Night**, **HDR** and **Bokeh** are the phone maker's own modes, shown if the maker lets other apps use them (Android 12).

Shots
: A burst of up to 60, an exposure bracket or a focus bracket.

  {% <fold title="Bracket settings"> %}
  An exposure bracket takes 2 to 15 photos, from a third of a stop to 3 stops apart. A focus bracket takes 2 to 100 steps from near to far. Its **Focus range** slider picks the far and near ends, and a mark shows where the phone is focused now. Older phone apps allow up to 9 photos, 6 EV and 30 steps.
  {% </fold> %}

Merge bracket
: For focus brackets and JPEG exposure brackets. **Photos** saves the separate photos, **Both** adds a merged one and **Merged** saves only the merged one. A focus bracket becomes sharp from near to far, an exposure bracket keeps detail in dark and bright parts. **Merged brightness** leans an exposure merge darker or lighter.

  {% <fold title="How merging behaves"> %}
  The merged JPEG is named after the first photo, ending in `_focus-merged` or `_exposure-merged`, and takes a few seconds. Where something moved, the middle photo is used. A photo that can't be lined up is left out, and with **Merged** it's still deleted with the others. If the merge fails, the photos are still saved.
  {% </fold> %}

Exposure
: A shutter speed from 1/4000 s to what the sensor allows, 30 s or more on some phones. **Customise camera** sets ISO and focus for photos only. **Camera** means use the camera's own. These choices are saved with the Photos settings and in presets. A dot on the focus slider shows where the phone is focused now. Focus brackets set their own focus.

Timer and quality
: A 3 or 10 second timer, best-quality noise reduction and sharpening, and distortion correction where the phone allows it.

Use zoom
: Off by default. Crops the photo to your manual zoom and position. Pick JPEG for it, since HEIC and Ultra HDR aren't cropped. Stretch, lens correction and Auto framing don't apply to photos. If zoom moved the preview to a telephoto lens, the photo uses it too. If a phone maker's mode can't use that lens, Telescope says so.

Save in
: A Telescope folder in your Pictures by default. **Open folder** shows the latest. A photo taken with a keyboard shortcut shows a notification once it's saved.

Mirror and rotation
: Apply to every photo except RAW. JPEGs are turned without being re-encoded, which may trim a sliver off an edge.

DSLRs
: Older DSLRs on a USB cable take photos from the card too, on Linux and Windows, and the picture goes to the computer. The card has its own ISO and Shutter dials. What you set there is left on the camera. Overrides from Stargazer or Phototrap are undone before live view returns. A failed undo shows a warning. Check the camera if you unplug it during a photo.

Settings are per phone.

{% <fold title="When the video pauses"> %}
A plain photo hitches the video for a moment the first time. Night, HDR, Bokeh, long exposures and full resolution on some phones pause it for a few seconds, with **Taking a picture** and an estimated time over your preview. Apps keep showing the last frame.
{% </fold> %}

## Phototrap {#phototrap}

An early version (**Lab**). Draw up to four zones on the preview and arm it. When something moves in a zone, the phone takes a short burst. Nothing is saved until then and it never records video. Each phone has its own zones and settings.

**Customise camera** sets shutter speed, ISO and focus for unattended photos (focus needs an up-to-date phone app). The phone maker's Night mode sets its own exposure and focus. **Use zoom** works as above. All of these are saved in presets.

{{ <shot src="steps/phototrap-shot.webp" alt="The Phototrap card, not armed, with Draw zone, Clear zones and the folder photos are saved in" /> }}

## Stargazer {#stargazer}

An early version (**Lab**) for a phone clipped to a telescope. It stacks many frames into one sharper or cleaner picture and shows a **Focus** number. Turn the focuser to get the highest one.

Lucky imaging
: For the moon and planets. Collects **Frames** and stacks the **Sharpest** share. Video only.

Live stack
: Adds every frame and drops what only shows once, like satellites and noise. For faint things.

Star trails
: Keeps the brightest value of one frame every few seconds (**Every**). Stars draw lines.

Frames from
: **Video** or **Photos**. Photos work with Live stack and Star trails, on a phone or a DSLR.

With Photos
: **Photos** is how many to take and **Every** the shortest time between them. **No wait** takes the next as soon as one is stacked. **Customise camera** sets shutter and ISO, starting at 10 s and ISO 800, and focus. Focus needs an up-to-date phone app and isn't available on a DSLR.

Show the stack on the camera
: Sends the stack to other apps instead of the live picture.

Start and Stop
: What's stacked is still there after stopping. A lucky run stopped early needs at least 3 good frames.

Saving
: Star trails are saved as the run ends. A live stack waits for **Save**. Everything goes to `Pictures/Telescope/Stargazer`, including the separate photos.

A new stack
: Switching the mode or **Frames from** starts an empty one.

Settings
: Each phone has its own. Presets save them.

{% <fold title="Things that stop or pause a run"> %}
- Less than 1 GB free on the drive stops it.
- A photo that can't be read or taken ends the run. **Save** still keeps the stack.
- A photo that can't be lined up is skipped and counted.
- While Privacy blur or the wait screen hides part of the picture, nothing is stacked.
- A stack from video belongs to one phone and one picture size.
- **Reset settings** restores the default numbers, when no run is going.
{% </fold> %}

{% <fold title="Size and quality"> %}
While stacking video on **Light**, an up-to-date phone app sends sharper video, up to 100 Mbps, then drops back afterwards. Photos are stacked at one size for the run, shown on the card, and very large ones are stacked at half size or less. Lucky imaging holds at most 1.5 GB of frames. A slow computer drops frames rather than using more memory.
{% </fold> %}
