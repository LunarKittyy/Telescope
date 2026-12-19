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
covers = ["installer/Telescope.iss"]
checked = "8ca8eafdf"
+++

{% <first> %}
## "Windows protected your PC" {#smartscreen}

Click **More info**, then **Run anyway**. Windows shows this because the installer isn't signed yet.

{% <pictures> %}
{{ <picture src="steps/win-smartscreen-more.webp" alt="The blue Windows protected your PC window with More info marked" caption="First click More info" /> }}
{{ <picture src="steps/win-smartscreen-run.webp" alt="The same window with a Run anyway button marked next to Don't run" caption="Then Run anyway" /> }}
{% </pictures> %}

Download it only from the [download page](@/download.md) or the [releases page](https://github.com/LunarKittyy/Telescope/releases).
{% </first> %}

## Other warnings on Windows {#windows}

The browser says the file isn't commonly downloaded
: In Edge, click the three dots next to the download, then **Keep**. In the next window, click the small arrow next to **Delete** and pick **Keep anyway**.

{% <pictures> %}
{{ <picture src="steps/win-edge-keep.webp" alt="Edge's Downloads list with the menu behind the three dots open and Keep marked" caption="Keep, behind the three dots" /> }}
{{ <picture src="steps/win-edge-keep-anyway.webp" alt="The next question with a Delete button, its arrow clicked and Keep anyway marked under it" caption="Keep anyway, behind the arrow next to Delete" /> }}
{% </pictures> %}

Windows asks for admin
: Click **Yes**. The installer asks if you install for everyone on the computer and shows up as an unknown publisher. The camera driver asks too, under the name **Windows PowerShell**.

{% <pictures> %}
{{ <picture src="steps/win-admin-installer.webp" alt="The admin question for TelescopeSetup.exe with Publisher: Unknown and Yes marked" caption="The installer" /> }}
{{ <picture src="steps/win-admin-driver.webp" alt="The admin question for Windows PowerShell with Yes marked" caption="The camera driver" /> }}
{% </pictures> %}

Windows blocks the file and there's no way past it
: That's Smart App Control on Windows 11, or a policy at work. Smart App Control has no way to allow a single app. You can turn it off in **Windows Security** under **App & browser control**. Turning it on again later takes a reinstall of Windows.

{% <pictures> %}
{{ <picture src="steps/win-smart-app-control.webp" alt="The Smart App Control page in Windows Security with Off marked" /> }}
{% </pictures> %}

The stream fails to start with Light and the log mentions "os error 4551"
: The same block stopped a video library. Set the format to **Heavy** in Telescope, or turn Smart App Control off. The phone's microphone needs that library too.

## Android blocks the install {#android}

The phone app isn't from the Play Store. Android checks with you first.

The browser says the file might be harmful
: Tap **Download anyway**.

{% <pictures> %}
{{ <picture src="steps/android-download-anyway.webp" alt="Chrome's File might be harmful question with Download anyway marked" /> }}
{% </pictures> %}

Android won't let the browser install apps
: Tap **Settings** in the prompt, turn on **Allow from this source**, leave Settings and tap **Install**.

{% <pictures> %}
{{ <picture src="steps/android-blocked.webp" alt="The message that the phone can't install unknown apps from Chrome, with Settings marked" caption="Tap Settings" /> }}
{{ <picture src="steps/android-allow-source.webp" alt="The Install unknown apps page for Chrome with Allow from this source marked and on" caption="Turn this on" /> }}
{% </pictures> %}

Play Protect warns about an unknown app
: Tap **More details**, then **Install anyway**. Letting it scan the app first works too.

To skip the browser altogether, use **Install over USB** in Telescope's setup checklist. It needs a cable, `adb` on the computer and [USB debugging](@/guides/usb-debugging.md) on the phone. The phone asks once whether to trust the computer.

If you can't install the app on this phone at all:

{% <upcoming version="5.4.0"> %}
A phone with Android 12 or newer can stream without the Telescope app. [USB debugging](@/guides/usb-debugging.md) has to be on. You get the picture and the mic without the phone's camera controls. See [Android through scrcpy](@/reference/sources.md#android-through-scrcpy).
{% </upcoming> %}

## Back to setup {#back}

Carry on with [Windows](@/guides/phone-webcam-windows.md) or [Linux](@/guides/phone-webcam-linux.md#phone). An iPhone streams [from its browser](@/guides/iphone-webcam.md) with nothing to install.
