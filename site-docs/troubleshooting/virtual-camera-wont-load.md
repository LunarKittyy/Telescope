+++
title = "The virtual camera won't load on Linux: Telescope"
description = "“Key was rejected by service”, “The virtual camera won't open”, Secure Boot, v4l2loopback, module in use."
weight = 4

[extra]
nav = "The virtual camera won't load"
group = "Getting started"
hint = "A missing package, Secure Boot or another app"
h1 = "The virtual camera won't load"
lede = "On Linux the virtual camera is a kernel module called `v4l2loopback`. These are the ways it fails to load."
covers = ["docs/setup.md", "docs/troubleshooting.md", "rust/crates/outputs/src/linux_setup.rs"]
checked = "8ca8eafdf"
+++

{% <first> %}
## Is the package installed? {#package}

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

Then click **Start streaming** again. You can also load it from **Virtual camera & phone** in Settings.
{% </first> %}

## "Key was rejected by service" {#secure-boot}

Secure Boot is on, and the computer doesn't trust the key the module is signed with. You enrol that key once.

1. Queue the key. It asks you to make up a password that you need once after the restart.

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
```sh
sudo mokutil --import /etc/pki/akmods/certs/public_key.der
```

If you built the module with DKMS, use `/var/lib/dkms/mok.pub`.
{% </tab> %}
{% <tab key="nobara" name="Nobara"> %}
Nobara ships the module signed already. You shouldn't need this.
{% </tab> %}
{% <tab key="arch" name="Arch"> %}
Arch doesn't set up a signing key for you. If Secure Boot is on, sign the module with your own key, or turn Secure Boot off.
{% </tab> %}
{% </tabs> %}

2. Restart. A blue **Perform MOK management** screen appears before Linux starts. Pick **Enroll MOK**, **Continue**, **Yes**, type the password and restart. The screen only waits a few seconds. If you miss it, start again from step 1.
3. Click **Start streaming** in Telescope.

{% <fold title="Which key is the right one?"> %}
`modinfo -F signer v4l2loopback` names it. If it prints nothing, the module isn't signed at all. Install a DKMS version that signs modules (3.0 or newer does it by default), reinstall the package and go through the steps above.

Turning Secure Boot off in the firmware settings works too, and turns it off for everything.
{% </fold> %}

{% <upcoming version="5.4.0"> %}
The setup checklist shows **Blocked by Secure Boot** with the command for your computer, when it finds the key. **Restart to finish** means the key is queued and only the restart is left. Telescope shows the command and doesn't run it for you.
{% </upcoming> %}

## "Virtual camera is set up differently" {#differently}

Another app, often OBS's own virtual camera, loaded the module with other settings. Close that app, click **Unload** under **Virtual camera & phone** in Settings (or run `sudo modprobe -r v4l2loopback`), then click **Start streaming** again.

## "module in use" when changing the canvas size {#in-use}

OBS or another app still holds the camera. Telescope keeps the old size. Close every app using it and apply the size again.

## The camera is gone after a restart {#after-restart}

The module isn't loaded at boot, and starting a stream loads it again. To load it at every startup, leave **Also switch it on at every startup** ticked in the password dialog, or switch on **Load when the computer starts** under **Virtual camera & phone** in Settings.

## "Cannot mount AppImage" {#appimage}

That's Telescope itself failing to open, see [Telescope won't start](@/troubleshooting/start-and-update.md#appimage).

## It loads now {#after}

Carry on with [picking Telescope in your app](@/guides/phone-webcam-linux.md#pick). Still stuck? [Report it](@/troubleshooting/report-a-bug.md).
