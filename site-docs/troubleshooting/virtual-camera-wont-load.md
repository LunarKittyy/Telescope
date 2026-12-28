+++
title = "The virtual camera won't load on Linux: Telescope"
description = "“Key was rejected by service”, “Couldn't set up the virtual camera”, “v4l2loopback isn't installed”, Secure Boot, v4l2loopback, module in use."
weight = 4

[extra]
nav = "The virtual camera won't load"
group = "Getting started"
hint = "A missing package, Secure Boot or another app"
h1 = "The virtual camera won't load"
lede = "Telescope shows “Couldn't set up the virtual camera” on Linux. The text under it names the reason."
covers = ["rust/crates/outputs/src/linux_setup.rs"]
checked = "48c6c1683"
+++

{% <first> %}
## "v4l2loopback isn't installed" {#package}

Install it from your distro.

{% <tabs group="distro" label="Your distro"> %}
{% <tab key="debian" name="Debian, Ubuntu, Mint"> %}
```sh
sudo apt install v4l2loopback-dkms
```
{% </tab> %}
{% <tab key="fedora" name="Fedora"> %}
It's in RPM Fusion. The first command adds that.

```sh
sudo dnf install https://mirrors.rpmfusion.org/free/fedora/rpmfusion-free-release-$(rpm -E %fedora).noarch.rpm
sudo dnf install v4l2loopback
```
{% </tab> %}
{% <tab key="nobara" name="Nobara"> %}
```sh
sudo dnf install v4l2loopback
```
{% </tab> %}
{% <tab key="arch" name="Arch"> %}
It needs your kernel's headers too (`linux-headers`, or `linux-lts-headers` on the LTS kernel).

```sh
sudo pacman -S v4l2loopback-dkms
```
{% </tab> %}
{% </tabs> %}

Then click **Start streaming**{{ <button_icon name="play" /> }} again. You can also load it from **Virtual camera & phone**{{ <button_icon name="phone" /> }} in Settings.

{% <pictures> %}
{{ <picture src="steps/start-streaming.webp" alt="The top right of Telescope's window with Start streaming marked" caption="Next to the settings button" /> }}
{{ <picture src="steps/module-load.webp" alt="The Virtual camera card in settings with Load marked and Not loaded under it" caption="Or load it in Settings" /> }}
{% </pictures> %}
{% </first> %}

## "Key was rejected by service" {#secure-boot}

Secure Boot is on and the computer doesn't trust the key the module is signed with. You have to enrol that key once.

1. Queue the key and make up a password that you need once after the restart.

{% <tabs group="distro" label="Your distro"> %}
{% <tab key="debian" name="Debian, Ubuntu, Mint"> %}
Ubuntu and Mint:

```sh
sudo mokutil --import /var/lib/shim-signed/mok/MOK.der
```

Debian:

```sh
sudo mokutil --import /var/lib/dkms/mok.pub
```

Ubuntu usually offers this while installing the package. `sudo update-secureboot-policy --enroll-key` shows that question again.
{% </tab> %}
{% <tab key="fedora" name="Fedora"> %}
Fedora builds the module before there is a key to sign it with. These make the key, build the module again so it gets signed and then queue the key. The build takes a few minutes.

```sh
sudo kmodgenca -a
sudo akmods --force --rebuild
sudo mokutil --import /etc/pki/akmods/certs/public_key.der
```

The first command stops without changing anything if you have a key already. Carry on with the next one. The second may end with an error from `systemd-modules-load.service`. That goes away once the key is enrolled. If you built the module with DKMS, only run `sudo mokutil --import /var/lib/dkms/mok.pub`.
{% </tab> %}
{% <tab key="nobara" name="Nobara"> %}
Nobara ships the module signed already. You don't need this.
{% </tab> %}
{% <tab key="arch" name="Arch"> %}
Arch doesn't set up a signing key for you. If Secure Boot is on, sign the module with your own key, or turn Secure Boot off.
{% </tab> %}
{% </tabs> %}

2. Restart. A blue **Perform MOK management** screen appears before Linux starts. Pick **Enroll MOK**, **Continue**, **Yes**, type the password and restart. The screen only waits a few seconds. If you miss it, start again from step 1.

   {% <pictures> %}
   {{ <picture src="steps/mok-menu.webp" alt="Drawing of the blue Perform MOK management screen with Enroll MOK marked" caption="Pick Enroll MOK, then Continue" /> }}
   {{ <picture src="steps/mok-confirm.webp" alt="Drawing of the question Enroll the keys with Yes marked" caption="Then Yes and your password" /> }}
   {% </pictures> %}

3. Click **Start streaming**{{ <button_icon name="play" /> }} in Telescope.

{% <fold title="Which key is the right one?"> %}
`modinfo -F signer v4l2loopback` names it. If it prints nothing, the module isn't signed at all. On Fedora the commands in step 1 sign it. Elsewhere install a DKMS version that signs modules (3.0 or newer does it by default), reinstall the package and go through the steps above.

Turning Secure Boot off in the firmware settings works too, and turns it off for everything.
{% </fold> %}

If the setup checklist shows **Blocked by Secure Boot**, that means the same thing. The checklist has the command for your computer if it finds the key. Copy it and run it in a terminal. On a new Fedora install there is no command yet. Follow step 1 above instead. **Restart to finish** means the key is queued and only the restart is left.

{% <pictures> %}
{{ <picture src="steps/checklist-secure-boot.webp" alt="The checklist with Blocked by Secure Boot and a command with its copy button marked" /> }}
{% </pictures> %}

## "Virtual camera is set up differently" {#differently}

Another app, often OBS's own virtual camera, loaded the module with other settings and Telescope can't add its camera next to that one. It needs `v4l2loopback-ctl` for that. On Debian, Ubuntu and Arch, install `v4l2loopback-utils` and click **Start streaming**{{ <button_icon name="play" /> }} again.

You can also close the other app, click **Unload** under **Virtual camera & phone**{{ <button_icon name="phone" /> }} in Settings (or run `sudo modprobe -r v4l2loopback`), then click **Start streaming**{{ <button_icon name="play" /> }} again.

{% <pictures> %}
{{ <picture src="steps/module-unload.webp" alt="The Virtual camera card in settings with Unload marked" /> }}
{% </pictures> %}

{% <upcoming version="5.5.0"> %}
You don't need `v4l2loopback-utils` or **Unload** for this any more. Close every app that uses a virtual camera, then click **Try again**.

**"The v4l2loopback on this computer can only change its cameras while nothing uses them."** Ubuntu 24.04, Mint 22 and other distros with v4l2loopback 0.12 can't add or remove a camera while the module runs. Telescope loads the module again for that, which only works while no app has a virtual camera open. Stop all streams, close the apps the message names and try again.

To avoid that, pick all your cameras before you start the first stream. The extra virtual cameras are then set up with it.
{% </upcoming> %}

## "Failed: still in use" when you change the canvas size {#in-use}

OBS or another app has the camera open. Close every app that uses it and apply the size again.

## "You don't have permission to use /dev/video11" {#permission}

Linux lets the person sitting at the computer use its cameras. Over remote desktop, or while someone else is signed in on the screen, you need to be in the `video` group for that.

```sh
sudo usermod -aG video $USER
```

Restart the computer after it.

## "Another app is already sending its picture" {#taken}

Only one program can send a picture to a virtual camera at a time. Stop the one that has it, for example OBS with its virtual camera on **Telescope** or Telescope of another person who is signed in too.

## The camera is gone after a restart {#after-restart}

Click **Start streaming**{{ <button_icon name="play" /> }} and it's back. To have it there after every restart, leave **Also switch it on at every startup** ticked in the password dialog, or switch on **Load when the computer starts** under **Virtual camera & phone**{{ <button_icon name="phone" /> }} in Settings.

{% <pictures> %}
{{ <picture src="steps/module-startup.webp" alt="The Virtual camera card in settings with the Load when the computer starts switch marked" /> }}
{% </pictures> %}

## It loads now {#after}

Carry on with [picking Telescope in your app](@/guides/phone-webcam-linux.md#pick).

## None of this helped {#ask}

[Report it](@/troubleshooting/report-a-bug.md) with the exact message and the name of your distro.
