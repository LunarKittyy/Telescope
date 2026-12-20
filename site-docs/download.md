+++
title = "Download Telescope for Linux, Windows and Android"
description = "The Windows installer, the Linux AppImage and tarball, the Android app and nightly builds."
weight = 1
template = "single.html"

[extra]
nav = "All downloads"
h1 = "Download Telescope"
lede = "Free and without a watermark. You need the computer app, plus the phone app if you use an Android phone."
covers = ["tools/install.sh", ".github/DOWNLOADS.md", ".github/workflows/release.yml"]
checked = "cf78e81a2"
+++

## Windows {#windows}

For 64-bit Windows 10 and 11.

{{ <download os="windows" /> }}

Windows may show "Windows protected your PC", because the installer isn't signed. Click **More info**, then **Run anyway**.

{% <pictures> %}
{{ <picture src="steps/win-smartscreen-more.webp" alt="Windows protected your PC, with More info outlined" caption="First" /> }}
{{ <picture src="steps/win-smartscreen-run.webp" alt="The same window with Run anyway outlined" caption="Then" /> }}
{% </pictures> %}

There's also a [portable zip](https://github.com/LunarKittyy/Telescope/releases/latest/download/Telescope-windows-portable.zip) that needs no install. [Set up on Windows](@/guides/phone-webcam-windows.md) takes it from here.

## Linux {#linux}

For 64-bit Intel and AMD computers with Ubuntu 22.04, Debian 12, Fedora 36 or newer.

{{ <download os="linux" /> }}

Allow it to run (`chmod +x Telescope-x86_64.AppImage`) and open it. A [tarball](https://github.com/LunarKittyy/Telescope/releases/latest/download/Telescope-linux.tar.gz) is there too, if you'd rather not use an AppImage. To download and start it with one command:

```sh
curl -fsSL https://raw.githubusercontent.com/LunarKittyy/Telescope/master/tools/install.sh | bash
```

[Set up on Linux](@/guides/phone-webcam-linux.md) has the virtual camera package you need.

## Android {#android}

Android 8 or newer. It isn't on the Play Store. Android asks before installing it.

{{ <download os="android" /> }}

If Play Protect warns you, tap **More details**, then **Install anyway**. See [Android blocks the install](@/troubleshooting/install-blocked.md).

## Devices without the app {#browser}

An iPhone or iPad works [with the free LensLink app or from its browser](@/guides/iphone-webcam.md). Any other tablet or laptop [streams from its browser](@/guides/iphone-webcam.md#browser) with nothing to install.

## macOS {#macos}

A very early alpha, work in progress. There's no public download yet.

If you have a Mac and want to be a tester, email me at [lunarkittyy@telescope.webcam](mailto:lunarkittyy@telescope.webcam) or message **lunarkittyy** on Discord and we can arrange something. It would help me a lot.

## Nightly and older versions {#nightly}

[Nightly builds](https://github.com/LunarKittyy/Telescope/releases/tag/nightly) have what's coming next and may be broken. Older versions and release notes are on [GitHub](https://github.com/LunarKittyy/Telescope/releases).
