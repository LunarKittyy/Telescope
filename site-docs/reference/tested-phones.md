+++
title = "Tested phones: Telescope"
description = "Phones people have tried, with their Android version, lenses and controls."
weight = 19

[extra]
nav = "Tested phones"
group = "System"
hint = "Which lenses and controls worked on which phone"
h1 = "Tested phones"
lede = "Phones people have tried with Telescope and what each one could do. It needs Android 8 or newer."
describes = "5.3"
next = ["troubleshooting/missing-lenses-and-controls.md", "reference/camera.md"]
covers = ["docs/device-compatibility.md"]
checked = "e4e9dc258"
+++

## Add your phone {#add}

Is your phone missing? [Tell me how it went](https://github.com/LunarKittyy/Telescope/discussions/new?category=device-compatibility). In the phone app, open **About**, tap **Copy diagnostics** and paste it there. Most of the row can be filled in from that, and even one stream helps.

## What the answers mean {#answers}

Pairing, reconnecting and starting or stopping the camera work the same on every phone. What differs is which lenses and controls the maker lets other apps use. **Yes** means it worked, **Partly** means with limits (explained underneath), and **Not known** means nobody has checked yet.

## Samsung Galaxy S10+ (SM-G975F) {#galaxy-s10-plus}

Android 12, tested with 3.1.0-nightly.374.

Lenses
: Partly: main, ultrawide and two front

Auto zoom to telephoto
: No

Frame rate
: Not known

Manual controls
: Yes

Light format
: Yes

Photos
: Not known

Microphone
: Yes

The phone doesn't give the 2x telephoto to other apps. The four lenses it does give all work.

## Samsung Galaxy S25 Ultra (SM-S938U) {#galaxy-s25-ultra}

Android 17. The app version wasn't recorded.

Lenses
: Ultrawide, main, 2.8x, 5.1x and two front

Auto zoom to telephoto
: Yes

Frame rate
: 60 fps

Manual controls
: Yes

Light format
: Yes

Photos
: 12 MP

Microphone
: Not known

**Auto** covers the main camera and both telephotos, which take over at about 3x and 5x. The ultrawide and front cameras are separate lenses.

## vivo V2413 {#vivo-v2413}

Android 16, tested with 3.1.0-nightly.374.

Lenses
: All of them

Auto zoom to telephoto
: Yes

Frame rate
: Not known

Manual controls
: Yes

Light format
: Yes

Photos
: Not known

Microphone
: Yes

## Xiaomi Poco M6 Pro (2312FPCA6G) {#poco-m6-pro}

Android 16, tested with 3.4.0.

Lenses
: Partly: main and front

Auto zoom to telephoto
: Only one back lens

Frame rate
: 30 fps

Manual controls
: Yes

Light format
: Yes

Photos
: 8 MP, RAW

Microphone
: Yes

The ultrawide and macro lenses aren't given to other apps. Xiaomi's camera app records 60 fps at 1080p but other apps get 30 at most, because 60 and up is only a slow motion mode that Telescope doesn't use.

## OnePlus 7 (GM1903) {#oneplus-7}

Android 12, not streamed yet. Filled in from diagnostics only.

Lenses
: Main and front

Auto zoom to telephoto
: Only one back lens

Frame rate
: 30 fps

Manual controls
: Yes

Light format
: Not known

Photos
: 12 MP

Microphone
: Not known

Its 60 fps and up modes are slow motion only, like the Poco's.

## Xiaomi 15T Pro (2506BPN68G) {#xiaomi-15t-pro}

Android 16, tested with 5.2.1-nightly.4978.

Lenses
: Partly: ultrawide, main, 5x and front

Auto zoom to telephoto
: No

Frame rate
: Partly: 60 fps

Manual controls
: No

Light format
: Not known

Photos
: Not known (4096x3072 RAW offered)

Microphone
: Not known

A test on Linux reported slow lens response, rough playback and broken Auto zoom and manual controls. It hasn't been tried since later fixes. A follow-up log showed the computer not keeping up with the video, and the microphone switched off on the computer. The mic is still untested. [Issue 908](https://github.com/LunarKittyy/Telescope/issues/908).

## What the rows mean {#columns}

Lenses
: The ones in the lens picker. Phone makers decide which lenses other apps get.

Auto zoom to telephoto
: Zooming on the **Auto** lens moves to the telephoto for a sharper picture.

Frame rate
: The highest the phone offers on the main lens. Telescope goes up to 60.

Manual controls
: Exposure (ISO and shutter), white balance and focus on the main lens. Front cameras often have no focus to set.

Light format
: Whether the phone's video encoder works for Light. Without it you get Heavy, which needs more bandwidth.

Photos
: A normal photo from the main lens and whether RAW is offered. Full resolution mode can go bigger on some phones.

Microphone
: Whether the phone's mic works on the computer.

## Phones that close apps {#closing-apps}

Some makers close apps in the background more eagerly than others. It depends on the phone's settings and how long it's been idle as much as on the model, which leaves it out of the per-phone rows. [The stream stops](@/troubleshooting/stream-stops.md) has what helps.
