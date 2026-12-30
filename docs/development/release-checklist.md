<!-- covers: .github/checklist_due.py .github/check_release.py rust/app/tests/release_checklist.rs automation/release-testing rust/tools/check_package.py rust/tools/windows_move_check.ps1; checked: 68d0870fd -->
# Release checklist

Everything that has to hold before a version gets tagged. Most of it is checked by something other than a person now:

- **The Release workflow** runs the desktop tests on both systems, the Android unit tests, the package checks, the installer checks (install, update, uninstall, an unzipped copy moving to the installed one) and `.github/check_release.py` (the APK's signing key, the version in every file, what the bundles carry and the manifest's checksums). It won't publish when one of them fails.
- **`automation/release-testing/windows_pass.py`** does the Windows part against the nightly on a Windows 11 VM, driving the app the way a user would. It covers opening the exe from inside the zip, an install without an admin prompt, the first start (splash, never Not Responding), the icon, the window opening inside the screen's usable area, Install driver with one prompt for Windows PowerShell and the camera's name in DirectShow, Settings opening centred over the window and inside the screen with nothing flashing up, the other dialogs appearing inside the window, the security fix and Rename for a driver an older version registered, installing a plugin with Install and by dragging it from Explorer, Remove taking an added plugin out, Get adb and adb gone after quitting, uninstalling, updating the installed previous release, an unzipped copy updating into the installed one or in place, a copy on a network drive (the same rule as a USB stick) and an update cut short.
- **The same script's install checks** cover the setup's mode page and its all-users label, an install for all users (Program Files, a machine uninstall entry), its update through the setup with one admin prompt, its uninstall and an install into a chosen folder. Declining that prompt can't be driven there. The real-prompt item below covers it.
- **`automation/release-testing/linux_pass.py`** does the same kind of pass for Linux on a throwaway GNOME VM: installing with the README's command, the virtual camera in OBS and Firefox, a restart, uninstalling, the tarball and updating from the release before. See [its README](../../automation/release-testing/README.md#the-linux-pass).
- **`rust/tools/check_package.py`** looks into the desktop packages and checks what the updater and the setup need, FFmpeg's size and licence, what its FFmpeg can open, and that the program in them runs, knows its stamp and opens its first window without compiling it. `rust-package.yml` runs it on each package and `release.yml` runs it again on the archives it publishes, next to `installer/check.ps1 -Rust` and `rust/tools/windows_move_check.ps1`.
- **`.github/checklist_due.py`** lists which of the sections below the changes since the last release can reach.

That leaves a short pass on a real phone every release plus whatever sections are due.

## Cutting a stable release

1. Set `VERSION` to the new version (e.g. `3.1.0`) and merge that to `master`.
2. Build that commit's nightly like the release: `gh workflow run release.yml --ref master -f like_release=true`. Any merge after it brings back an ordinary nightly. Against it, run `windows_pass.py`, go through [Every release](#every-release), then run `python3 .github/checklist_due.py` and go through each section it lists.
3. Tag it and push the tag: `git tag v3.1.0 <commit> && git push origin v3.1.0`.
4. `release.yml` builds everything and publishes the release. A tag that doesn't match `VERSION` is refused.
5. Run `python tools/old_home.py <VERSION>` in `rust/` and merge the file it adds. It holds settings as this release saves them and the tests check that later versions keep all of it.
6. Run `python pictures.py` in `automation/site-media`, look at the page it makes and merge the new pictures (see [its README](../../automation/site-media/README.md#after-a-release)). They show the newest release.
7. Merge the draft PRs waiting for the release (README and website screenshots or text that show what's new). Until the release is out they would advertise the nightly. Also remove website text that a `{% <upcoming> %}` block for this version replaces.
   For 5.5.0, also remove what's only true for older versions.
   - "Hover a greyed out control on the **Camera** card to see why." in `site-docs/troubleshooting/shortcuts-and-plugins.md`
   - The two sentences after "Swap them for 7479 to 7482." in `site-docs/reference/connection.md`
   - "an older phone app" under **Sync** in `site-docs/reference/layouts.md`
   - The sentence about older phone apps under **Bracket settings** in `site-docs/reference/photos.md`
   - The section about the greyed out Preview in `site-docs/troubleshooting/missing-lenses-and-controls.md`
   - **Greyed out** in `site-docs/reference/phone-controls.md`
   - "and VB-Audio's setup prompts you to restart" and the whole sentence after it in `site-docs/guides/phone-microphone.md`
   - "Then switch the mic off and on again in Telescope." in `site-docs/troubleshooting/sound.md`, and "and restart the computer" before it (the sentence then ends "and confirm the admin prompt.")
   - "Restart afterwards, pick **CABLE Output** in your apps and switch the mic off and on in Telescope." in `site-docs/reference/sound.md`
   - In `site-docs/reference/sources.md`, add the Linux name to the headings **Spout capture** and **Spout send** and to the steps under them, with the same anchors. Rewrite **Linux** under Spout capture, since more than Spout2PW works by then
   - In `site-docs/guides/obs.md`, add **PipeWire output** to "Switch on **Spout send**" and "the **Spout send** card". "That needs OBS to share through Spout." goes
   - Under **Not listed** for webcams in `site-docs/reference/sources.md`, OBS Virtual Camera is only left out on Windows
   - The same for "Virtual cameras are left out on purpose" in `site-docs/guides/webcam-capture-card-dslr.md` and "So are virtual cameras, like OBS Virtual Camera" in `site-docs/troubleshooting/missing-lenses-and-controls.md`
   - "Telescope can't set it on Windows yet." in `site-docs/guides/webcam-capture-card-dslr.md`
   - "up to four" and "Up to three more" on `site-docs/guides/several-cameras.md`, also in its lede and description, and the "four cameras" lines in `site-docs/compare/` and `site/templates/index.html`
   - **Pair a computer** where the phone has no computer paired yet (now **Scan the code**) in the setup guides, `site-docs/guides/away-from-home.md`, `site-docs/troubleshooting/pairing-fails.md` and `site-docs/reference/connection.md`
   - Set `describes` to "5.5" on the reference pages
8. Rename `docs/roadmap/next.md` after the release (for example `3.6.md`), add it to the list in `docs/roadmap/README.md` and start a fresh `next.md` with whatever didn't make it. Patch releases go into the file of the release they patch.

The APK signing key lives in the repository secrets (see [Packaging and CI](packaging.md#ci)). Keep a backup of the keystore outside GitHub. Without it no future APK can install as an update over the current one.

## Every release

- [ ] `windows_pass.py` passes against the nightly on a VM restored to a clean snapshot.
- [ ] With the dev app and `telescope-rs dev --keep` on a real phone, a 5 second Wi-Fi drop while streaming recovers and plugging in the cable moves the stream to USB without a gap.
- [ ] What this release's notes promise works on a real phone and on both desktops.
- [ ] Camera controls (lens, exposure, WB, OIS) apply live on a real phone and match what the desktop shows.
- [ ] A call or OBS on Linux and on Windows picks up the Telescope camera and the Telescope microphone and still has them after a Stop and Start.
- [ ] `rust/Cargo.lock` and the vision pack's pins haven't drifted out of date and for every dependency bumped since the last release its entries in [Upstream bugs](upstream-bugs.md) are checked (fixed ones have their workaround dropped).
- [ ] Each phone tested for this release has its row in [Device compatibility](../device-compatibility.md) updated (`python3 tools/device_row.py` drafts one from the phone's diagnostics), along with any new reports in the Device compatibility discussions.
- [ ] `python3 tools/docs_fresh.py` flags no docs and no old website pictures, or each flagged doc has been read and bumped (see [Keeping docs fresh](../../CONTRIBUTING.md#keeping-docs-fresh)).
- [ ] Decided whether to translate this release's new texts first (`python tools/i18n.py status` in `rust/` shows what's left).
- [ ] Release notes written in `.github/release-notes/<VERSION>.md` (the release uses them; without one it falls back to generated notes).

## Only when due

`checklist_due.py` reads the comment under each heading below, which lists the files and packages that section depends on. A section is due when one of them changed since the last release. Code that everything leans on (the main window, the stream service, the protocol) is listed as shared and a change there lists every section as worth a look along with how big the change is. How far it reaches is for a person to judge. Any other file that's in no section makes the script fail until someone puts it in one. That stops the lists going stale. Put it in more than one section when unsure where a file goes.

<!-- shared: android/app/src/main/kotlin/com/telescope/MainActivity.kt android/app/src/main/kotlin/com/telescope/CameraStreamService.kt android/app/src/main/kotlin/com/telescope/Protocol.kt android/app/src/main/kotlin/com/telescope/Strings.kt android/app/src/main/kotlin/com/telescope/StreamPrefs.kt android/app/src/main/kotlin/com/telescope/CardHeader.kt android/app/src/main/kotlin/com/telescope/LateView.kt android/app/src/main/kotlin/com/telescope/FitRow.kt android/app/src/main/kotlin/com/telescope/SystemBars.kt android/app/src/main/kotlin/com/telescope/Look.kt android/app/src/main/kotlin/com/telescope/LookButton.kt android/app/src/main/kotlin/com/telescope/LookSegmented.kt android/app/src/main/kotlin/com/telescope/LookSwitch.kt android/app/src/main/kotlin/com/telescope/Springs.kt android/app/src/main/kotlin/com/telescope/Tag.kt android/app/src/main/kotlin/com/telescope/SettingsActivity.kt android/app/src/main/kotlin/com/telescope/ManageActivity.kt android/app/src/main/res/font/** android/app/src/main/assets/IBMPlexSans-OFL.txt android/app/src/main/AndroidManifest.xml android/app/src/main/res/layout/** android/app/src/main/res/values/** android/app/src/main/res/xml/** android/app/src/main/res/menu/** android/app/src/main/res/resources.properties android/app/build.gradle android/build.gradle android/settings.gradle android/gradle.properties android/gradle/** android/gradlew android/gradlew.bat .github/workflows/build-apk.yml VERSION rust/Cargo.toml rust/Cargo.lock rust/app/Cargo.toml rust/app/build.rs rust/app/src/** rust/crates/core/** rust/crates/shell/** rust/crates/ui-kit/** rust/crates/plugin-host/** rust/crates/*/Cargo.toml -->

<!-- ignore: rust/.config/nextest.toml rust/clippy.toml rust/.config/build_dates.sh rust/.config/compiled_windows.sh rust/tools/soft_shadows.py rust/tools/stress/** android/app/src/test/** android/app/proguard-rules.pro android/tools/gen_look.py docs/** site/** site-docs/** automation/** README.md README.es.md README.ru.md CONTRIBUTING.md SECURITY.md CLAUDE.md LICENSE BRANDING.md .gitignore .github/release-notes/** .github/pull_request_template.md .github/ISSUE_TEMPLATE/** .github/NIGHTLY_NOTES.md .github/DOWNLOADS.md .github/dependabot.yml .github/check_release.py .github/checklist_due.py .github/workflows/pages.yml .github/workflows/dependency-graph.yml .github/workflows/codeql.yml .github/workflows/lenslink.yml .github/codeql/** .github/DISCUSSION_TEMPLATE/** .github/FUNDING.yml .github/python_dependency_snapshot.py android/app/src/main/res/drawable*/** android/app/src/main/res/mipmap*/** android/app/src/main/res/color/** android/app/src/main/res/values-*/** rust/app/tests/** rust/crates/*/tests/** rust/crates/**/*_tests.rs rust/parity/** rust/tools/fake_*.py rust/tools/old_home.py rust/tools/check_macos.sh rust/tools/measure.py rust/ARCHITECTURE.md rust/.gitignore .github/workflows/rust.yml .github/workflows/rust-speed.yml .github/workflows/rust-arm64.yml .github/workflows/rust-macos.yml .github/workflows/deny.yml .github/workflows/scrcpy.yml rust/tools/update_scrcpy.py rust/deny.toml rust/tools/check_package.py rust/tools/write_notices.py rust/fixtures/** rust/locale/** rust/tools/i18n.py rust/tools/test_fake_launchers.py rust/tools/test_fake_install.py rust/tools/test_fake_check_package.py rust/tools/test_fake_serve.py rust/vendor/** tools/docs_fresh.py tools/joint.py tools/test_joint.py tools/device_row.py tools/site.py .github/workflows/docs.yml .github/workflows/site.yml rust/tools/test_i18n.py -->

### Windows packaging

<!-- due: installer/** .github/workflows/release.yml .github/workflows/rust-package.yml rust/tools/build_windows.ps1 rust/tools/build_ffmpeg.sh rust/tools/ffmpeg_libs.ps1 rust/tools/fetch_rnnoise.py rust/tools/windows_move_check.ps1 rust/crates/outputs/src/win*.rs rust/crates/outputs/src/mf.rs rust/crates/outputs/src/bt709.rs rust/crates/outputs/src/unitycapture.rs rust/crates/outputs/src/wait_screen.rs rust/crates/outputs/src/webcams_win.rs rust/crates/outputs/src/shared_region.rs rust/crates/system/src/splash*.rs rust/crates/system/src/winapp.rs rust/crates/system/src/registry.rs rust/crates/system/src/single_instance.rs rust/crates/system/src/update_guard.rs rust/crates/system/src/setup_move*.rs rust/crates/system/src/*_windows.rs rust/crates/link/src/winjob.rs rust/crates/link/src/adb_download.rs rust/windows/** rust/app/resources/** -->

`windows_pass.py` checks the rest of Windows packaging. These need a real phone:

- [ ] After **Get adb**, plugging a phone in and clicking its **Pair** button pairs it over USB.
- [ ] An all-users install updating from the previous release with a real UAC prompt: Yes restarts into the new version and the stream works, No leaves the old one running and offers the release page.
- [ ] After an unzipped copy updated into the installed one, Windows asks about the firewall once more and adding a phone over Wi-Fi works after allowing it.
- [ ] On a machine an older version registered the driver on, streaming works before and after **Rename** or **Reinstall for a security fix**.
- [ ] Windows 11: after **Install driver** (or **Update** over UnityCapture) the phone's picture shows in the Windows Camera app and in OBS, Automatic streaming starts and stops with the app, and uninstalling removes the camera from both.

### Linux system setup

<!-- due: tools/install.sh .github/workflows/rust-package.yml rust/tools/package_linux.sh rust/tools/package_appimage.sh rust/tools/bundle_gphoto2.sh rust/tools/build_libxml2.sh rust/tools/AppRun rust/tools/fonts.conf rust/tools/start.sh rust/tools/main_stub.py rust/tools/build_ffmpeg.sh rust/crates/outputs/src/linux_setup.rs rust/crates/outputs/src/v4l2.rs rust/crates/outputs/src/bt709.rs rust/crates/system/src/autostart.rs rust/crates/system/src/hotkeys_portal.rs -->

- [ ] With the module not loaded, Start shows a prompt once with the startup box ticked and after a reboot Start shows no prompt. Unticked, the prompt returns after a reboot.
- [ ] With the startup box ticked, the extra cameras Telescope #2 to #4 are still there after adding them and rebooting. Removing them and rebooting leaves only Telescope. A setup from before the rename shows Telescope after Unload and Load, and after a reboot too.
- [ ] Without pkexec (or with no polkit agent), Start shows the command banner, Copy command works and running it then Start streams.
- [ ] With Open Telescope when I sign in on, Telescope is in the tray after a real sign-out and sign-in (Linux and Windows).
- [ ] On a real desktop with the AppImage, a double click starts it, the app menu entry and icon work, and the password prompt for the virtual camera appears and loads it.

### Updates and settings from older versions

<!-- due: android/app/src/main/kotlin/com/telescope/Updater.kt android/app/src/main/kotlin/com/telescope/UpdateLogic.kt android/app/src/main/kotlin/com/telescope/UpdateHttp.kt android/app/src/main/kotlin/com/telescope/UpdateInstall.kt .github/write_manifest.py .github/workflows/release.yml installer/** rust/crates/system/src/updates.rs rust/crates/system/src/updates_plugin.rs rust/crates/system/ui/updates.slint rust/crates/system/src/update_guard.rs -->

- [ ] On Linux with the desktop on the previous nightly, the Update button appears, Update and restart replaces the app and it reopens on the new version with the stream working. On Windows `windows_pass.py` does the update and what's left is checking that the stream works after it.
- [ ] With the AppImage on the previous nightly, Update and restart replaces the file in place, it reopens on the new version and the app menu entry still starts it.
- [ ] Update is refused while streaming, on both apps.
- [ ] With the phone on the previous nightly, the update card offers the new build, asks once to allow installs from Telescope and the installed app shows the new version.
- [ ] With a phone app older than the desktop, a different session protocol and the cable plugged in, the Connection card says to update the phone, no stream starts and Update over USB installs the bundled APK.
- [ ] With the last release on the computer and the new phone app, the computer says it has to be updated and the phone's main screen shows "Computer app is out of date", with the computer's name on Wi-Fi. No stream starts and the pairing works again once the computer is updated.
- [ ] Settings are preserved across a restart, including each phone's own after switching between phones. After updating from the previous release every phone is still paired and streams, with its presets and settings.

### Pairing and networks

The QR code advertises desktop addresses and the phone sends LAN attempts on Wi-Fi.

<!-- due: android/app/src/main/kotlin/com/telescope/Pairing.kt android/app/src/main/kotlin/com/telescope/PairRequests.kt android/app/src/main/kotlin/com/telescope/PairedComputers.kt android/app/src/main/kotlin/com/telescope/SessionServer.kt android/app/src/main/kotlin/com/telescope/SessionEndpoint.kt android/app/src/main/kotlin/com/telescope/EndpointWatch.kt android/app/src/main/kotlin/com/telescope/LanAnnouncer.kt android/app/src/main/kotlin/com/telescope/Presence.kt android/app/src/main/kotlin/com/telescope/PresenceWorker.kt android/app/src/main/kotlin/com/telescope/PresenceSockets.kt android/app/src/main/kotlin/com/telescope/WifiLink.kt android/app/src/main/kotlin/com/telescope/UdpNetwork.kt android/app/src/main/kotlin/com/telescope/TlsIdentity.kt android/app/src/main/kotlin/com/telescope/PhoneTls.kt android/app/src/main/kotlin/com/telescope/ScanActivity.kt android/app/src/main/kotlin/com/telescope/ScanDecoding.kt android/app/src/main/kotlin/com/telescope/SetupSteps.kt android/app/src/main/kotlin/com/telescope/WaitingService.kt android/app/src/main/kotlin/com/telescope/ForegroundStarts.kt android/app/src/main/kotlin/com/telescope/Foreground.kt android/app/src/main/kotlin/com/telescope/RemoteStartNotice.kt android/app/src/main/kotlin/com/telescope/OldComputerNotice.kt rust/crates/link/** rust/crates/core/src/forwards.rs rust/tools/test_fake_presence.py android/app/src/main/kotlin/com/telescope/AccessoryActivity.kt android/app/src/main/kotlin/com/telescope/AccessoryLink.kt android/app/src/main/kotlin/com/telescope/AccessoryService.kt android/app/src/main/kotlin/com/telescope/AccessorySession.kt android/app/src/dev/res/xml/accessory_filter.xml ; packages: certifi -->

- [ ] Add a phone by QR over Wi-Fi on Linux and on Windows and by plugging in over USB on Windows.
- [ ] The setup guide ticks each step as it's done. The video stage replaces it during the first stream and it comes up again afterwards until an app has read the camera or it's closed. The APK installs through its QR download link and through its own Install over USB button.
- [ ] With USB and the debugging prompt not yet accepted, Add a source asks to allow it and pairs once it's accepted.
- [ ] A phone with Telescope open shows under Found on your network. Add brings up the same code on both screens. Codes match on the computer plus Accept on the phone pairs it (either order). Decline or a closed app is named on the computer with Try again.
- [ ] Remove the computer on the phone only, with Telescope open on the same Wi-Fi: the phone is listed under Found on your network again and Add replaces the old entry with its name and settings.
- [ ] During a USB stream, end the desktop with `kill`: `adb forward --list` is empty. Do it again with `kill -9` and start the desktop: the old forwards go and another program's stay.
- [ ] With the cable in and USB debugging allowed, remove the computer on the phone and open the phone's main screen. It stays unpaired, also after a replug, until Add a source pairs it.
- [ ] A plugged-in phone with Telescope open and USB debugging allowed pairs without a click. With the app closed it shows under Plugged in with a note to open it.
- [ ] With one phone paired with two computers, both stream (one at a time) and removing one computer on the phone leaves the other working.
- [ ] With an offline router (no WAN uplink at all), pairing still works and the QR code lists the LAN address.
- [ ] With a VPN on the desktop only (LAN access permitted), pairing works over the LAN address (the QR lists the LAN address along with the VPN one).
- [ ] With a VPN on the phone only (LAN access permitted), pairing works (tests the Wi-Fi-bound first attempt).
- [ ] With both devices on a VPN (both LAN-accessible), pairing works.
- [ ] With Tailscale on both (no shared LAN), pairing works over `100.64/10`.
- [ ] With a VPN blocking local-network traffic, pairing fails (the phone's dialog lists each address) and USB pairing works.
- [ ] With Docker, libvirt or VirtualBox installed on the desktop, the QR code doesn't advertise `docker0`/`virbr0`/`vboxnet0` addresses.
- [ ] With the phone on a tailnet the desktop isn't on, the line under the Connection status shows the phone's Wi-Fi address (not `100.64/10`) after Wi-Fi pairing and the stream works.
- [ ] On the Automatic route, plugged in uses USB and unplugged uses Wi-Fi. Plugged in with the app closed, or with a different phone on the cable, uses Wi-Fi and the card explains why.
- [ ] Pulling the cable mid-stream on USB carries on over Wi-Fi and plugging it back in can use USB again.
- [ ] Connect via USB only / Wi-Fi only is honoured, including reporting a missing cable instead of falling back (the banner's Switch to Auto works).
- [ ] With Local only on and no cable, the desktop shows that the phone accepts USB only and Start doesn't open the camera. Plug in and it streams over USB. A second machine on the network can't reach the phone.
- [ ] After the phone gets a new IP from the router, the desktop finds it again (mDNS) without re-pairing.
- [ ] With both apps on this build, presence on UDP 7483 finds a phone that gets a new IP again without re-pairing. With UDP 7483 blocked, the stream still starts over HTTPS.
- [ ] USB-only viewers hold no Wi-Fi performance lock.
- [ ] With the window closed to the tray, a phone waiting and Automatic streaming off, the phone stops getting checked (no new `/v1/ping` in its logs) and opening the window checks it straight away.
- [ ] On Linux with the USB link set up, a phone with USB debugging off that was paired with **Telescope app over USB** shows a one-time prompt to open Telescope and streams over USB accessory mode. Closing the phone app or pulling the cable mid-stream recovers. After quitting Telescope the phone is in its usual USB mode. A phone with USB debugging on is never switched: it pairs and streams through adb and stays in `adb devices` throughout.
- [ ] On Linux with USB debugging off on the phone, **Telescope app over USB** under **Add a source**, **Android** pairs it with the code on both screens. It then streams over USB and connects after a replug and a restart of Telescope without a click. A computer without the USB rule shows **Just one more step** first, and cancelling the password leaves that step there. A phone paired over Wi-Fi gets a banner the first time it is plugged in.
- [ ] Restart the phone with **Wait for my computer** on. A notification offers to keep waiting and after tapping it the computer can start the camera with the screen off.

### Streaming

<!-- due: android/app/src/main/kotlin/com/telescope/CameraSessionController.kt android/app/src/main/kotlin/com/telescope/CameraGone.kt android/app/src/main/kotlin/com/telescope/OpensInFlight.kt android/app/src/main/kotlin/com/telescope/RunGate.kt android/app/src/main/kotlin/com/telescope/StreamStateMachine.kt android/app/src/main/kotlin/com/telescope/StreamLauncher.kt android/app/src/main/kotlin/com/telescope/H264Encoder.kt android/app/src/main/kotlin/com/telescope/H264Stream.kt android/app/src/main/kotlin/com/telescope/H265Check.kt android/app/src/main/kotlin/com/telescope/H265Choice.kt android/app/src/main/kotlin/com/telescope/CodecFailure.kt android/app/src/main/kotlin/com/telescope/MjpegServer.kt android/app/src/main/kotlin/com/telescope/UdpVideo.kt android/app/src/main/kotlin/com/telescope/HttpWire.kt android/app/src/main/kotlin/com/telescope/IntervalClock.kt android/app/src/main/kotlin/com/telescope/DynamicBitrate.kt android/app/src/main/kotlin/com/telescope/DynamicFrameRate.kt android/app/src/main/kotlin/com/telescope/Overdrive.kt android/app/src/main/kotlin/com/telescope/PictureSteps.kt android/app/src/main/kotlin/com/telescope/FrameRate.kt android/app/src/main/kotlin/com/telescope/FrameGate.kt android/app/src/main/kotlin/com/telescope/PendingLimiter.kt android/app/src/main/kotlin/com/telescope/RecentRuns.kt android/app/src/main/kotlin/com/telescope/DiagnosticsExtras.kt android/app/src/main/kotlin/com/telescope/PhoneStats.kt rust/crates/media/** rust/crates/outputs/src/lib.rs rust/crates/outputs/src/convert.rs rust/crates/outputs/src/convert/** rust/crates/core/src/yuv.rs rust/crates/outputs/src/held.rs rust/crates/outputs/src/stream_output.rs rust/crates/outputs/src/stream_output/** rust/crates/outputs/src/ui_check.rs rust/crates/outputs/src/watch.rs rust/crates/outputs/ui/stream_output.slint -->

- [ ] With H.264 on a real phone, a fresh phone starts on Light and switching Format between Light and Heavy reconnects and streams on Wi-Fi and USB. Compare latency (a clock on screen) and the Mbps readout with MJPEG at the same size. A 30-minute run remains smooth, a reconnect (unplug, Wi-Fi off and on) recovers and changing resolution or lens mid-stream still works.
- [ ] With the H.264 fallback, a size the encoder refuses (4:3 4K on most phones) stops with a banner to try a lower resolution or FPS and its Switch to Heavy button streams on Heavy. A phone without an encoder switches to Heavy without a banner.
- [ ] On a phone and a graphics card with H.265, stream at 1080p with Bitrate at 2 Mbps. **Video format** in Stats changes to H.265 after about 6 seconds without a flash and the delay stays the same. **Always H.264** under Video in Settings changes it back during the stream.
- [ ] In the FPS dropdown, rates the camera doesn't list are greyed out. On a phone that lists 60, picking 60 shows about 60 in the status bar and Copy diagnostics shows what the camera did.
- [ ] With Overdrive on under Streaming in Settings and a real phone with a slow motion mode: turning it on doesn't touch the picture, 60 and 120 fps both arrive evenly at that rate and sound is in sync. Picking 30 brings back the size and manual exposure from before. The picture doesn't flash either way.
- [ ] Copy diagnostics lists RAW (or no RAW) on each camera line and a Video encoders line with hardware and software H.264 and HEVC.
- [ ] Plugging in mid-stream over Wi-Fi (Connect via Automatic) moves the stream to USB a few seconds later without a gap in the video and the mic moves with it.
- [ ] With UDP and the mic off, the phone shows Streaming. Removing the computer on the phone stops its video within a second and a lost desktop releases its UDP session within 5 seconds.
- [ ] On Wi-Fi with a fresh setup, Auto and Dynamic run over UDP. Picking a bitrate and turning **UDP on Wi-Fi** off both reconnect over TCP and changing to Heavy leaves no UDP session behind.
- [ ] On Linux with an AMD or Intel card and Hardware acceleration on, the card decodes the stream and Copy diagnostics reports it found VA-API.
- [ ] With Hardware acceleration, a driver failure resumes in software without missing setup headers and Copy diagnostics reflects the decoder still running if the preference changes mid-stream.
- [ ] On a phone that runs hot (Android 11+) stream for 15 minutes or more. The frame rate drops to 24 fps shortly before Android itself reports severe heat, the FPS readout's tooltip shows the phone got hot and it rises again once the phone cools.
- [ ] Battery and temperature alerts fire once per threshold cross and don't repeat.
- [ ] Canvas size change (Linux and Windows) restarts cleanly.
- [ ] While streaming, turn off Android's **Camera access** in the quick settings. The sound carries on, the phone shows the reason and the picture returns after turning it on again.

### Camera controls and preview

<!-- due: android/app/src/main/kotlin/com/telescope/LensLabel.kt android/app/src/main/kotlin/com/telescope/PreviewActivity.kt android/app/src/main/kotlin/com/telescope/PreviewTransform.kt android/app/src/main/kotlin/com/telescope/PreviewSize.kt android/app/src/main/kotlin/com/telescope/CameraProbeActivity.kt android/app/src/main/kotlin/com/telescope/CameraProbeCache.kt android/app/src/main/kotlin/com/telescope/CameraProbeModel.kt android/app/src/main/kotlin/com/telescope/CameraProbeRunner.kt rust/crates/effects/src/transforms.rs -->

- [ ] With the phone in the foreground, the desktop's Start and Stop control the camera, also with the screen dark. A lens, size and OIS setting picked on the desktop return after Stop and Start and the phone's Stop streaming stops the stream.
- [ ] On the Auto lens, the lens marks on the zoom slider switch to the telephoto (the dot turns lavender) and panning out of its view falls back (red dot). Sliding the zoom back and forth quickly on the telephoto doesn't turn the dot red. Scrolling the preview zooms around the mouse, dragging pans and the lens outlines show and fade.
- [ ] When dragged, the Zoom slider sticks at its marks and the pan pad sticks to the outlines of longer lenses, but neither does with the arrow keys. Brightness, Temperature and Tint don't stick. A double-click resets them all.
- [ ] With Point focus, clicking a near and a far object in the preview focuses each (with and without zoom, flip and rotation), exposure follows the point in auto and Auto returns to continuous. The pop-out works the same.
- [ ] With Presets, switching between two presets while streaming changes lens, exposure, WB, zoom and fps together. A second phone doesn't see the first one's presets. The button names the preset in use, also after a restart, and shows "changed" when you change something but not when Auto framing or automatic exposure move the picture.

### Phone camera controls

<!-- due: android/app/src/main/kotlin/com/telescope/AeHandoff.kt android/app/src/main/kotlin/com/telescope/CameraControls.kt android/app/src/main/kotlin/com/telescope/CogPanel.kt android/app/src/main/kotlin/com/telescope/ControlScales.kt android/app/src/main/kotlin/com/telescope/ControlViews.kt android/app/src/main/kotlin/com/telescope/DeviceOrientation.kt android/app/src/main/kotlin/com/telescope/FakeCameraControls.kt android/app/src/main/kotlin/com/telescope/FlipHold.kt android/app/src/main/kotlin/com/telescope/LensReset.kt android/app/src/main/kotlin/com/telescope/LensZoom.kt android/app/src/main/kotlin/com/telescope/OverlayGeometry.kt android/app/src/main/kotlin/com/telescope/PhoneCameraControls.kt android/app/src/main/kotlin/com/telescope/PhoneControls.kt android/app/src/main/kotlin/com/telescope/PreviewControlsView.kt android/app/src/main/kotlin/com/telescope/PreviewLayoutRules.kt android/app/src/main/kotlin/com/telescope/PreviewLook.kt android/app/src/main/kotlin/com/telescope/PreviewOptions.kt android/app/src/main/kotlin/com/telescope/PreviewOverlayView.kt android/app/src/main/kotlin/com/telescope/PreviewPass.kt android/app/src/main/kotlin/com/telescope/PreviewPassHost.kt android/app/src/main/kotlin/com/telescope/Spoken.kt android/app/src/main/kotlin/com/telescope/ZoomViews.kt rust/tools/test_fake_controls.py rust/crates/effects/src/transforms.rs -->

- [ ] On a real phone, tapping to focus and switching A off on any control never flashes the picture dark, also with Peaking on.
- [ ] In a dim room, switching A off for exposure keeps the picture as bright as it was. If the camera never reports a locked frame, A off still takes effect as Hold and the picture doesn't move. With the phone set to a language that writes a decimal comma, the dials show it.
- [ ] Tap to focus lands where you tapped with the phone held upright and sideways. Nothing moves while focus is off auto.
- [ ] Peaking sits on what's sharp and Magnify eases in while a finger is on the focus ruler and out again when it lifts. Zebras show on a bright window.
- [ ] With TalkBack on, swiping through the preview reads each button and slider with its value, a double tap presses it and the volume keys move the zoom.
- [ ] The level reads level on a table and turns green when the phone is level.
- [ ] With Transforms set to Flip upside down and then Any way, turning the phone changes the picture on the desktop to match.
- [ ] A lens switched on the phone shows on the desktop. A change made on the desktop shows on the phone with its toast.

### Photos

<!-- due: android/app/src/main/kotlin/com/telescope/KeptPhotos.kt android/app/src/main/kotlin/com/telescope/StillCapture.kt android/app/src/main/kotlin/com/telescope/TorchSettle.kt android/app/src/main/kotlin/com/telescope/StillCatalog.kt android/app/src/main/kotlin/com/telescope/StillJobs.kt android/app/src/main/kotlin/com/telescope/StillOptions.kt android/app/src/main/kotlin/com/telescope/StillRebuild.kt android/app/src/main/kotlin/com/telescope/CameraSessionController.kt android/app/src/main/kotlin/com/telescope/PreviewRecovery.kt android/app/src/main/kotlin/com/telescope/MjpegServer.kt rust/crates/effects/src/photos.rs rust/tools/fake_phone_still.jpg rust/tools/test_fake_still.py -->

- [ ] When a JPEG is taken while streaming on Light, the video continues (a short hitch the first time only). On Heavy it pauses for about two seconds and recovers. Either way the photo is the lens's full size, upright with the desktop's rotation.
- [ ] With RAW and JPEG together on a phone that lists RAW, the DNG opens in a raw editor with the right colours and orientation. The same with full resolution on a 50 MP or 200 MP phone, where the file is the sensor's real size.
- [ ] With Night, HDR and Bokeh on a phone whose maker offers them, the video pauses for a few seconds and picks up again without a reconnect, and the photo looks like the phone's own camera app.
- [ ] With a 10 s long exposure in the dark, an exposure bracket and a focus bracket, the brackets really step (brightness, then near to far) and the stream returns after each.
- [ ] When the lens or the size is switched during a timer, or the camera is turned off during one, the photo fails or goes ahead cleanly and the next one works.
- [ ] With the phone's Wi-Fi off during a burst, the missing photos arrive once it streams again. After cancelling one that way, none of it arrives.
- [ ] With photos waiting on the phone, removing the computer there and pairing it again brings none of them back.
- [ ] With photos waiting on the phone, scan the code again without removing anything. The phone still lists the computer once and the photos arrive with the next stream.
- [ ] In the Photos card on a phone and on a DSLR in M mode, ISO, Shutter and How many change by dragging the dial, clicking a neighbouring value, the mouse wheel and Left and Right. Holding a key repeats and stops on release. The tiles wrap cleanly when the card is narrow and Timer and Save in remain on one line.

### Microphone

<!-- due: android/app/src/main/kotlin/com/telescope/AudioStream.kt android/app/src/main/kotlin/com/telescope/AudioStreamer.kt android/app/src/main/kotlin/com/telescope/UdpAudio.kt rust/crates/link/src/audio.rs rust/crates/outputs/src/pipewire/microphone.rs android/app/src/main/kotlin/com/telescope/MicProblem.kt rust/crates/audio/**  ; packages: pyrnnoise -->

- [ ] On Linux (PipeWire), switching it on while streaming makes "Telescope Microphone" appear, a call records the phone and switching off or quitting removes it. Lip-sync looks right by eye. A 30-minute run doesn't drift and unplugging and replugging recovers.
- [ ] On Wi-Fi with the camera on, counting aloud while walking out of range and back loses few numbers and the sound is live again within a few seconds. Plugging in USB while talking repeats and skips no word.
- [ ] On Windows without VB-Cable the card offers Install VB-Cable. A prompt naming VB-Audio comes first, then it opens VB-Audio's setup through UAC and after a restart and an off/on apps record from CABLE Output.
- [ ] The meter moves with your voice even when no app is recording and its dot goes yellow on a loud clap (red with the limiter off under Audio). Mute (card and tray) gives silence without the mic disappearing from the call app. Gain changes and typed values are audible without crackle and Max gain changes the slider's range. On Windows too.
- [ ] The first permission request makes the phone's Get set up card show Microphone and allowing it there starts the audio within a few seconds without restarting the stream. Recording continues with the phone's screen off.
- [ ] With Automatic routing and mic only, plugging in USB moves the microphone too and rapid mic off and on leaves no recording held.
- [ ] With Auto level, beginning in silence or recovering from a gap doesn't turn up steady room noise.
- [ ] With Noise reduction on Linux and Windows, a fan going and some typing, a call recording loses both while speech still sounds natural and switching it mid-sentence doesn't click.

### Phone sensors

<!-- due: android/app/src/main/kotlin/com/telescope/PhoneSensors.kt android/app/src/main/kotlin/com/telescope/SensorStream.kt -->

- [ ] With a plugin using the phone's sensors, tilting the phone shows on the desktop within a moment with the back and the front camera, held upright and in landscape both ways round. Switching to another phone's stream moves the sensors there.
- [ ] The phone's sensors stop once nothing uses them or the stream ends (the `sensors` thread goes away in `adb shell top -H -p $(adb shell pidof com.telescope)`), and the video doesn't stutter while they run.

### Starting, stopping and the camera button

<!-- due: android/app/src/main/kotlin/com/telescope/BlackScreen.kt android/app/src/main/kotlin/com/telescope/BlackScreenState.kt rust/crates/outputs/src/wait_screen*.rs rust/crates/outputs/src/start_show*.rs rust/crates/outputs/src/drawn.rs rust/crates/start/** rust/crates/outputs/ui/wait_screen.slint rust/crates/system/src/startup.rs rust/crates/system/ui/startup.slint rust/crates/system/src/single_instance.rs android/app/src/main/kotlin/com/telescope/CameraOwnership.kt -->

- [ ] Start set to "When the phone is ready": opening the phone app (or plugging it in) starts the stream, Stop ends the stream and it doesn't restart until the phone leaves and returns, and closing the window leaves it running in the tray.
- [ ] With Start set to "When an app opens the camera" and Stop to "When no app uses the camera, if it started the stream" on Linux and Windows, opening the camera in OBS or a call starts the stream and closing it stops it 15 s later.
- [ ] Windows, Stop set to "when no app uses the camera, even if you started it": a stream started manually before any app opened the camera stops after the wait.
- [ ] To test Camera off, press the camera button under the preview in a call using both Telescope devices. The call shows the wait screen and still hears the mic, the phone's camera light goes out and the tray icon loses its red dot. Press it again and the picture returns.
- [ ] To start with the mic only, press the camera button with the mic on, then **Start mic only**. The phone opens no camera and the call hears the mic. Stop and restart Telescope and check the button still reads **Start mic only**. With Start set to "When an app opens the camera", opening the camera still starts with the picture.
- [ ] With the mic on and Stop set to "when no app uses the camera": turn the camera off in the call. After the wait only the camera turns off and turning it back on in the call restores the picture.
- [ ] With a phone in the background (screen off, **Wait for my computer** on), turn the camera off and on again. It resumes and if another app holds the camera it remains off with a banner explaining why.
- [ ] With the wait screen, a chosen image and a GIF reach apps and Mirror flips them. Starting and stopping a stream while a call has the camera open leaves the call showing the picture.
- [ ] Watch **Camp** as the wait screen in a call for a minute. The stars turn slowly, a line typed under the pictures shows within a second and picking another screen doesn't show black. With **Start animation** on **Wait screen**, Start turns it into star trails and opens onto the live picture.
- [ ] With the camera open in a call and a Start animation picked, pressing Start plays it over the wait screen and opens onto the live picture without a black or frozen frame. With Blur now on, only the blurred picture shows through it. After Wi-Fi drops out for a moment the picture returns without the animation.
- [ ] Tray minimise and restore work.
- [ ] For the phone app's Black screen, tap it next to Preview while streaming and once with no stream. The screen goes pure black at the lowest brightness without the status and nav bars and the stream doesn't stutter going in or out. One tap shows the hint, a double tap or Back shows the app again and the brightness returns. Starting or stopping the stream from the computer leaves it black. The power button and the Home button leave it black too: the app is still black with the hint showing when you return, and only a double tap or Back shows it.

### Browser camera

<!-- due: rust/crates/link/src/browser/** rust/crates/link/web/** -->

- [ ] On an iPhone in Safari, scan the code, tap through the certificate warning and press Start. Video and mic reach the virtual camera and mic, the screen remains on and after locking the phone and returning to the page the stream picks up again. Flip camera flips lenses.
- [ ] For the Black screen (portrait and landscape), the page goes black and, on Android, full screen without the status and nav bars. One tap shows the hint and fades again, a double tap shows the page again and the stream goes on throughout.
- [ ] On an iPhone the Black screen opens a black video in the system player and hides the status bar, the stream goes on behind it and closing the player shows the page again.
- [ ] Android in Chrome and a second computer's browser behave the same. Resolution and Frame rate on the card change what arrives. New link drops the browser and the old code stops working. Opening the link in a second tab replaces the first.
- [ ] Bookmark the card's **Link** on a phone and on a laptop, restart Telescope and open both. Each connects as the same camera with its settings and without a new certificate warning. A page left open during the restart reconnects. Removing the camera stops it.
- [ ] On Windows with the network set to Private, the `.local` link opens from an Android phone and an iPhone. With Tailscale the **Tailscale** link under **Other links** works from mobile data.
- [ ] On Windows the firewall prompt (or a rule) lets port 7481 through and picking a phone again stops the server.

### LensLink Camera

<!-- due: rust/crates/streams/src/lib.rs rust/crates/streams/src/added.rs rust/crates/core/src/socket.rs rust/crates/streams/src/feed.rs rust/crates/core/src/h264.rs rust/crates/streams/src/lenslink/** rust/crates/streams/src/usbmux/** -->

- [ ] With the LensLink app's camera started on an iPhone, **Add a source**, **iPhone and iPad**, **LensLink** lists the phone under Found on your network. **Add** picks it and Start shows the picture. With the app set to HEVC, HDR or Log, Telescope switches it to H.264 in standard colour and the picture arrives. While the app is waiting for the camera the preview shows "Start the camera in LensLink". Stop works at any point.
- [ ] Adding the same phone by its IP address works too. It is still there after a restart, can be renamed, hidden and removed, and a phone added from the list is still reached after its address changes.
- [ ] The Camera card appears a moment after a LensLink stream starts. Try each control on a real iPhone: lens, zoom (Transforms card), Exposure on Auto, Manual, ISO and Shutter, Brightness, White balance with tint, Focus, Stabilisation, Anti-flicker and Torch. Going to Manual doesn't make the picture jump. A control the phone lacks isn't there.
- [ ] Change the same things in the LensLink app. The card follows within a second.
- [ ] **Pick from the preview** under White balance, then click a white sheet. The white balance goes to Manual at a value that makes the sheet neutral, also with the picture zoomed, flipped or turned.
- [ ] Starting a stream on a phone you never set up leaves LensLink's resolution and frame rate alone. Pick each resolution, frame rate and Quality on the **Stream output** card. The phone changes to it, the picture carries on afterwards and Stop and Start keep the choice. A change made in LensLink stays.
- [ ] With **Send phone mic to OBS** on, the **Microphone** card lists the phone's microphones. Each one you pick is heard and is picked again after a restart.
- [ ] Set a few controls, then turn the iPhone's Wi-Fi off and on. The stream reconnects with the same settings. Stop and Start and a preset apply them too.
- [ ] Tap **Arm Remote Start** in LensLink. Start in Telescope turns the camera on and Stop turns it off. Stop leaves a camera that was started on the phone running. Telescope doesn't restart a camera that was stopped on the phone.
- [ ] LensLink's home screen names the computer. Its on-air light is on only while an app uses the virtual camera.
- [ ] An older LensLink version (before remote start was armed) still streams, with the controls it has.
- [ ] `dev --keep --lenslink <phone ip>` and plain `--lenslink` still list a LensLink Camera source that streams.
- [ ] Turn the Microphone card on with **Send phone mic to OBS** on in LensLink. The phone's voice comes out of the virtual mic for a few minutes without clicks or gaps and the meter moves. Turning that toggle off brings up a hint on the card to turn it on. The sound returns within seconds of doing so.
- [ ] With the iPhone on a cable and Wi-Fi off, **Add a source**, **iPhone and iPad**, **LensLink** lists it under Plugged in with its name. **Add** picks it, picture and mic arrive and it is still there after a restart. Unplug the cable, then close LensLink. The card or the waiting screen shows what to do each time and streaming resumes once it's done. Reset **Location & Privacy** on the iPhone and tap Trust only when asked. Check Windows with Apple Devices installed, and without it the page asks for Apple Devices or iTunes.
- [ ] With two iPhones plugged in, each added one streams from its own phone.
- [ ] `dev --keep --lenslink usb` still streams from the iPhone on a cable.

### Network stream

<!-- due: rust/crates/streams/src/lib.rs rust/crates/streams/src/added.rs rust/crates/core/src/h264.rs rust/crates/streams/src/network/** rust/crates/streams/src/mic.rs rust/crates/media/src/sound.rs -->

- [ ] **Add a source**, **Network stream**, **RTSP** with a camera's address adds it, Start shows the picture and Stop works while it is still connecting. So does a camera that sends H.265. One that sends 10-bit H.265 gets a note about 8-bit instead.
- [ ] **SRT** and **RTMP** with a port: the address under the port is this computer's and follows the port typed. Start waits for the app, the picture arrives once it sends to the copied address and returns after the app stops and starts again.
- [ ] With sound in the stream the **Microphone** card can be switched on once it runs and an app hears it in time with the picture, also after 10 minutes. A stream without sound leaves the card as it is for a webcam.
- [ ] Run `python3 docs/development/pretend_camera.py --key cat` on another computer and add its address as **HTTP**. After Start the Camera card has a field for the key and `cat` starts the picture. Zoom, Torch, Exposure, Aperture and Night light change the picture. A preset sets Aperture again. After stopping and restarting the script the picture returns with your settings. With `--all`, stream **Swap** and **Ring** at the same time: the controls on the card follow the lens and the zoom ring.
- [ ] Added streams are still there after a restart, can be renamed, hidden and removed. `dev --keep --srt-listen 9000` still lists a Network stream source.

### Moblin

<!-- due: rust/crates/streams/src/lib.rs rust/crates/streams/src/added.rs rust/crates/streams/src/cable.rs rust/crates/core/src/socket.rs rust/crates/streams/src/feed.rs rust/crates/core/src/h264.rs rust/crates/streams/src/mobcam/** rust/crates/streams/src/usbmux/** -->

- [ ] Go live in Moblin with a new Mobcam stream (it starts on H.265) and plug the iPhone in. **Add a source**, **iPhone and iPad**, **Moblin** lists it under Plugged in with its name. **Add** picks it and Start shows the picture the right way up.
- [ ] Change the resolution in Moblin and the picture carries on at the new size. Change the codec to H.264/AVC and it returns. Close Moblin and open it again and the picture returns. Stop works at any point and the source is still there after Telescope restarts.
- [ ] Pull the cable and the card reads Not plugged in. Plug it in again and the stream resumes.
- [ ] Before tapping Trust the waiting screen shows the next step. On Windows without Apple Devices or iTunes the step names what to install.
- [ ] With both **Moblin** and **LensLink Camera** on, each one's step lists the same plugged-in iPhone. Switch one off and restart. The other still lists it and streams.
- [ ] The **Microphone** card can be switched on once the stream runs and an app hears the iPhone in time with the picture. Try AAC and Opus in Moblin, after 10 minutes and after pulling the cable.
- [ ] `dev --keep --mobcam` still streams from the iPhone on a cable.

### Android through scrcpy

<!-- due: rust/crates/streams/src/lib.rs rust/crates/core/src/socket.rs rust/crates/streams/src/feed.rs rust/crates/core/src/h264.rs rust/crates/core/src/adb.rs rust/crates/streams/src/scrcpy/** rust/crates/streams/scrcpy/** rust/crates/streams/ui/scrcpy.slint -->

With an Android 12 or newer phone that has USB debugging on. The Telescope app isn't needed.

- [ ] Plugged in, **Android through scrcpy** in the source picker starts a stream. With the screen on, start it with the phone upright and on each side, for Back and Front. The picture is upright each time. Switching Camera between Back and Front, and picking another Resolution and Frame rate, changes what arrives.
- [ ] After `adb pair` and `adb connect` over Wi-Fi with the cable out, the phone shows on the card as (Wi-Fi) and streams.
- [ ] Unplugging the phone mid-stream shows the wait screen and plugging it back in picks the stream up. Switching the phone's Wi-Fi off and on does the same for a wireless one.
- [ ] With the Telescope app on the same phone streaming, starting this source shows that the app is using the camera. The app's stream carries on.
- [ ] Stop works at once while streaming and while it waits for a phone, and no `scrcpy` process is left on the phone (`adb shell ps -A | grep app_process`).
- [ ] The picture shows in a call app or OBS through the virtual camera and the Camera card is hidden.
- [ ] Switching the mic on from the Microphone card mid-stream puts the phone's sound on the virtual mic without restarting the picture, on USB and over Wi-Fi. Switching it off leaves the picture running, and after Stop the mic is silent.

### Webcams

<!-- due: rust/crates/outputs/src/webcam*.rs rust/crates/outputs/src/scan_pace.rs rust/crates/outputs/src/webcam/** rust/crates/outputs/src/webcam_capture/** rust/crates/outputs/src/webcams/** rust/crates/outputs/ui/webcam.slint -->

- [ ] A USB webcam shows in the source picker under its own name, and Telescope's own cameras don't. Start streams it to the virtual camera and Background, Chroma key and Transforms work on it.
- [ ] On Linux OBS Virtual Camera joins the source picker a few seconds after **Start Virtual Camera** in OBS and leaves it after **Stop Virtual Camera**. Streaming it, a stop in OBS shows the wait screen and a start brings the picture back. With Telescope's camera in the OBS scene too, both programs keep running and close normally.
- [ ] Resolution and Frame rate on the Webcam card change what arrives. 1080p at 30 fps on a USB 2 webcam shows MJPEG on the card.
- [ ] With the webcam open in another app (a browser's camera test page will do) Start gives a banner naming the app on Linux. Closing it there lets the stream start without any button press.
- [ ] Unplugging the webcam mid-stream shows the wait screen and plugging it back in picks the stream up again. Plugging one in while Telescope runs adds it to the picker within a few seconds.
- [ ] On Linux, from the AppImage or tarball on a machine without libgphoto2 installed, an older DSLR in live-view mode shows in the picker and streams. When it ends live view after a few minutes the stream continues. With the camera mounted in the file manager you are asked to unmount it.
- [ ] On the same DSLR set to M, the Webcam card has a focus jog with a Focus button beside it, Aperture and Exposure dials and White balance, and each changes the live picture (Aperture on a D5100 about a second after the last click, when live view restarts once). Zooming the lens changes the aperture and the apertures offered, and the card follows within a couple of seconds. Dragging the jog toward Near or Far continues moving the focus (the further out the handle, the bigger the steps), a click beside the handle is one small step, and letting go springs the handle back and stops the focus at once, with no steps left running afterwards. The arrows and the mouse wheel step Aperture and Exposure, and clicking the value opens the whole list. Turning the dial to a scene mode empties the list within a couple of seconds.
- [ ] On Windows with a Nikon and then a Canon in PTP mode over USB (no driver swapped), the camera is in the Webcam picker and shows live view, and focus, Focus, Aperture, Exposure compensation and White balance work. `cargo test -p telescope-outputs a_real_camera_gives_live_view_frames -- --ignored --nocapture` gets a frame first. The Photos card on the same camera takes a JPEG, a RAW and a RAW and JPEG photo (with a timer too), the files land in the Save in folder, live view returns afterwards, and the camera's card holds no new files
- [ ] The Webcam card shows only the settings the camera has. Exposure on Manual makes Exposure time work, the change shows in the picture and after an unplug and replug (or a Stop and Start) the camera has it again. Reset restores the defaults.
- [ ] On Windows the same applies, and a camera with a built-in webcam mode or an HDMI capture card also shows up and streams.

### Spout capture

<!-- due: rust/crates/outputs/src/spout/** rust/crates/outputs/src/spout_shared/** rust/crates/outputs/src/pipewire/** rust/crates/outputs/src/pipewire_camera.rs rust/crates/outputs/ui/spout.slint rust/crates/outputs/src/spout_send/** rust/crates/outputs/ui/spout_send.slint -->

On Linux the two plugins are called PipeWire output and PipeWire input.

- [ ] Spout send (Streaming). With a stream running, **Share this stream** on the Spout send card makes a sender called Telescope and the phone's name. On Windows OBS's Spout source and a Spout demo receiver show the picture and follow a size change, on Linux OBS's PipeWire capture lists it as a camera and keeps showing it after a 90 degree turn, between black bars. Switching it off or stopping the stream removes it within a few seconds. With Several cameras on, the stream going to the Telescope camera shares the combined picture
- [ ] Spout send's **Transparent background** shares a cut-out stream. A program that lays pictures over others shows the person with nothing behind them. The virtual camera still shows the normal picture. Switching it off returns Background to what it was
- [ ] Windows with Spout capture switched on. A Spout sender (OBS with its Spout output, or Spout2's demo sender) shows in the source picker under its own name. Start streams it at the frame rate on the card with the right colours. Background works on it.
- [ ] Closing the sender mid-stream shows the wait screen and opening it again picks the stream up. Stop is instant.
- [ ] On Linux with PipeWire input off, **Add a source**, **Another program** opens Plugins with it switched on. After the restart `gamescope -- vkcube` shows in that list and in the picker. It streams with the right colours. Start a screen share in a browser and a stream with **Share this stream** on. Neither shows up in the list and webcams don't either.
- [ ] On Linux a Windows game or program sending Spout under Proton with Spout2PW shows in the picker and streams the same way. With PipeWire stopped when Telescope starts and started later, the sender still shows up.
- [ ] Linux, from the AppImage on a machine without libpipewire. Telescope starts and PipeWire input lists nothing.
- [ ] Fedora, after a restart and with no stream started. Firefox lists Telescope once and shows the wait screen. With Firefox showing a stream, `systemctl --user restart wireplumber` leaves the picture moving. Telescope is listed once after Firefox lets the camera go

### On Air sign

<!-- due: rust/crates/effects/src/on_air*.rs rust/crates/link/src/web.rs -->

- [ ] With On Air sign switched on, a tablet or phone opens the sign from its code, taps through the certificate warning and goes full screen with the screen remaining on. Joining a call turns it red within about a second and leaving turns it back about six seconds later.
- [ ] A webhook to Home Assistant (or any hub) switches a light on and off with the default POST and with a GET payload. Stopping the hub gives one banner rather than one per change.
- [ ] On Windows the firewall prompt (or a rule) lets port 7482 through. New link makes an open sign show that its link doesn't work any more.

### Settings, keyboard and folding

<!-- due: rust/crates/system/src/shortcuts.rs rust/crates/system/ui/shortcuts.slint rust/crates/system/src/hotkeys*.rs rust/crates/system/src/keys.rs rust/crates/system/src/tray*.rs rust/crates/system/src/boundary.rs rust/crates/system/src/icon.rs rust/crates/system/src/memory.rs rust/crates/system/src/lib.rs rust/crates/system/src/version.rs rust/crates/system/src/test_bus.rs rust/crates/system/src/closed_windows_tests.rs rust/crates/setup/** -->

- [ ] The Plugins tab lists Sources first and Streaming and Extras hold what they should. Cards in the main window keep the colours and order of the last release.
- [ ] Every Settings tab opens and the settings button shows the window again on the tab it was left on.
- [ ] For folding, clicking a card title and a section title folds and unfolds them, Tab reaches the titles and Space or Enter toggles them. A shortcut for a control in a folded card still works. Folds return after a restart.
- [ ] While streaming, right-click a button in the header bar, preview bar and status bar and pick **Edit buttons**. Hide one in each bar, with the mouse and with Tab and Space. They're gone after **Done** and after a restart, the stream didn't stop and their shortcuts still work. Try it in the narrowest window too.
- [ ] Tab through the tiles and switches, use rotation and pan shortcuts saved before this release, pan with arrow keys and Home on the pan pad, open and pick from a dropdown with the keyboard.
- [ ] With Orca on Linux and with Narrator or NVDA on Windows, start and stop a stream, change the zoom, open and close a dialog and pull the phone's cable without looking. Each control is read with its name and value and the lost phone is read when it happens.
- [ ] In the Sources tab, the dots (and a right-click) on a row rename a phone, a plugged-in webcam and the Browser camera and give each a colour that the picker shows too and a restart keeps, the name field under This computer changes what a newly paired phone shows, the eye hides a source from the picker and added browser cameras are listed under Your sources. An old config opens with the Browser camera added and the phones where they were.
- [ ] With plugins, installing a newer `.zip` of an added plugin asks, replaces it with its settings preserved and leaves it switched off. One with a GitHub `repo` shows its link and, once a release is newer, a line about it on its tile. **Install updates without asking** asks before it goes on.

### MCP server

<!-- due: rust/crates/system/src/mcp.rs rust/crates/system/src/mcp_bridge.rs rust/crates/system/src/mcp_stats.rs rust/crates/system/src/remote.rs rust/crates/system/ui/mcp.slint rust/crates/shell/src/touched.rs rust/crates/system/src/single_instance.rs rust/crates/core/src/settings.rs site-docs/reference/mcp.md -->

- [ ] With the plugin off, `telescope mcp` started by an AI app still starts and shows where to switch it on. After switching **MCP server** on and restarting, the same app connects without restarting it and Telescope shows a notification for the first connection.
- [ ] In Claude Desktop and one other MCP client (set up as in `site-docs/reference/mcp.md`): `status`, `describe` and `get` answer and `set` with Colour grading's Contrast moves the slider in the card and the picture at once. A wrong value names the problem and changes nothing. `revert` restores the old value and leaves a slider moved manually untouched.
- [ ] With a phone streaming and Colour grading on, `measure` gives numbers while sitting still and explains why when the stream is off. Asking a model to colour grade the picture ends with sensible sliders and nothing outside the ranges.
- [ ] With a phone streaming, `stats` and `watch` give the numbers the Stats card shows (also with the Stats plugin off), and the stream and phone camera actions are refused.
- [ ] On the **MCP** button in the header bar, the dot shows when an AI app is connected, it lights while the AI reads or changes something, the left side opens the MCP tab and the right side undoes what the AI changed (greyed out with nothing to undo). On the MCP tab, **Read only** makes `set`, `revert` and `run_action` refuse with a line in the activity list marked as refused, and the last 30 calls are listed newest first.
- [ ] When the AI sets Colour grading's Contrast and Temperature, those two sliders get an outline for about a second and a half. With the card folded nothing opens.

### Several cameras in one picture

<!-- due: rust/crates/effects/src/compos*.rs -->

- [ ] With two real phones streaming (Linux and Windows), switching on **Several cameras in one picture** under **Streaming** shows the One picture card. **Start from** Big and small, then drag, resize (plain, Shift to stretch, Alt to crop), zoom and right-drag a stream in **Edit picture…** while the call app shows the picture on the Telescope camera. Borders, corners and a background picture show there too and the second phone's own camera still works.
- [ ] Save two layouts, bind one to a key, save a preset with each and switch between them by key and preset. After stopping the second phone the camera shows the first alone within 3 seconds. The second one is in the picture again once it's restarted. Turning off the first phone's Wi-Fi doesn't freeze the second in the picture. With an upright phone on Telescope and a landscape one on Telescope 2, moving the mic to the second leaves the picture upright on Telescope.

### 3D from two phones

<!-- due: rust/crates/effects/src/stereo*.rs rust/crates/effects/ui/stereo.slint rust/crates/effects/web/headset.* -->

- [ ] With two real phones of the same model, both on the newest phone app, switching on **3D** under **Streaming** shows the 3D card. With both streaming the Telescope camera shows **Side by side** in a call app, the badge shows **In sync** or **Rough sync** and moving a hand quickly in front of both shows little ghosting. **Swap eyes**, **Depth** and **Height** (inside **Fine tune**) change the picture as the card describes and the reset in the card's header restores them all. **Red/cyan** looks right through glasses, with greys remaining grey.
- [ ] Two phones of different models: **Match** puts both on manual exposure with the same shutter (check the Camera card on each), moves the right phone's ISO within a few seconds until the two pictures are about as bright and the badge ends on **Matched** (or **Partly matched** on a scene one phone can't reach). The colours of the two eyes look closer afterwards and **Reset match** takes the colour curve off again. With one phone running the button is greyed out. **Size** starts from the lenses (a phone with a different lens on each side). **Timing** inside **Fine tune** moves the right eye. **Left tilt** and **Right tilt** each turn one eye.
- [ ] Open **Headset** in a VR headset browser on the same Wi-Fi. The link opens after the certificate warning. The flat page shows the picture and reads **Connected**. **Enter VR** puts the left half in the left eye and the right half in the right eye about 2 metres ahead at a comfortable size with no stutter for a minute. Switching **Headset** or 3D off, or **New link**, ends it. Privacy blur turned on shows the same blur on the headset (and the Wait screen shows there too), not the live picture. On Windows the firewall allows the port in the link through (7484 by default).
- [ ] With a phone and a webcam, the badge shows **Not synced** and the picture still goes out. Stopping one phone returns the other to the Telescope camera alone within 3 seconds and switching 3D off does the same. A phone whose picture freezes while it remains connected makes the badge show **Waiting** and the camera goes on moving from the other phone.

### Vision effects

<!-- due: rust/crates/core/src/yuv.rs rust/crates/core/src/person_*.rs rust/crates/core/src/second_look.rs rust/crates/person-net/** rust/crates/media/src/gpu_person.rs rust/tools/teach_person_net.* rust/crates/vision/** rust/crates/effects/src/background.rs rust/crates/effects/src/framing.rs rust/crates/effects/src/fun_*.rs rust/crates/effects/src/face_exposure.rs rust/crates/effects/src/privacy_blur.rs rust/crates/effects/src/vision_row.rs rust/tools/build_vision_pack.py rust/tools/vision-pack-requirements.txt rust/tools/build_matting_pack.py ; packages: mediapipe -->

- [ ] With Auto framing (Linux and Windows), switching it on under **People** asks before downloading, shows the progress and after **Restart now** its card shows. Auto framing follows you while streaming from a real phone, widens when you hold a hand out and zooms back out when you leave, also at 90, 180 and 270 degrees and flipped. Zoom and Pan in Transforms grey out while it's on. With it off **Remove download** deletes the download.
- [ ] Background blurs and puts a picture behind you without a download, on Linux and Windows, with a separate graphics card and with an integrated chip. Wave a hand in front of a detailed background: the edge follows it and no sharp patches of the room show, also in the first second after switching it on.
- [ ] On a computer without a graphics card and with **Power-saving effects** on, switch Background on, sit down with a second person and have them walk out quickly. Their outline goes with them. Repeat it alone, with a 640 x 360 webcam and with the picture upside down. An upside-down picture is cut out right within a few seconds.
- [ ] With two real phones streaming over Wi-Fi, one on **Auto** and one on **Dynamic**, slow the connection of the one that isn't shown (walk away with it). **Adjusting** lists **Lower bitrate** under its name. **Use a fixed bitrate** there takes only that row away and it stays away after switching between the phones
- [ ] With two or more real phones on weak Wi-Fi and one of them in a call, the others get smaller one at a time and the one in the call plays smoothly. **Adjusting** lists **Lighter stream** under the names of the smaller ones. On good Wi-Fi they return to full size within a few minutes.
- [ ] With **Power-saving effects** on and Auto framing at Head or Chest on a real phone, the **Adjusting** list shows **Framing by face** and the framing still follows you. Turn your head away, hold a hand out with **Show hands**, move to Waist or bring a second person in and it follows your body again without a jump. **Follow your body** turns it off until Telescope restarts. A copy that still has the vision download from before this version works without downloading again.
- [ ] Background's **High quality** (Linux and Windows) is off by default. Switching it on offers its own download with a note about the processor, and until it has finished the normal cutout still works. Afterwards hair and edges are cleaner and the mask is steady in a still room. Switching the camera, the resolution or the stream off and on doesn't leave a ghost of the old picture in the cutout. **Remove download** deletes it too.
- [ ] With the Fun pack on a real phone, clones and the cloak follow you, light painting draws with a torch and the retro looks hold 30 fps at 1080p. With a second camera streaming, take an empty room on each and select them in turn. An app that uses either camera never shows you, not even for a moment. Datamosh on Light smears when you move, **Clean up** and switching it off restore the picture within a second and on Heavy the card states it needs Light.
- [ ] With Expose for my face on a real phone and a bright window behind you, the face gets lit right within a couple of seconds, a small head move doesn't change the exposure, walking out holds it and a tap on the preview controls it until **Follow my face**.
- [ ] With Privacy blur on a real phone, a second person walking in blurs the whole picture within a second and it stops about 4 seconds after they leave. Try each choice in the dropdown (**Show the wait screen** with your own wait screen image too) and **Blur now** from a keyboard shortcut.

### Preview tools and picture plugins

<!-- due: rust/crates/effects/** -->

- [ ] With Cinema tools on a real phone using manual focus, peaking sits on what's sharp and moves as you turn focus, zebras and false colour show on a bright window and clipped highlights, each scope shows and none of it reaches a call or OBS. Also in the pop-out.
- [ ] With Level on a real phone and both the back and the front camera, tilting it turns the line the same way the picture turns, it sits still on a table and turns green when level, pitch goes up as the camera looks up, and flipping or rotating under Picture leaves it right.
- [ ] With Desk mode on a real phone pointed at a sheet of paper, marking the corners straightens it in a call, a standing page isn't distorted (the pad's width and height fix what Auto gets wrong), Contrast and Black and white make handwriting readable and moving between phones leaves each one's corners as they were.
- [ ] With Chroma key, a real green screen and a real phone, Green keys it cleanly with even light, Picked keys the colour clicked on the preview, Spill takes the green off hair and skin and a picture fills the frame in a call.
- [ ] With QR codes on a real phone, a Wi-Fi code from another phone's share screen puts the password on the clipboard (Linux with the window in front and behind, where Copy has to step in, and Windows) and a printed link code reads from arm's length.
- [ ] During a pick on the preview (Desk mode's corners or Chroma key's colour), the clicks go to the pick instead of focusing or panning, Esc and a right click cancel it, scrolling still zooms and the corners remain on the same spot while zoomed, flipped and rotated.

### Name tag

<!-- due: rust/crates/effects/src/name_tag.rs rust/crates/effects/src/tag.rs -->

- [ ] With Name tag switched on, a name, pronouns and second line show in a call on Linux and Windows in each style, position and size, and a preset restores the tag it saved. Mirror in Transforms flips the picture but not the text.
- [ ] A name in Arabic or Hebrew, one in Chinese or Japanese and one in Hindi show with the right letters on both desktops (no empty boxes), and the right-to-left one starts from the right.

### Colour grading

<!-- due: rust/crates/effects/src/colour_grading.rs rust/crates/effects/src/grade.rs rust/crates/effects/src/cube.rs -->

- [ ] On Linux and Windows, streaming 1080p60 from a real phone, switch Colour grading on under **Look**, drag the wheels and curves and load a `.cube` LUT. The frame rate in the status bar remains at 60 and Copy diagnostics shows the colour pipeline's time a frame.
- [ ] Compare shows the ungraded picture left of the line on the preview while a call sees the whole picture graded. The header switch switches the grade off and on again.
- [ ] Export grade… writes a `.cube` that gives the same look in another program (OBS's LUT filter or Resolve). Two phones each have their own grades and a preset restores its grade.

### Filters

<!-- due: rust/crates/effects/src/filters.rs rust/crates/effects/src/filters_cpu.rs rust/crates/effects/src/filter_*.wgsl -->

- [ ] On Linux and Windows, streaming 1080p60 from a real phone in a dim room, Denoise and Over time clean up the noise without a ghost behind a hand waved in front, Sharpen and Clarity make the picture crisper with no white outline, and Vignette, Glow and Film grain show in a call after the grade. The frame rate in the status bar remains at 60 and the filters still work with a game in front (the card busy).
- [ ] Skin smoothing with the vision download softens a face and leaves the eyes, brows and hair sharp. Without the download the card explains why it can't. A preset restores the filters and two phones each have their own.

### Notes next to the lens

<!-- due: android/app/src/main/kotlin/com/telescope/Notes.kt android/app/src/main/kotlin/com/telescope/NotesActivity.kt android/app/src/main/kotlin/com/telescope/NotesPlacement.kt rust/crates/effects/src/notes.rs -->

- [ ] Switch Notes on under **On screen**, stream from the front camera and send a few lines. They open on the phone right under the camera (on a notch, a punch hole and a phone without either), Play scrolls them, Next and Previous step a line and a shortcut or presenter clicker bound to Next works. Turn the phone sideways and the text moves beside the lens. The stream doesn't stutter while they scroll.
- [ ] With Telescope in the background on the phone the card prompts you to open it and opening it shows the notes. Back closes them until you send again, and stopping the stream takes them away.
