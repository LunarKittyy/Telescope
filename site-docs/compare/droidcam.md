+++
title = "Free DroidCam alternative, no watermark or resolution limit: Telescope"
description = "Telescope next to DroidCam: what's free in each, where DroidCam is the better pick and how to switch."
weight = 1
template = "compare.html"

[extra]
nav = "A free alternative to DroidCam"
h1 = "A free alternative to DroidCam"
lede = "DroidCam and Telescope both turn a phone into a webcam. The difference is mostly in what you get for free."
covers = []
checked = "cf78e81a2"
+++

| | Telescope | DroidCam |
|---|---|---|
| **Free resolution** | Up to 4K | 640x480, HD can be tried with a watermark |
| **Manual camera controls from the computer** | Free | Pro |
| **Ads** | None | In the free version |
| **Computer** | Linux, Windows | Linux, Windows 10 and 11, plus Mac through its OBS plugin |
| **Phone** | Android 8 or newer, or a browser | Android, iPhone and iPad |

## Where DroidCam is the better pick {#droidcam}

- **A native iPhone app.** Telescope's phone app is Android only. An iPhone can stream [with the LensLink app or from its browser](@/guides/iphone-webcam.md), with less control.
- **A Mac.** DroidCam works there through its OBS plugin. Telescope on macOS is a very early alpha, work in progress.
- **OBS only setups.** Its plugin puts the phone straight into OBS as a source, up to 4K.
- **A long history.** It's one of the original phone webcam apps and has millions of downloads.

## What Telescope adds {#telescope}

- Free full resolution without a watermark, plus free manual exposure, focus and white balance
- [Colour grading](@/guides/colour-grading.md), [background blur](@/guides/background.md), a green screen key and other effects on the computer
- Up to [four cameras](@/guides/several-cameras.md), which can also be webcams, capture cards or older DSLRs
- Public source code for the phone app as well as the computer app (AGPL-3.0). DroidCam publishes its computer apps and OBS plugin.

{% <upcoming version="5.5.0"> %}
Up to nine cameras can run at once. The fifth to ninth have no virtual camera of their own and go into one picture or to programs such as OBS.
{% </upcoming> %}

## Switching over {#switch}

Follow [Linux](@/guides/phone-webcam-linux.md), [Windows](@/guides/phone-webcam-windows.md) or [iPhone](@/guides/iphone-webcam.md). In your apps pick **Telescope** as the camera instead of the DroidCam one.

## Where this comes from {#sources}

Checked on 19 December 2026 against DroidCam's own pages. Prices and tiers change. Their sites have the final word.

- [droidcam.app](https://droidcam.app/), its [Linux](https://droidcam.app/linux/), [Windows](https://droidcam.app/windows/) and [OBS](https://droidcam.app/obs/) pages
- [Google Play listing](https://play.google.com/store/apps/details?id=com.dev47apps.obsdroidcam) and [App Store listing](https://apps.apple.com/us/app/droidcam-webcam-obs-camera/id1510258102)
- [Dev47Apps on GitHub](https://github.com/dev47apps)

Something out of date or wrong? [Open an issue](https://github.com/LunarKittyy/Telescope/issues) and I'll fix it.
