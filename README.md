<!-- covers: rust/crates/setup/src rust/crates/outputs/src/linux_setup.rs rust/crates/link/src/pairing.rs rust/crates/shell/src/plugins installer; checked: 9ed63fe59 -->
<p align="center"><img src="docs/assets/banner.png" alt="Telescope: use your phone as a webcam, with your lenses and full manual control. The desktop app streaming from a phone, with the phone app next to it." width="720"></p>

<p align="center">English · <a href="README.es.md">Español</a> · <a href="README.ru.md">Русский</a></p>

<p align="center">
  <a href="../../releases/latest"><img src="https://img.shields.io/endpoint?url=https://telescope.webcam/release.json" alt="Release"></a>
  <a href="../../releases"><img src="https://img.shields.io/endpoint?url=https://telescope.webcam/downloads.json" alt="Downloads"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-AGPL--3.0-orange" alt="License"></a>
  <a href="https://ko-fi.com/lunarkittyy"><img src="https://img.shields.io/badge/Ko--fi-support-FF5E5B?logo=ko-fi&logoColor=white" alt="Ko-fi"></a>
</p>

<p align="center">Telescope turns your Android phone into a webcam for your Linux or Windows computer.<br>You get every lens your phone <a href="docs/troubleshooting.md#camera-controls">lets other apps use</a>. It's free and open source, without a watermark or the other paywall annoyances.</p>

<p align="center">
  <a href="https://github.com/LunarKittyy/Telescope/releases/latest/download/TelescopeSetup.exe"><img src="docs/assets/download-windows.svg" alt="Download for Windows" height="56"></a>
  <a href="https://github.com/LunarKittyy/Telescope/releases/latest/download/Telescope-x86_64.AppImage"><img src="docs/assets/download-linux.svg" alt="Download for Linux" height="56"></a>
  <a href="https://github.com/LunarKittyy/Telescope/releases/latest/download/Telescope.apk"><img src="docs/assets/download-android.svg" alt="Download for Android" height="56"></a>
</p>
<details>

<summary>Or install with one command on Linux:</summary>

```bash
curl -fsSL https://raw.githubusercontent.com/LunarKittyy/Telescope/master/tools/install.sh | bash
```

</details>


## Up and running in about two minutes

<p align="center"><img src="site/media/setup.avif" alt="The desktop app's checklist, the phone scanning the pairing code and a video call picking Telescope as its camera" width="800"></p>

1. **Get the desktop app.** On Windows run `TelescopeSetup.exe`. It isn't signed yet and Windows shows **Windows protected your PC** the first time. Click **More info**, then **Run anyway**. The app installs for your user without admin (its first page can install for all users instead) but the camera driver in the checklist asks for admin once, with "Unknown publisher". On Linux allow `Telescope-x86_64.AppImage` to run as a program (in its Properties, or `chmod +x`) and open it. The tarball on the [releases page](../../releases) works too. Extract it and run `./start.sh`.
2. **Follow the checklist it opens with.** It sets up the virtual camera, puts the phone app on your phone with a QR code and pairs the two. Android asks you to allow installs from your browser and Play Protect can warn about an app it doesn't know. **Install over USB** in the checklist skips most of that if you have a cable and USB debugging on ([more on both](docs/setup.md#the-phone-app)).
3. **Pick the camera in your app.** It's called **Telescope**, in Discord, Zoom, OBS or any other app that takes a webcam. Quit and reopen an app that was already running. On Linux you'll also see **OBS Virtual Camera**, which is there for OBS itself and stays blank otherwise.

<details>
<summary>What Linux needs</summary>

- **`v4l2loopback`** from your distro, for the virtual camera (`sudo apt install v4l2loopback-dkms` on Debian and Ubuntu, `sudo dnf install v4l2loopback` on Fedora with [RPM Fusion](https://rpmfusion.org/))
- **`adb`** only if you want USB. Wi-Fi works without it

[Manual setup](docs/setup.md#linux) has the rest.
</details>

No Android phone? [Browser camera](docs/features/sources.md#browser-camera) streams from an iPhone, a tablet or an old laptop straight from its browser with no app to install.

## More than a webcam

Plug the phone in or use Wi-Fi and run up to four phones at once, each as its own webcam. The phone's mic can be your microphone too. You can also adjust exposure, white balance, focus and zoom straight from Preview on the phone (with focus peaking, guides and a level), and Auto-rotate keeps the picture upright when you turn the phone.

<table>
  <tr>
    <td width="33%" valign="top"><img src="site/media/pro.avif" alt="ISO, shutter, focus and white balance set by hand from the desktop app"><br><b>Pro controls</b><br>Set ISO, shutter, focus and white balance by hand, like the Pro mode in your phone's camera app.</td>
    <td width="33%" valign="top"><img src="site/media/framing.avif" alt="Auto framing keeping the subject in the shot"><br><b>Auto framing</b><br>Zoom and pan to keep you in the shot.</td>
    <td width="33%" valign="top"><img src="site/media/chroma.avif" alt="A green screen swapped for a picture"><br><b>Background and Chroma key</b><br>Blur the room or swap it out, with or without a green screen.</td>
  </tr>
  <tr>
    <td valign="top"><img src="site/media/one-picture.avif" alt="Two cameras combined into one picture"><br><b>Several cameras in one picture</b><br>Put the cameras you run side by side, in a grid or in your own layout, for apps that take only one camera.</td>
    <td valign="top"><img src="site/media/desk.avif" alt="A sheet of paper on a desk straightened to face the camera"><br><b>Desk mode</b><br>Straighten something flat the phone looks at, like a page or a drawing, to make it face the camera head-on.</td>
    <td valign="top"><img src="site/media/fun.avif" alt="Retro looks like VHS and Game Boy on the camera picture"><br><b>Fun pack</b><br>Add clones, an invisibility cloak, VHS, a 1998 webcam and lots more.</td>
  </tr>
</table>

Most of these are plugins you switch on when you want them, along with Colour grading, Privacy blur, a Name tag, Notes next to the lens and others. You can install plugins other people made too.

The [docs](docs/README.md) have [every feature](docs/features/README.md), plus troubleshooting, manual setup and plugins. [How it compares](https://telescope.webcam/compare.html) with DroidCam, Iriun and Camo is on the site.

## Questions people ask

**Where are the docs?** Right here: [Documentation](docs/README.md).

<details>
<summary><b>Is it actually free?</b></summary>

Yes. Every feature and every resolution without a watermark or ads. There's [Ko-fi](https://ko-fi.com/lunarkittyy) if you want to chip in anyway.
</details>

<details>
<summary><b>Does my video go through someone's server?</b></summary>

No. It goes straight from the phone to your computer, over USB or your own network, encrypted with TLS. It needs no account and no cloud. The apps only go online to check GitHub for updates or to fetch adb or VB-Cable from Google or VB-Audio when you ask for them. Use it only on a network you trust or switch on **Local only - USB** in the Android app. Details in [Privacy](docs/features/connection.md#privacy).
</details>

<details>
<summary><b>Will it work with Discord / Zoom / Teams / OBS / my browser?</b></summary>

If it can use a webcam, yes. Telescope shows up there as an ordinary camera and you pick it like any other one. The exception is Chrome on Linux, [which doesn't list it](docs/troubleshooting.md#virtual-camera). Use Firefox or the call's desktop app there.
</details>

<details>
<summary><b>I have an iPhone or a Mac.</b></summary>

The phone app is Android only but [Browser camera](docs/features/sources.md#browser-camera) streams from an iPhone's browser with nothing to install. The desktop app runs on Windows and Linux. macOS is a very early alpha, work in progress and untested on real hardware. There is no download for it and other apps can't use it as a camera yet ([running it from source](docs/development/building.md#macos)).
</details>

<details>
<summary><b>Will it work on my phone?</b></summary>

It needs Android 8 or newer. [Device compatibility](docs/device-compatibility.md) lists what's been tested. If you try it on a phone that isn't there, [let me know how it went](https://github.com/LunarKittyy/Telescope/discussions/new?category=device-compatibility).
</details>

<details>
<summary><b>Rather not install anything on Windows?</b></summary>

`Telescope-windows-portable.zip` on the [releases page](../../releases) has the same app. Extract it and run `TelescopeDesktop.exe`, keeping all the files in its folder since the ones next to it are part of the app.
</details>

<details>
<summary><b>Is it made with AI?</b></summary>

Yes, I use AI agents for a big part of the project. The code is generated but what Telescope does and how it should behave is my design. Testing on real hardware is also mostly done by me (automated tests aside).
</details>

Stuck, or have an idea? Ask in [Discussions](../../discussions). Found a bug? Open an [issue](https://github.com/LunarKittyy/Telescope/issues/new?template=bug.yml) with your **Copy diagnostics** report. [Troubleshooting](docs/troubleshooting.md) covers the common problems.

## Helping out

Device reports, bug reports with a diagnostics report and pull requests are all welcome. [CONTRIBUTING.md](CONTRIBUTING.md) has the details and [the docs](docs/README.md) explain how it's built.

Telescope is licensed under the [GNU Affero General Public License v3.0](LICENSE). The name, logo and artwork are not part of that, see [BRANDING.md](BRANDING.md). [Licenses](docs/licenses.md) explains what that means for you and lists the third-party parts it uses.

<a href="https://www.star-history.com/?repos=LunarKittyy%2FTelescope&type=date&releases=&legend=top-left">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="https://api.star-history.com/chart?repos=LunarKittyy/Telescope&type=date&theme=dark&releases=&legend=top-left" />
    <source media="(prefers-color-scheme: light)" srcset="https://api.star-history.com/chart?repos=LunarKittyy/Telescope&type=date&releases=&legend=top-left" />
    <img alt="Star history chart" src="https://api.star-history.com/chart?repos=LunarKittyy/Telescope&type=date&releases=&legend=top-left" />
  </picture>
</a>
