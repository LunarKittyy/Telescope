+++
title = "Use your Android phone as a webcam on Windows: Telescope"
description = "Set up your Android phone as a webcam on Windows 10 or 11. Installer, SmartScreen, virtual camera, pairing."
weight = 2

[extra]
nav = "Windows with an Android phone"
group = "Set up"
hint = "From the download to a picture in a call"
h1 = "Your Android phone as a webcam on Windows"
lede = "Telescope makes the phone's camera show up as a normal webcam in Discord, Zoom, OBS and other apps. It's free. This page goes from the download to a picture in a call."
meta = "Not your setup? [Linux](@/guides/phone-webcam-linux.md), [iPhone](@/guides/iphone-webcam.md) or [a webcam or DSLR](@/guides/webcam-capture-card-dslr.md)"
next = ["guides/look-better-on-calls.md", "guides/keep-the-phone-streaming.md", "guides/phone-microphone.md", "reference/camera.md"]
covers = ["installer/Telescope.iss", "rust/crates/outputs/src/wininstall.rs"]
checked = "8ca8eafdf"
+++

{% <needs> %}
**You need**

- A computer with 64-bit Windows 10 or 11 (the camera driver needs admin rights once)
- A phone with Android 8 or newer
- Both on the same Wi-Fi, or a USB cable
{% </needs> %}

## Download and install {#app .step}

{{ <download os="windows" /> }}

Run it. Windows can show **Windows protected your PC** because the installer isn't signed yet. Click **More info**, then **Run anyway**. The installer offers to install for you alone (no admin) or for everyone on the PC.

{% <pictures> %}
{{ <picture src="steps/win-smartscreen-more.webp" alt="Windows protected your PC, with More info outlined" caption="First" /> }}
{{ <picture src="steps/win-smartscreen-run.webp" alt="The same window with Run anyway outlined" caption="Then" /> }}
{% </pictures> %}

The first time Telescope opens, Windows can ask whether it may use the network. Click **Allow**.

{% <pictures> %}
{{ <picture src="steps/win-firewall-allow.webp" alt="Windows asking whether Telescope may use the network, with Allow outlined" /> }}
{% </pictures> %}

{% <trouble> %}
The browser or Windows won't let the file through
: [The install is blocked](@/troubleshooting/install-blocked.md) goes through each warning.

You see "Unknown publisher"
: That's expected, the installer isn't signed yet. Click **Yes**.

I don't want to install anything
: There's a [portable zip](https://github.com/LunarKittyy/Telescope/releases/latest/download/Telescope-windows-portable.zip). Right-click it, **Extract All** and open Telescope from the folder.
{% </trouble> %}

## Install the camera driver {#driver .step}

Telescope opens with a checklist. Click **Install driver** under **Virtual camera** and accept the admin prompt. The prompt names **Windows PowerShell**, which does the installing. Click **Yes**. The driver is what makes other apps see a webcam.

{{ <shot src="steps/checklist-windows.webp" alt="The Get set up checklist with an Install driver button under Virtual camera, a download code under Phone app and an Add device button" /> }}

{% <trouble> %}
The install fails
: See [a Windows driver install fails](@/troubleshooting/start-and-update.md#driver).
{% </trouble> %}

## Put the app on your phone {#phone .step}

Point the phone's camera at the code under **Phone app** in the same checklist to download it.

The app isn't from the Play Store. Android checks with you before installing it. Allow installs from your browser when it asks. If Play Protect warns you, tap **More details**, then **Install anyway**.

{% <pictures> %}
{{ <picture src="steps/android-allow-source.webp" alt="Android's settings page with Allow from this source switched on" caption="Allow your browser" /> }}
{{ <picture src="steps/android-install.webp" alt="Android asking whether to install this app, with Install outlined" caption="Then install" /> }}
{% </pictures> %}

If you can't install the app on this phone at all:

{% <upcoming version="5.4.0"> %}
A phone with Android 12 or newer can stream over the cable without the Telescope app. [USB debugging](@/guides/usb-debugging.md) has to be on. You get the picture and the mic without the phone's camera controls.
{% </upcoming> %}

{% <trouble> %}
I have an iPhone
: Use [its browser](@/guides/iphone-webcam.md) instead.

Android won't install it
: See [Android blocks the install](@/troubleshooting/install-blocked.md#android).
{% </trouble> %}

## Pair the phone with the computer {#pair .step}

On the computer click **Add device**{{ <button_icon name="plus" /> }}. A second code shows up. Open Telescope on the phone, tap **Pair a computer**{{ <button_icon name="qr_scan" app="phone" /> }} and scan it from there. The phone's own camera app can't read this one.

{% <pictures> %}
{{ <picture src="steps/code-pairing.webp" alt="The pairing code on the computer" caption="The code on the computer" /> }}
{{ <picture src="steps/phone-pair-a-computer.webp" alt="The phone app's Pairing card with Pair a computer outlined" caption="Tap this on the phone, then scan" /> }}
{% </pictures> %}

Both have to be on the same Wi-Fi. Leave the window on the computer open until the phone is done.

If you don't see **Add device**:

{% <upcoming version="5.4.0"> %}
The button is **Add a source**{{ <button_icon name="plus" /> }}, then **Phone with Telescope**.

{% <pictures> %}
{{ <picture src="steps/add-source-phone.webp" alt="The Add a source window with Phone with Telescope outlined" /> }}
{% </pictures> %}

A **Firewall** line appears under the code if your computer's firewall is in the way. Click **Allow** there.
{% </upcoming> %}

{% <trouble> %}
"Couldn't reach your computer."
: Windows blocks the phone when the Wi-Fi is set to **Public**. [Pairing fails](@/troubleshooting/pairing-fails.md) shows how to change that.

I want to use a cable
: Plug the phone in and click its **Pair** button in the same window. Telescope offers to download Google's `adb`. [Turn USB debugging on](@/guides/usb-debugging.md) in the phone. See [USB](@/reference/connection.md#usb).
{% </trouble> %}

## Start streaming {#start .step}

Click **Start streaming**{{ <button_icon name="play" /> }} at the top right. Your phone's picture appears in the middle of the window.

{% <pictures> %}
{{ <picture src="steps/start-streaming.webp" alt="The top right of the window with Start streaming outlined" /> }}
{% </pictures> %}

{% <trouble> %}
"Can't reach the phone"
: Open Telescope on the phone and leave it on screen.
{% </trouble> %}

## Pick Telescope in your app {#pick .step}

Open Discord, Zoom, OBS or whichever app you want to use and choose **Telescope** as the camera. Windows 11 shows it as **Telescope (Windows Virtual Camera)**.

Quit the app fully and open it again if it was already open. Discord hides in the tray when you close it. Right-click its icon there and pick **Quit Discord**.

{% <pictures> %}
{{ <picture src="steps/pick-telescope.webp" alt="A call app's camera menu with Telescope picked" caption="In the call app" /> }}
{{ <picture src="steps/quit-from-tray.webp" alt="An app's menu by the clock with Quit outlined" caption="Quitting an app from the tray" /> }}
{% </pictures> %}

To see whether it worked, look at your picture in the app. The checklist can show it too:

{% <upcoming version="5.4.0"> %}
The checklist has a last step, **Pick Telescope in your app**, which ticks off when an app opens the camera.
{% </upcoming> %}

{% <trouble> %}
Telescope isn't in the list
: [Telescope isn't in the camera list](@/troubleshooting/not-in-camera-list.md) has the reasons.

I'm on Windows 10 and some apps don't list it
: Windows 10 uses an older kind of driver. Apps like OBS see it, others such as the Windows Camera app don't.
{% </trouble> %}
