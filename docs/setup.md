<!-- covers: rust/crates/outputs/src/linux_setup.rs rust/crates/outputs/src/v4l2.rs rust/crates/outputs/src/wininstall.rs rust/crates/link/src/adb.rs rust/crates/link/src/adb_download.rs rust/crates/link/src/aoa rust/windows; checked: c2558d614 -->
# Manual setup

The first-run checklist covers this for most people. This page is for doing it by hand or fixing an unusual setup.

## Linux

You need the `v4l2loopback` package. `adb` is optional.

### The AppImage

`Telescope-x86_64.AppImage` is one file that contains the complete app. Make it executable (`chmod +x Telescope-x86_64.AppImage`, or Properties in your file manager) and run it. It needs Ubuntu 22.04, Debian 12, Fedora 36 or something newer. `libfuse2` doesn't have to be installed. The first start adds Telescope to your app menu and starting the file from a new place points the entry there.

Put it somewhere you can write to, like `~/Applications`. Updating replaces the file in that folder, removing the old one only once the new one has started. In a folder you can't write to, Update opens the download page instead.

### 1. The virtual camera package

Install `v4l2loopback` through your distro's package manager. Telescope can load and unload the module but it doesn't install it.

```bash
sudo apt install v4l2loopback-dkms
```

On **Arch** it's `v4l2loopback-dkms` too. On **Fedora and Nobara** it's `v4l2loopback`, which comes from [RPM Fusion](https://rpmfusion.org/). Nobara has that on already but plain Fedora doesn't:

```bash
sudo dnf install https://mirrors.rpmfusion.org/free/fedora/rpmfusion-free-release-$(rpm -E %fedora).noarch.rpm
sudo dnf install v4l2loopback
```

Once it's installed Telescope loads the module when you start streaming. A dialog asks for your password and **Also switch it on at every startup** is ticked there by default so later boots won't ask again. Without a graphical password prompt (no pkexec or polkit agent) it shows the command to run in a terminal, with a Copy button.

**Virtual camera & phone** in Settings can load and unload the module too. To do it yourself:

```bash
sudo modprobe v4l2loopback devices=2 video_nr=10,11 \
  card_label="OBS Virtual Camera,Telescope" exclusive_caps=1
```

Setups from before the camera was renamed still call it **Phone Camera** until you click **Unload** and then **Load** under Virtual camera & phone in Settings. Apps like Discord sometimes need the camera picked again afterwards.

### 2. adb (optional)

Only needed for pairing or installing the phone app over USB. Wi-Fi works without it.

```bash
sudo apt install adb             # Debian/Ubuntu
sudo dnf install android-tools   # Fedora/Nobara
sudo pacman -S android-tools     # Arch
```

### Loading the virtual camera at boot

Switch on **Load when the computer starts** under Virtual camera & phone in Settings. It writes the module options to `/etc/modprobe.d/99-telescope-v4l2loopback.conf` and `/etc/modules-load.d/99-telescope-v4l2loopback.conf`. Unticking it removes them again. It won't write them if another config already sets `v4l2loopback` options. If you add the [extra cameras](features/sources.md#several-cameras-at-once) while it's on, the file includes them too and they're there again after a restart.

<details>
<summary><b>The same thing by hand (Fedora, Nobara and other dracut distros)</b></summary>

```bash
echo 'options v4l2loopback devices=2 video_nr=10,11 card_label="OBS Virtual Camera,Telescope" exclusive_caps=1' \
  | sudo tee /etc/modprobe.d/98-v4l2loopback.conf

sudo rm -f /etc/modprobe.d/v4l2loopback.conf
echo "v4l2loopback" | sudo tee /etc/modules-load.d/v4l2loopback.conf
sudo dracut --force
```
</details>

### The USB link without adb (optional)

With a phone on the cable, Telescope can talk to it over USB directly instead of through `adb forward`, which has a lower and steadier delay. It needs a udev rule so your user may open the phone once it's in accessory mode. The rule gives that access only to the person logged in at the computer itself. Over SSH with nobody at the desk, Telescope uses adb. Click **Set up** on the **USB link** row under Virtual camera & phone in Settings, or let the prompt that loads the virtual camera write it too. Both ask for your password once. **Remove** takes the rule away again, though a phone that's plugged in keeps access until it's unplugged. **Remove all** (shown while the virtual camera and the rule are both there) removes both at once. The rule and the virtual camera don't depend on each other.

Without the rule Telescope uses adb as before. The rule is one line in `/etc/udev/rules.d/70-telescope-aoa.rules`:

```
SUBSYSTEM=="usb", ATTR{idVendor}=="18d1", ATTR{idProduct}=="2d0[0145]", TAG+="uaccess"
```

The first time, the phone shows "Open Telescope to handle Telescope USB link?". Tick **Always open** to skip that next time. The phone shows a quiet notification while the link is up. Quitting Telescope returns the phone to its normal USB mode.

### OBS as a Flatpak

Give it access to devices so it can see the virtual camera:

```bash
flatpak override --user --device=all com.obsproject.Studio
```

## Windows

The first-run checklist installs the virtual camera with one click (Windows asks for admin). Which camera you get depends on the Windows version:

- **Windows 11:** Telescope's own camera. Every app can see it, including ones like the Windows Camera app that older virtual cameras don't show up in. Apps list it as "Telescope (Windows Virtual Camera)" because Windows adds the part in brackets itself. It goes into `C:\Program Files\Telescope\VirtualCamera`
- **Windows 10:** the UnityCapture driver, which apps using DirectShow (OBS, for example) can see but apps that only use Media Foundation can't. It goes into `C:\Program Files\Telescope\UnityCapture`

Only an admin can change either folder. Upgraded to Windows 11 with the older driver installed, or installed it with an older Telescope? **Virtual camera & phone** in Settings shows **Update**, which puts the Windows 11 camera in and takes UnityCapture out so apps don't list Telescope twice.

Building from source instead? [Building](development/building.md) explains it. The zip and the installer already include both drivers.
