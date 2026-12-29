+++
title = "Use your Android phone as a webcam on Linux: Telescope"
description = "Set up your Android phone as a webcam on Linux, step by step, with the commands for Ubuntu, Debian, Fedora and Arch. Free and without a watermark."
weight = 1

[extra]
nav = "Linux with an Android phone"
group = "Set up"
hint = "From nothing installed to a picture in a call"
h1 = "Your Android phone as a webcam on Linux"
lede = "Telescope makes the phone's camera show up as a normal webcam in Discord, Zoom, OBS and other apps. It's free."
meta = "Not your setup? [Windows](@/guides/phone-webcam-windows.md), [iPhone](@/guides/iphone-webcam.md) or [a webcam or DSLR](@/guides/webcam-capture-card-dslr.md)"
next = ["guides/look-better-on-calls.md", "guides/keep-the-phone-streaming.md", "guides/phone-microphone.md", "reference/camera.md"]
covers = ["tools/install.sh", "rust/crates/outputs/src/linux_setup.rs"]
checked = "48c6c1683"
+++

{% <needs> %}
**You need**

- A computer with Ubuntu 22.04, Debian 12, Fedora 36 or something newer, and its admin password
- A phone with Android 8 or newer
- Both on the same Wi-Fi, or a USB cable
{% </needs> %}

## Install the virtual camera package {#package .step}

Other apps need something that looks like a webcam. On Linux that's a package called `v4l2loopback` from your distro.

{% <tabs group="distro" label="Your distro"> %}
{% <tab key="debian" name="Debian, Ubuntu, Mint"> %}
```sh
sudo apt install v4l2loopback-dkms
```
{% </tab> %}
{% <tab key="fedora" name="Fedora"> %}
It's in RPM Fusion, which plain Fedora doesn't have switched on. The first command adds it.

```sh
sudo dnf install https://mirrors.rpmfusion.org/free/fedora/rpmfusion-free-release-$(rpm -E %fedora).noarch.rpm
```

```sh
sudo dnf install v4l2loopback
```
{% </tab> %}
{% <tab key="nobara" name="Nobara"> %}
```sh
sudo dnf install v4l2loopback
```
{% </tab> %}
{% <tab key="arch" name="Arch"> %}
It also needs the headers for your kernel (`linux-headers` for the default one).

```sh
sudo pacman -S v4l2loopback-dkms
```
{% </tab> %}
{% </tabs> %}

{% <trouble> %}
My distro isn't here
: Look for `v4l2loopback` or `v4l2loopback-dkms` in its packages. [Virtual camera on Linux](@/reference/linux.md) has the manual way.

The installer asks for a Secure Boot password
: Make one up, restart, pick **Enroll MOK** in the blue screen and type it there. Without that Linux refuses to load the camera. [Secure Boot](@/troubleshooting/virtual-camera-wont-load.md#secure-boot) has the steps for each distro.
{% </trouble> %}

## Get Telescope and open it {#app .step}

The AppImage is one file with the whole app in it. Put it in a folder you can write to, like `~/Applications`. Telescope can then update itself there.

{{ <download os="linux" /> }}

Allow it to run as a program (right-click, Properties, or the command below) and open it.

```sh
chmod +x Telescope-x86_64.AppImage
```

{% <fold title="Install it with one command instead"> %}
This downloads the AppImage to `~/Applications` and starts it.

```sh
curl -fsSL https://raw.githubusercontent.com/LunarKittyy/Telescope/master/tools/install.sh | bash
```

To remove it again, see [Uninstall on Linux](@/download.md#uninstall-linux).
{% </fold> %}

{% <trouble> %}
"Cannot mount AppImage"
: Install `fuse3` from your distro and open it again.

Nothing opens at all
: It needs Ubuntu 22.04, Debian 12, Fedora 36 or something newer. See [Telescope won't start](@/troubleshooting/start-and-update.md).
{% </trouble> %}

## Put the app on your phone {#phone .step}

Telescope opens with a checklist. Point the phone's camera at the code under **Phone app** to download it.

{{ <shot src="steps/checklist.webp" alt="The Get set up checklist with a download code under Phone app and an Add a source button under Add your phone" /> }}

The app isn't from the Play Store. Android shows a prompt before installing it. Allow installs from your browser when prompted. If Play Protect warns you, tap **More details**, then **Install anyway**.

{% <pictures> %}
{{ <picture src="steps/android-allow-source.webp" alt="Android's settings page with Allow from this source switched on" caption="Allow your browser" /> }}
{{ <picture src="steps/android-install.webp" alt="Android asking whether to install this app, with Install outlined" caption="Then install" /> }}
{% </pictures> %}

{% <trouble> %}
I have an iPhone
: Use [the LensLink app or its browser](@/guides/iphone-webcam.md) instead.

I can't install apps on this phone
: With Android 12 or newer it can stream over a cable without the app. [USB debugging](@/guides/usb-debugging.md) has to be on. You get the picture and the mic without the phone's camera controls.

Android won't install it
: See [Android blocks the install](@/troubleshooting/install-blocked.md#android).
{% </trouble> %}

## Pair the phone with the computer {#pair .step}

On the computer click **Add a source**{{ <button_icon name="plus" /> }}, then **Android** and **Telescope app**. A second code shows up. If the phone has Telescope open on the same Wi-Fi it's also listed at the top under **Found on your network**, with an **Add** button. Otherwise open Telescope on the phone, tap **Pair a computer**{{ <button_icon name="qr_scan" app="phone" /> }} and scan it from there. The phone's own camera app can't read this one.

{% <upcoming version="5.5.0"> %}
With no phone paired yet, the checklist already shows the code under **Connect your phone** and you can skip the clicks on the computer. On a phone with no computer paired, the button is called **Scan the code**.
{% </upcoming> %}

{{ <howto name="pair-a-phone" alt="Pairing from the first screen. Add a source is clicked on the computer and a code appears. Pair a computer is tapped in the phone app and the phone scans the code. The computer then shows it's paired." /> }}

{% <pictures> %}
{{ <picture src="steps/code-pairing.webp" alt="The pairing code on the computer" caption="The code on the computer" /> }}
{{ <picture src="steps/phone-pair-a-computer.webp" alt="The phone app's Pairing card with Pair a computer outlined" caption="Tap this on the phone, then scan" /> }}
{% </pictures> %}

Both have to be on the same Wi-Fi for this. Leave the window on the computer open until the phone is done.

{% <trouble> %}
"Couldn't reach your computer."
: Your computer's firewall may be blocking port 7479, or the Wi-Fi doesn't let devices talk to each other. [Pairing fails](@/troubleshooting/pairing-fails.md) goes through each one.

I want to use a cable
: Pick **Telescope app over USB** instead of **Telescope app** and open Telescope on the phone when prompted. That needs no `adb` or USB debugging. You enter a password once. Or plug the phone in and click its **Pair** button in the same window, which needs `adb` on the computer and [USB debugging](@/guides/usb-debugging.md) on the phone. [USB](@/reference/connection.md#usb) has the details.
{% </trouble> %}

## Start streaming {#start .step}

Click **Start streaming**{{ <button_icon name="play" /> }} at the top right. The first time, a password prompt appears to switch the virtual camera on. Leave **Also switch it on at every startup** ticked to only do that once.

{% <upcoming version="5.5.0"> %}
When you start from the setup checklist there's no box to tick. You enter your password and the camera then switches on at every startup. To turn that off, switch off **Load when the computer starts** under **Virtual camera & phone** in Settings.
{% </upcoming> %}

{% <pictures> %}
{{ <picture src="steps/start-streaming.webp" alt="The top right of the window with Start streaming outlined" /> }}
{% </pictures> %}

Your phone's picture shows up in the middle of the window.

{% <trouble> %}
"Couldn't set up the virtual camera"
: The package from step 1 is missing, or Secure Boot blocked it. See [The virtual camera won't load](@/troubleshooting/virtual-camera-wont-load.md).

"Can't reach the phone"
: Open Telescope on the phone and leave it on screen.
{% </trouble> %}

## Pick Telescope in your app {#pick .step}

Open Discord, Zoom, OBS or whichever app you want to use and choose **Telescope** as the camera.

Quit the app fully and open it again if it was already open. Apps look for cameras when they start.

{% <pictures> %}
{{ <picture src="steps/pick-not-obs.webp" alt="A camera menu with Telescope picked and OBS Virtual Camera greyed out" /> }}
{% </pictures> %}

The list also has an **OBS Virtual Camera**. That one is for OBS to use and is blank until OBS sends a picture to it. Leave it alone here.

{% <trouble> %}
Telescope isn't in the list
: [Telescope isn't in the app's camera list](@/troubleshooting/not-in-camera-list.md) has the reasons for each app.

I'm in Chrome or Chromium
: They don't list Telescope on Linux. Use Firefox or the desktop version of the app.
{% </trouble> %}
