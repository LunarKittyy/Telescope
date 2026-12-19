+++
title = "Windows or Android blocks the Telescope install"
description = "“Windows protected your PC”, unknown publisher, SmartScreen, Play Protect and unsafe app warnings."
weight = 1

[extra]
nav = "The install is blocked"
group = "Getting started"
hint = "Warnings from Windows, the browser or Android"
h1 = "The install is blocked"
lede = "The Windows installer isn't signed yet and the Android app isn't on the Play Store. Both set off warnings you can get past."
covers = ["docs/setup.md", "docs/troubleshooting.md", "installer/Telescope.iss"]
checked = "8ca8eafdf"
+++

{% <first> %}
## "Windows protected your PC" {#smartscreen}

Click **More info**, then **Run anyway**. Windows shows this because the installer isn't signed yet.

Download it only from the [download page](@/download.md) or the [releases page](https://github.com/LunarKittyy/Telescope/releases).
{% </first> %}

## Other warnings on Windows {#windows}

The browser says the file isn't commonly downloaded
: In Edge, click the three dots next to the download, then **Keep**, then **Keep anyway**.

"Unknown publisher" when Windows asks for admin
: This shows up when Telescope installs the camera driver. Click **Yes** to carry on.

Windows blocks the file and there's no way past it
: That's Smart App Control on Windows 11, or a policy at work. Smart App Control has no way to allow a single app. You can turn it off in **Windows Security** under **App & browser control**. Turning it on again later takes a reinstall of Windows.

The stream fails to start with Light and the log mentions "os error 4551"
: The same block stopped a video library. Set the format to **Heavy** in Telescope, or turn Smart App Control off. The phone's microphone needs that library too.

## Android blocks the install {#android}

The phone app isn't from the Play Store. Android checks with you first.

The browser says the file might be harmful
: Download it anyway.

Android won't let the browser install apps
: Tap **Settings** in the prompt, turn on **Allow from this source**, return to the install and finish it.

Play Protect warns about an unknown app
: Tap **More details**, then **Install anyway**. Letting it scan the app first works too.

To skip the browser altogether, use **Install over USB** in Telescope's setup checklist. It needs a cable, `adb` on the computer and [USB debugging](https://developer.android.com/studio/debug/dev-options#Enable-debugging) on the phone. The phone asks once whether to trust the computer.

If you can't install the app on this phone at all:

{% <upcoming version="5.4.0"> %}
A phone with Android 12 or newer can stream without the Telescope app. USB debugging has to be on. You get the picture and the mic without the phone's camera controls. See [Android through scrcpy](@/reference/sources.md#android-through-scrcpy).
{% </upcoming> %}

## Back to setup {#back}

Carry on with [Windows](@/guides/phone-webcam-windows.md) or [Linux](@/guides/phone-webcam-linux.md#phone). An iPhone streams [from its browser](@/guides/iphone-webcam.md) with nothing to install.
