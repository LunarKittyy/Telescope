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

On **Arch** it's `v4l2loopback-dkms` too, plus your kernel's headers (`linux-headers`, or `linux-lts-headers` with the LTS kernel). On **Fedora and Nobara** it's `v4l2loopback`, which comes from [RPM Fusion](https://rpmfusion.org/). Nobara has that on already but plain Fedora doesn't:

```bash
sudo dnf install https://mirrors.rpmfusion.org/free/fedora/rpmfusion-free-release-$(rpm -E %fedora).noarch.rpm
sudo dnf install v4l2loopback
```

Once it's installed Telescope loads the module when you start streaming. A dialog asks for your password and **Also switch it on at every startup** is ticked there by default so later boots won't ask again. Without a graphical password prompt (no pkexec or polkit agent) it shows the command to run in a terminal, with a Copy button.

If the module is loaded already, as Fedora's package does when the computer starts, Telescope adds its camera beside the one there and the apps using that one can stay open. This needs `v4l2loopback-ctl` (in `v4l2loopback-utils` on Debian, Ubuntu and Arch).

**Virtual camera & phone** in Settings can load and unload the module too. To do it yourself:

```bash
sudo modprobe v4l2loopback devices=2 video_nr=10,11 \
  card_label="OBS Virtual Camera,Telescope" exclusive_caps=1
```

Setups from before the camera was renamed still call it **Phone Camera** until you click **Unload** and then **Load** under Virtual camera & phone in Settings. Apps like Discord sometimes need the camera picked again afterwards.

### Secure Boot

With Secure Boot on, most distros only load modules signed with a key the computer trusts. Ubuntu, Debian and Fedora build `v4l2loopback` on your computer and sign it with a key made there. That key has to be enrolled once. Until then the checklist shows **Blocked by Secure Boot**, with the command to run when it finds the key, and loading the module fails with `Key was rejected by service`. Nobara ships the module signed already.

1. Queue the key. It asks you to make up a password, which you need once after the restart.

   ```bash
   sudo mokutil --import /var/lib/shim-signed/mok/MOK.der          # Ubuntu, Mint
   sudo mokutil --import /var/lib/dkms/mok.pub                     # Debian
   sudo mokutil --import /etc/pki/akmods/certs/public_key.der      # Fedora
   ```

   The key to enrol is the one `modinfo -F signer v4l2loopback` names. On Fedora it's the Debian path if you built the module with DKMS.

   Ubuntu usually offers this itself while installing the package. `sudo update-secureboot-policy --enroll-key` shows that question again.
2. Restart. A blue **Perform MOK management** screen comes up before Linux starts. Pick **Enroll MOK**, **Continue**, **Yes**, type the password and restart.
3. Click **Check again** in the checklist.

The blue screen only waits a few seconds. If you missed it, start again from step 1. If the module isn't signed at all (`modinfo -F signer v4l2loopback` prints nothing), install a DKMS version that signs modules (3.0 or newer does it by default) and reinstall the package, then follow the steps above. Turning Secure Boot off in the firmware settings works too but turns it off for everything.

Telescope only shows the command and doesn't run it for you. Enrolling a key changes what your computer trusts at startup.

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

A phone with USB debugging off can still use the cable. Telescope talks to it over USB directly, through Android's accessory mode, once you've added it with **Telescope app over USB**. A phone with USB debugging on goes through adb instead, and Telescope leaves it in its usual USB mode for adb. The direct link needs a udev rule so your user may open the phone once it's in accessory mode. The rule gives that access only to the person logged in at the computer itself. Over SSH with nobody at the desk, only adb works. Click **Set up** on the **USB link** row under Virtual camera & phone in Settings, or let the prompt that loads the virtual camera write it too. Both ask for your password once. If neither has happened, Telescope also offers **Set up** in a banner, once, when your paired phone is on the cable. **Remove** takes the rule away again, though a phone that's plugged in keeps access until it's unplugged. **Remove all** (shown while the virtual camera and the rule are both there) removes both at once. The rule and the virtual camera don't depend on each other.

The row shows **Ready** when Telescope can use the cable, and **Already allowed** when a rule that isn't Telescope's (from your distro, for example) does the job. Hover any other word to see what to do.

Without such a rule only phones with USB debugging on can use the cable. Telescope's rule is one line in `/etc/udev/rules.d/70-telescope-aoa.rules`:

```
SUBSYSTEM=="usb", ATTR{idVendor}=="18d1", ATTR{idProduct}=="2d0[0145]", TAG+="uaccess"
```

The first time, the phone shows "Open Telescope to handle Telescope USB link?". Tick **Always open** to skip that next time. The phone shows a quiet notification while the link is up, with **Use USB for files** on it. Tap that and Telescope leaves the phone alone until you unplug it and plug it in again. A stream then goes over Wi-Fi if **Connect via** allows it. Quitting Telescope returns the phone to its normal USB mode. Picking **File transfer** in Android's own USB menu while Telescope uses the cable still gets switched back. Use the button when you want the cable for files.

### OBS as a Flatpak

Give it access to devices so it can see the virtual camera:

```bash
flatpak override --user --device=all com.obsproject.Studio
```

## The phone app

The checklist has two ways to put it on an Android phone.

**With the QR code.** Scan it with the phone's camera and open the downloaded `Telescope.apk`. Android checks with you first because the app isn't from the Play Store:

- The browser can warn that the file might be harmful. Download it anyway
- Android asks whether the browser may install apps. Tap **Settings**, turn on **Allow from this source** and return to the install
- Play Protect can warn about an app it doesn't know. Tap **More details**, then **Install anyway**. Letting it scan the app first works too

**Install over USB.** One click in the checklist (or under Virtual camera & phone in Settings) and Telescope puts the app on the phone itself, without the browser and its questions. It needs a cable, adb on the computer (see above) and [USB debugging](https://developer.android.com/studio/debug/dev-options#Enable-debugging) on the phone. The phone asks once whether to trust the computer.

An iPhone can't run the app. Use [Browser camera](features/sources.md#browser-camera), which the checklist links to under the QR code.

## Windows

### The installer's warnings

`TelescopeSetup.exe` isn't signed with a code signing certificate yet. Windows shows that in a few places:

- The browser can warn that the file isn't commonly downloaded. In Edge click the three dots next to it, **Keep**, then **Keep anyway**
- **Windows protected your PC** when you run it. Click **More info**, then **Run anyway**
- "Unknown publisher" when Windows asks for admin for the camera driver

Download it only from the [releases page](https://github.com/LunarKittyy/Telescope/releases). With Smart App Control on, Windows 11 can block unsigned files without offering a way past it.

### The virtual camera

The first-run checklist installs the virtual camera with one click (Windows asks for admin, also if you installed Telescope without it). Which camera you get depends on the Windows version:

- **Windows 11:** Telescope's own camera. Every app can see it, including ones like the Windows Camera app that older virtual cameras don't show up in. Apps list it as "Telescope (Windows Virtual Camera)" because Windows adds the part in brackets itself. It goes into `C:\Program Files\Telescope\VirtualCamera`
- **Windows 10:** the UnityCapture driver, which apps using DirectShow (OBS, for example) can see but apps that only use Media Foundation can't. It goes into `C:\Program Files\Telescope\UnityCapture`

Only an admin can change either folder. Upgraded to Windows 11 with the older driver installed, or installed it with an older Telescope? **Virtual camera & phone** in Settings shows **Update**, which puts the Windows 11 camera in and takes UnityCapture out so apps don't list Telescope twice.

Building from source instead? [Building](development/building.md) explains it. The zip and the installer already include both drivers.
