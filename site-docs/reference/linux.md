+++
title = "Virtual camera on Linux: Telescope"
description = "Set up v4l2loopback and adb by hand, load the camera at startup, OBS as a Flatpak."
weight = 15

[extra]
nav = "Virtual camera on Linux"
group = "System"
hint = "Setting up v4l2loopback by hand"
h1 = "Virtual camera on Linux"
lede = "The AppImage, the camera module, adb and the USB link. The setup checklist covers this for most people."
describes = "5.4"
meta = "Looking for steps? [Use your phone as a webcam on Linux](@/guides/phone-webcam-linux.md)."
next = ["troubleshooting/virtual-camera-wont-load.md", "reference/connection.md", "guides/phone-webcam-linux.md"]
covers = ["rust/crates/outputs/src/linux_setup.rs", "rust/crates/link/src/adb.rs", "rust/crates/link/src/aoa"]
checked = "48c6c1683"
+++

## The AppImage {#appimage}

`Telescope-x86_64.AppImage` needs Ubuntu 22.04, Debian 12, Fedora 36 or newer, and `libfuse2` doesn't need to be installed. Make it executable with `chmod +x`, or in your file manager's Properties.

Put it in a folder you can write to, like `~/Applications`. Updating replaces the file there and removes the old one once the new one has started. In a folder you can't write to, **Update** opens the download page.

The first start adds Telescope to your app menu. Starting the file from a new place points the entry there.

## The virtual camera package {#package}

Telescope loads and unloads `v4l2loopback` but doesn't install it.

| Distro | Package |
|---|---|
| Debian, Ubuntu, Mint | `v4l2loopback-dkms` |
| Arch | `v4l2loopback-dkms`, plus `linux-headers` (or `linux-lts-headers`) |
| Nobara | `v4l2loopback` |
| Fedora | `v4l2loopback` from [RPM Fusion](https://rpmfusion.org/) |

Telescope loads the module when you start streaming. A password dialog appears with **Also switch it on at every startup** ticked. If your desktop has no password dialog (pkexec or a polkit agent), Telescope shows the command to run with a **Copy**{{ <button_icon name="copy" /> }} button.

{% <upcoming version="5.5.0"> %}
While the setup checklist is up there's no box to tick. It asks for your password and sets the camera to load at every startup.
{% </upcoming> %}

Secure Boot can block the module. See [Secure Boot](@/troubleshooting/virtual-camera-wont-load.md#secure-boot).

**Virtual camera & phone**{{ <button_icon name="phone" /> }} in Settings loads and unloads it too. By hand:

```sh
sudo modprobe v4l2loopback devices=2 video_nr=10,11 \
  card_label="OBS Virtual Camera,Telescope" exclusive_caps=1
```

Old setups still call the camera **Phone Camera** until you click **Unload**, then **Load**. Pick it again in apps like Discord.

## Load it when the computer starts {#boot}

**Load when the computer starts** under **Virtual camera & phone**{{ <button_icon name="phone" /> }} writes `99-telescope-v4l2loopback.conf` to `/etc/modprobe.d/` and `/etc/modules-load.d/`. Fedora and other dracut distros also get one in `/etc/dracut.conf.d/`, which stops them from loading the camera before these settings count. The initramfs of each installed kernel may then be rebuilt in the background, for up to a minute each. Unticking it removes them all. Extra cameras you add while it's on are included.

Telescope won't write them if another config already sets `v4l2loopback` options.

{% <fold title="By hand on Fedora, Nobara and other dracut distros"> %}
```sh
echo 'options v4l2loopback devices=2 video_nr=10,11 card_label="OBS Virtual Camera,Telescope" exclusive_caps=1' \
  | sudo tee /etc/modprobe.d/98-v4l2loopback.conf

sudo rm -f /etc/modprobe.d/v4l2loopback.conf
echo "v4l2loopback" | sudo tee /etc/modules-load.d/v4l2loopback.conf
sudo dracut --force
```
{% </fold> %}

## adb (optional) {#adb}

For pairing, streaming and installing the phone app over a cable. Streaming also works through [the USB link](#usb-link) without it.

```sh
sudo apt install adb             # Debian, Ubuntu
sudo dnf install android-tools   # Fedora, Nobara
sudo pacman -S android-tools     # Arch
```

## The direct USB link {#usb-link}

Telescope can talk to a phone with USB debugging off over USB itself, through Android's accessory mode. A phone with USB debugging on goes through `adb` instead, and Telescope leaves it in its usual USB mode for adb. The direct link needs a one-time udev rule that gives the phone only to the person logged in at the computer. Over SSH with nobody at the desk, only adb works.

It works without [USB debugging](@/guides/usb-debugging.md). Click **Add a source**{{ <button_icon name="plus" /> }}, pick **Android** and then **Telescope app over USB**. Open Telescope on the phone when prompted and accept. After that the phone connects every time it's plugged in.

Linux has to allow it once. The dialog includes it in a step called **Just one more step**, with a password prompt. You can also click **Set up** on the **USB link** row under **Virtual camera & phone**{{ <button_icon name="phone" /> }}. The password prompt that loads the camera can write the rule too. If neither has happened, a banner with **Set up** shows once when your paired phone is on the cable.

The row then shows **Ready**. **Already allowed** means a rule from your distro does the job and there's nothing to set up. If it shows anything else, hover it to see what to do.

**Remove** deletes the rule. A phone that's plugged in still has access until you unplug it. **Remove all** removes the camera and the rule together.

The rule is one line in `/etc/udev/rules.d/70-telescope-aoa.rules`:

```
SUBSYSTEM=="usb", ATTR{idVendor}=="18d1", ATTR{idProduct}=="2d0[0145]", TAG+="uaccess"
```

Without the rule, only phones with USB debugging on can use the cable.

The first time, the phone shows a prompt to open Telescope for the USB link. Tick **Always open**. The phone shows a quiet notification while the link is up and returns to normal USB when you quit Telescope.

While Telescope uses the cable like this, the phone's file transfer doesn't work. Picking **File transfer** in Android's own USB menu still gets switched back. To copy files, tap **Use USB for files** in Telescope's notification on the phone. That gives the cable back until you unplug the phone and plug it in again. A stream then goes over Wi-Fi if **Connect via** allows it.

## OBS as a Flatpak {#flatpak}

It can't see cameras until you let it:

```sh
flatpak override --user --device=all com.obsproject.Studio
```
