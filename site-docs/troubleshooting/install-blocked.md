+++
title = "Windows or Android blocks the Telescope install"
description = "“Windows protected your PC”, unknown publisher, SmartScreen, Play Protect and unsafe app warnings."
weight = 1

[extra]
nav = "The install is blocked"
group = "Getting started"
hint = "Warnings from Windows, the browser or Android"
h1 = "The install is blocked"
lede = "Telescope's installer isn't signed yet and the Android app isn't on the Play Store. Both set off warnings."
covers = ["docs/setup.md", "docs/troubleshooting.md", "installer/Telescope.iss"]
checked = "8ca8eafdf"
+++

{% <first> %}
## "Windows protected your PC" {#smartscreen}

Click **More info**, then **Run anyway**. Windows shows this for programs it hasn't seen often, and Telescope's installer has no code signing certificate yet.

Download it only from the [download page](@/download.md) or the [releases page](https://github.com/LunarKittyy/Telescope/releases).
{% </first> %}

## Other warnings on Windows {#windows}

The browser says the file isn't commonly downloaded
: In Edge, click the three dots next to the download, then **Keep**, then **Keep anyway**.

"Unknown publisher" when Windows asks for admin
: This shows up when Telescope installs the camera driver. Click **Yes** to carry on.

Windows blocks the file and there's no way past it
: That's Smart App Control on Windows 11, or a policy at work. Smart App Control can't allow a single app. You can turn it off in **Windows Security** under **App & browser control**, and Windows only lets you turn it on again by reinstalling.

The stream fails to start with Light and the log mentions "os error 4551"
: The same kind of block stopped one of the video libraries. Turn Smart App Control off as above, or set the format to **Heavy** in Telescope. The phone's microphone can't be decoded without that library either.

## Android blocks the install {#android}

The phone app isn't from the Play Store. Android checks with you first.

The browser says the file might be harmful
: Download it anyway.

Android won't let the browser install apps
: Tap **Settings** in the prompt, turn on **Allow from this source**, return to the install and finish it.

Play Protect warns about an unknown app
: Tap **More details**, then **Install anyway**. Letting it scan the app first works too.

To skip the browser altogether, use **Install over USB** in Telescope's setup checklist. It needs a cable, `adb` on the computer and [USB debugging](https://developer.android.com/studio/debug/dev-options#Enable-debugging) on the phone. The phone asks once whether to trust the computer.

{% <upcoming version="5.4.0"> %}
A phone with Android 12 or newer can stream without installing anything, with USB debugging on. You get the picture and the mic, without the camera controls.
{% </upcoming> %}

## Back to setup {#back}

Carry on with [Windows](@/guides/phone-webcam-windows.md) or [Linux](@/guides/phone-webcam-linux.md#phone). An iPhone doesn't need any install: see [the browser camera](@/guides/iphone-webcam.md).
