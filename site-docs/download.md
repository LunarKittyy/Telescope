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
checked = "cd7dcb73c"
+++

## Windows {#windows}

For 64-bit Windows 10 and 11.

{{ <download os="windows" /> }}

Windows may show "Windows protected your PC" because the installer isn't signed. Click **More info**, then **Run anyway**.

{% <pictures> %}
{{ <picture src="steps/win-smartscreen-more.webp" alt="Windows protected your PC, with More info outlined" caption="First" /> }}
{{ <picture src="steps/win-smartscreen-run.webp" alt="The same window with Run anyway outlined" caption="Then" /> }}
{% </pictures> %}

There's also a [portable zip](https://github.com/LunarKittyy/Telescope/releases/latest/download/Telescope-windows-portable.zip) that needs no install. Continue with [Set up on Windows](@/guides/phone-webcam-windows.md).

## Linux {#linux}

For 64-bit Intel and AMD computers with Ubuntu 22.04, Debian 12, Fedora 36 or newer.

{{ <download os="linux" /> }}

Allow it to run (`chmod +x Telescope-x86_64.AppImage`) and open it. A [tarball](https://github.com/LunarKittyy/Telescope/releases/latest/download/Telescope-linux.tar.gz) is there too, if you'd rather not use an AppImage. To download and start it with one command:

```sh
curl -fsSL https://raw.githubusercontent.com/LunarKittyy/Telescope/master/tools/install.sh | bash
```

For the virtual camera package you need, see [Set up on Linux](@/guides/phone-webcam-linux.md).

### Uninstall on Linux {#uninstall-linux}

```sh
curl -fsSL https://raw.githubusercontent.com/LunarKittyy/Telescope/master/tools/install.sh | bash -s -- --uninstall
```

This stops and removes the AppImage in `~/Applications`, its app menu and sign-in entries, its cache and the extra parts it downloaded for backgrounds. If you set up the virtual camera or the USB link, it asks for your password to remove their system files. It also asks whether to delete your settings and paired phones.

An AppImage or tarball you put somewhere else stays. Quit it and delete it yourself.

## Android {#android}

Android 8 or newer. It isn't on the Play Store and Android shows a prompt before installing it.

{{ <download os="android" /> }}

If Play Protect warns you, tap **More details**, then **Install anyway**. See [Android blocks the install](@/troubleshooting/install-blocked.md).

## Devices without the app {#browser}

On an iPhone or iPad, use [the free LensLink app or a page in the browser](@/guides/iphone-webcam.md). On another laptop or a tablet, you [open a page in the browser](@/guides/laptop-tablet-webcam.md) and there's nothing to install.

## macOS {#macos}

A very early alpha, work in progress. There's no public download yet.

If you're a developer or like to tinker and have a Mac, you can [work on it with me](@/help-out.md#mac).

## Nightly and older versions {#nightly}

[Nightly builds](https://github.com/LunarKittyy/Telescope/releases/tag/nightly) contain what's coming next and may be broken. Older versions and release notes are on [GitHub](https://github.com/LunarKittyy/Telescope/releases).
