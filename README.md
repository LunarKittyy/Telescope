<!-- covers: rust/crates/setup/src rust/crates/outputs/src/linux_setup.rs rust/crates/link/src/pairing.rs rust/crates/shell/src/plugins installer; checked: 6beabcc61 -->
<p align="center"><img src="docs/assets/banner.png" alt="Telescope, a camera studio for Linux and Windows. The desktop app with a phone used as a webcam, its picture in the middle and the lenses, ISO and shutter on the right." width="720"></p>

<p align="center">English · <a href="README.es.md">Español</a> · <a href="README.ru.md">Русский</a></p>

<p align="center">
  <a href="../../releases/latest"><img src="https://img.shields.io/endpoint?url=https://telescope.webcam/release.json" alt="Release"></a>
  <a href="../../releases"><img src="https://img.shields.io/endpoint?url=https://telescope.webcam/downloads.json" alt="Downloads"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-AGPL--3.0-orange" alt="License"></a>
  <a href="https://ko-fi.com/lunarkittyy"><img src="https://img.shields.io/badge/Ko--fi-support-FF5E5B?logo=ko-fi&logoColor=white" alt="Ko-fi"></a>
</p>

<p align="center">Bring in your phone or any other camera, then grade the colour, frame the shot and add effects while it's live.<br>Use the result as a webcam or a video source in Discord, Zoom, OBS and other apps.</p>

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

This is how to use your phone as a webcam. [Webcams, capture cards and older DSLRs](https://telescope.webcam/guides/webcam-capture-card-dslr/) plug into the computer. An iPhone works [with the free LensLink app or from its browser](https://telescope.webcam/guides/iphone-webcam/). A tablet or old laptop [streams from its browser](https://telescope.webcam/guides/laptop-tablet-webcam/).

1. **Get the desktop app.**
   - **Windows:** run `TelescopeSetup.exe`. It isn't signed yet. When **Windows protected your PC** comes up, click **More info**, then **Run anyway**. ([Windows guide](https://telescope.webcam/guides/phone-webcam-windows/))
   - **Linux:** install `v4l2loopback` from your distro for the virtual camera. Then allow `Telescope-x86_64.AppImage` to run as a program (in its Properties or with `chmod +x`) and open it. ([Linux guide](https://telescope.webcam/guides/phone-webcam-linux/) with the commands for your distro)
2. **Follow the checklist it opens with.** Scan the first code with your phone's camera to get the phone app, then the second one from inside the app to pair. Android asks you to allow installs from your browser. Tap **More details**, then **Install anyway** if Play Protect warns you. ([More about the Android app](https://telescope.webcam/download/#android)) The virtual camera gets set up along the way. Windows asks for permission once and Linux asks for your password when you first start streaming.
3. **Click Start streaming and pick Telescope as the camera** in Discord, Zoom, OBS or another app. Quit and reopen an app that was already running. ([Not in the list?](https://telescope.webcam/troubleshooting/not-in-camera-list/))

## More than a webcam

Run up to nine cameras at once. Four of them can be separate webcams and the rest go into a combined picture or a PipeWire/Spout stream that can be used in OBS as a source. IP cameras and other network streams work as cameras too. Switch between [the lenses your phone shares with other apps](https://telescope.webcam/troubleshooting/missing-lenses-and-controls/) and change exposure, focus and zoom from the computer or from Preview on the phone. Some phones film at 120 fps but give apps 30. **Overdrive** unlocks the faster rates. The phone's mic can be your microphone too, over USB or Wi-Fi like the picture.

<table>
  <tr>
    <td width="33%" valign="top"><img src="site/media/pro.avif" alt="ISO, shutter, focus and white balance set by hand from the desktop app"><br><b>Pro controls</b><br>Set ISO, shutter, focus and white balance by hand.</td>
    <td width="33%" valign="top"><img src="site/media/framing.avif" alt="Auto framing zooming in on a plush moth"><br><b>Auto framing</b><br>Zoom and pan to keep you in the shot.</td>
    <td width="33%" valign="top"><img src="site/media/chroma.avif" alt="A paper backdrop swapped for a picture of a planet"><br><b>Background and Chroma key</b><br>Blur the room or swap it out, with or without a green screen.</td>
  </tr>
  <tr>
    <td valign="top"><img src="site/media/one-picture.avif" alt="A plush moth and a handwritten page combined into one picture"><br><b>Several cameras in one picture</b><br>Put them side by side, in a grid or in your own layout.</td>
    <td valign="top"><img src="site/media/grading.avif" alt="Colour wheels warming up and cooling down parts of the camera picture"><br><b>Colour grading</b><br>Set the look with colour wheels, curves and LUTs.</td>
    <td valign="top"><img src="site/media/fun.avif" alt="Retro looks like VHS and Game Boy on the camera picture"><br><b>Fun pack</b><br>Add clones, an invisibility cloak, VHS and lots more.</td>
  </tr>
</table>

Most of these are plugins you switch on when you want them, along with [Desk and document mode](https://telescope.webcam/reference/framing/#desk-and-document-mode), [Privacy blur](https://telescope.webcam/reference/framing/#privacy-blur), a [Name tag](https://telescope.webcam/reference/effects/#name-tag), a [Teleprompter](https://telescope.webcam/reference/effects/#teleprompter) and others. You can [install plugins other people made](https://telescope.webcam/reference/plugins/#installing-a-plugin-someone-made) too.

[telescope.webcam](https://telescope.webcam) has [guides](https://telescope.webcam/guides/), [troubleshooting](https://telescope.webcam/troubleshooting/), a [reference](https://telescope.webcam/reference/) for every setting and [how it compares](https://telescope.webcam/compare/) with DroidCam, Iriun and Camo.

## Questions people ask

<details>
<summary><b>Is it actually free?</b></summary>

Yes. Every feature and every resolution without a watermark or ads. There's [Ko-fi](https://ko-fi.com/lunarkittyy) if you want to chip in anyway.
</details>

<details>
<summary><b>Does my video go through someone's server?</b></summary>

No. It goes straight from the phone to your computer, over USB or your own network, encrypted with TLS. It needs no account and no cloud. Use it only on a network you trust or switch on **Local only - USB** in the Android app. [Privacy](https://telescope.webcam/reference/privacy/) lists what the apps go online for.
</details>

<details>
<summary><b>Will it work with Discord / Zoom / Teams / OBS / my browser?</b></summary>

Yes, if it can use a webcam. Telescope is listed there as an ordinary camera and you pick it like any other. The exception is Chrome on Linux, [which doesn't list it](https://telescope.webcam/troubleshooting/not-in-camera-list/). Use Firefox or the call's desktop app there.
</details>

<details>
<summary><b>I have an iPhone or a Mac.</b></summary>

The phone app is Android only. An iPhone works [with the free LensLink app or from its browser](https://telescope.webcam/guides/iphone-webcam/).

The desktop app on macOS is a very early alpha, work in progress. There's no download and other apps can't use it as a camera yet ([running it from source](docs/development/building.md#macos)). If you're a developer or like to tinker and have a Mac, you can [work on it with me](https://telescope.webcam/help-out/#mac).
</details>

<details>
<summary><b>Will it work on my phone?</b></summary>

It needs Android 8 or newer. Which lenses and controls you get depends on what the phone shares with other apps. [Tested phones](https://telescope.webcam/reference/tested-phones/) lists what's been tried. Tried one that isn't there? [Let me know how it went](https://github.com/LunarKittyy/Telescope/discussions/new?category=device-compatibility).
</details>

<details>
<summary><b>Is it made with AI?</b></summary>

Yes, I use AI agents for a big part of the project. The code is generated but what Telescope does and how it should behave is my design. Testing on real hardware is also mostly done by me (automated tests aside).
</details>

Stuck, or have an idea? Ask in [Discussions](../../discussions). Found a bug? Open an [issue](https://github.com/LunarKittyy/Telescope/issues/new?template=bug.yml) with your **Copy diagnostics** report. [Troubleshooting](https://telescope.webcam/troubleshooting/) covers the common problems.

## Helping out

Device reports, bug reports with a diagnostics report and pull requests are all welcome. [CONTRIBUTING.md](CONTRIBUTING.md) has the details and [the docs](docs/README.md) explain how it's built.

I'd also appreciate a star if you like Telescope. It's free and helps other people find it.

Telescope is licensed under the [GNU Affero General Public License v3.0](LICENSE). The name, logo and artwork are not part of that, see [BRANDING.md](BRANDING.md). [Licences](https://telescope.webcam/licences/) explains what that means for you and lists the third-party parts it uses.

<a href="https://www.star-history.com/?repos=LunarKittyy%2FTelescope&type=date&releases=&legend=top-left">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="https://api.star-history.com/chart?repos=LunarKittyy/Telescope&type=date&theme=dark&releases=&legend=top-left" />
    <source media="(prefers-color-scheme: light)" srcset="https://api.star-history.com/chart?repos=LunarKittyy/Telescope&type=date&releases=&legend=top-left" />
    <img alt="Star history chart" src="https://api.star-history.com/chart?repos=LunarKittyy/Telescope&type=date&releases=&legend=top-left" />
  </picture>
</a>
