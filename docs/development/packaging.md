<!-- covers: .github/workflows .github/check_release.py rust/tools installer rust/windows rust/crates/system/src/update_guard.rs rust/crates/vision/src/pack.rs rust/crates/vision/vision_pack.json rust/crates/vision/matting_pack.json rust/crates/streams/scrcpy rust/crates/streams/src/scrcpy/protocol.rs; checked: 68d0870fd -->
# Packaging and CI

How the desktop app is packaged and what each workflow does. [Building](building.md) covers building and trying a change.

## Package the app

The desktop app packages into the shape the old Python release had, which lets the Python app's updater install it ([the update path](#the-update-path)). `release.yml` runs everything below through `rust-package.yml`.

FFmpeg comes first. `rust/tools/build_ffmpeg.sh` makes a small LGPL build with only the decoders the app opens and the demuxers and protocols for RTSP, SRT, RTMP and HTTP streams (about 6 MB instead of about 170 MB) and it needs Ubuntu 22.04 for both targets, Windows' through mingw:

```bash
docker run --rm -v "$PWD:/src" -w /src ubuntu:22.04 bash -c '
  apt-get update && apt-get install -y --no-install-recommends build-essential cmake curl ca-certificates xz-utils nasm patchelf pkg-config \
    libva-dev libdrm-dev zlib1g-dev gcc-mingw-w64-x86-64-win32 g++-mingw-w64-x86-64-win32 libz-mingw-w64-dev
  bash rust/tools/build_ffmpeg.sh linux rust/target/ffmpeg-linux
  bash rust/tools/build_ffmpeg.sh windows rust/target/ffmpeg-windows'
```

The Linux build needs `--enable-libdrm`. Without it FFmpeg decodes on the graphics card but can't share the pictures with Vulkan, and each one is copied through memory. `check_package.py` fails the package when that's missing. A build that links the system's FFmpeg doesn't show the problem.

The script also builds libsrt (a pinned version and checksum, static and without encryption) into libavformat. It is MPL-2.0: its licence and source address go into `THIRD_PARTY_NOTICES.txt` next to FFmpeg's. The script makes one change to it: the Windows destructor returns at once, because otherwise the app could stay running after it quit once a stream had come in over SRT. The only protocols turned on are tcp, udp, rtp, rtmp and srt, and `check_package.py` fails the package when a protocol or demuxer the network stream source needs is missing or others come along. An SRT sender with a passphrase can't connect, since the build has no encryption.

The GPL build with libx264 is only for the tests, which need an H.264 encoder.

On Linux `rust/tools/package_linux.sh --ffmpeg DIR --channel nightly --build 123 --commit <sha>` writes the folder that becomes `Telescope-linux.tar.gz`. Build it on Ubuntu 22.04 as well, because the machine it's built on sets the oldest Linux it runs on. Besides the program it contains a `start.sh`, a `main.py` that only hands over to `start.sh` and a `telescope/` folder with the stamp, because the Python updater turns down a tarball without the last two. FFmpeg is in `lib/`. `lib/fallback/` has libva for a system that has none (`start.sh` only uses it then, because a system's own libva already knows where its video drivers are). `lib/fallback-fonts/` does the same for fontconfig and what it needs, in a folder of its own so that a missing libva can't put those ahead of the system's.

`rust/tools/package_appimage.sh BUNDLE OUT` turns that folder into `Telescope-x86_64.AppImage`. It needs `squashfs-tools` 4.5 or newer and `curl` for the runtime, which is the pinned static type 2 runtime from `AppImage/type2-runtime` with its checksum in the script. `APPIMAGE_RUNTIME=<file>` uses a copy you already have. The static runtime doesn't need `libfuse2`, only a `fusermount` or `fusermount3` on the system. Without one, `--appimage-extract-and-run` still starts the program. The AppImage contains the folder without `start.sh`, `main.py` and `telescope/` and adds `rust/tools/AppRun` as its entry point, a `.desktop` file and the icon from `telescope-rs app-icon`. Change the runtime release and `RUNTIME_SHA256` together. `tools/install.sh` downloads and installs (or uninstalls) the latest AppImage for Linux users in one command.

The mount is read-only and the program writes nothing inside it. Settings, plugins, vision packs and logs live in the user's folders as they do for the tarball. Its first lines in `main` note the AppImage and clear `APPIMAGE`, `APPDIR`, `ARGV0`, `OWD` and `AppRun`'s folders in `LD_LIBRARY_PATH` from the process, which covers every program it starts from then on (other apps, adb, pkexec, browsers). `FONTCONFIG_FILE` is the exception, because fontconfig loads it late and `AppRun` only sets it on a system with no fontconfig of its own. The mount goes when the process quits. Anything that starts Telescope again or writes a menu, sign-in or shortcut entry has to use the file's path and not `current_exe` (`telescope_core::system::start_command`).

An update replaces the file beside itself in one rename and leaves its permissions as they were. The journal, `.previous` and `.update-failed` are the tarball's and sit in the file's folder. `.previous` is gone once the new version has started fine. Before the swap the new file has to answer `build-info`, since a file whose runtime or `AppRun` is broken would have nothing left to roll back from. After the swap `update_guard` and `AppRun` undo a start that fails, the same way as `start.sh`: a first start that crashes gets one more try right away, and a second crash restores the old version. A copy in a folder that root owns and the user can't write to, such as a distro package in `/opt`, doesn't update itself. The Updates card tells people to update it the way they installed it and offers the download page.

Whatever it's built on sets the oldest Linux it runs on. Ubuntu 22.04 has glibc 2.35, which covers Debian 12, Fedora 36 and anything newer.

On Windows `rust/tools/build_windows.ps1 -Channel nightly -Build 123 -Commit <sha>` with `FFMPEG_DIR` set writes the folder that becomes `Telescope-windows-portable.zip`: `TelescopeDesktop.exe`, `ui-kit`, FFmpeg's and RNNoise's DLLs and both cameras. Because the C runtime is linked into the program, it starts on a Windows without the VC++ redistributable. The camera DLL's wait screen comes from `telescope-rs camera-wait-screen`. `installer/build.ps1 -Bundle <folder> -Out setup -Rust` packs that folder into the setup.

A stamped build (channel `stable` or `nightly`) uses the real settings folder, where a `dev` build uses a profile of its own.

Both scripts build a `stable` channel with Cargo's `release` profile (fat LTO and one codegen unit: the fastest program and the slowest build). `nightly` and `dev` use the `nightly` profile from `rust/Cargo.toml`, which keeps the rest of `release` with thin LTO and 16 codegen units. There Rust's own linker does the LTO and keeps the parts that didn't change in `target/lto-cache` (or `TELESCOPE_LTO_CACHE`). That takes about a third off a build after a merge. No build may fold identical code or data (`--icf`, `/opt:icf`), or Telescope crashes at the start with an added plugin. On Linux it needs the Rust from rustup, and with a distribution's the compiler does the LTO. `TELESCOPE_LIKE_RELEASE=true` builds the other channels with `release` too.

`python rust/tools/check_package.py --version 4.2.0 --build 123 --channel nightly <folder, archive or AppImage>` is the package's smoke check. It also starts the package twice with an empty profile, the second time with an added plugin. On Linux that needs a screen or `xvfb`.

Both scripts end by running the packaged program with `save-windows`. It writes a fresh start's windows into `ui-kit/compiled` to save the first start from compiling them. If that fails the script stops. The check fails when a first start still compiles a window ("Saved windows" in `rust/crates/shell/README.md`).

The packaging scripts use Python 3 for two small jobs, `tools/fetch_rnnoise.py` (RNNoise out of a pinned wheel) and `tools/write_notices.py` (the notices file).

### The vision pack

MediaPipe and its three models (the person segmenter, the pose model and the face finder) come as a separate download that the optional plugins switch on (Auto framing, Privacy blur, Expose for my face). `python tools/build_vision_pack.py --check --out ../vision` from `rust/` builds the pack for both systems (pip fetches the other one's wheels), extracts only MediaPipe's native library and licence files, strips non-allocated symbol and debug sections from `libmediapipe.so` deterministically, and checks it against `crates/vision/vision_pack.json`, which the app is built with. The Linux library is built for AVX and AES and ends the program on a processor without them. The app offers no pack there (`runs_mediapipe` in `pack.rs`). Check after a pin bump that it needs nothing newer. After changing a pin in `tools/vision-pack-requirements.txt` or a model in the script, run it with `--write` and commit the result. `--write` moves the replaced pack's id to `older` in `vision_pack.json` (up to three) and the app still loads an installed pack with one of those ids. People who update then don't have to download again. Code has to cope with a model an older pack lacks, as Auto framing does without the face finder. It also prints how big each pack is unpacked, which has to be under `MAX_UNPACKED` in `crates/vision/src/pack.rs` (160 MiB, with the Linux pack at about 102 MB), because the app stops unpacking a download at that size. Raise it if a pin bump makes the pack grow past it. `release.yml` publishes the zips next to the other files. Don't change those file names, as Plugins > Install recognises a pack by its file name (`Telescope-vision-` and `Telescope-matting-`).

The pack zips are LZMA, about a quarter smaller than deflate. The app reads both through the `zip` crate's `lzma` feature. A pack from an older release installs the same. A copy of Telescope from before that can't unpack an LZMA pack, which only affects old nightlies because they fetch from `nightly`.

### The person model in the app

Background doesn't use the pack. The app carries the selfie segmenter's weights (`rust/crates/person-net/assets/person_net.f16`, 213 KB) and runs them itself, on the graphics card or the processor. They started as MediaPipe's and were trained further to also use the last answer, the room remembered behind the person and what moved.

The weights as MediaPipe has them are in there too (`plain_net.f16`, another 213 KB). About once a second they look at the picture without knowing what came before, on the processor and in a thread of their own (`rust/crates/core/src/second_look.rs`). That's how a chair that was taken for a person gets back into the background. They also check that somebody is really lying down before the picture is turned to find them.

`rust/tools/teach_person_net.py` repeats that in three steps: `photos` fetches the free photos listed in `teach_person_net.txt`, `cut` cuts the people out of them with the matting pack's model and `teach` trains on made up scenes for an hour on a graphics card and writes the file. It needs NumPy, OpenCV, ONNX Runtime and PyTorch, which the app doesn't. A new segmenter in the pack doesn't have to change this one. A model with other layers also needs its list in `rust/crates/person-net/src/lib.rs` changed.

### The matting pack

Background's **High quality** option runs Robust Video Matting (the model, GPL-3.0) with ONNX Runtime (MIT) from a second download, stored in a `matting` folder next to the vision packs. `python tools/build_matting_pack.py --check --out ../vision` from `rust/` builds the pack for both systems from pinned downloads (every file is checked against a sha256 in the script) and checks it against `crates/vision/matting_pack.json`. After changing a pin, run it with `--write` and commit the result. The app loads the library by path from the pack with the `ort` crate's `load-dynamic` feature instead of linking or bundling it. The library is `libonnxruntime.so` on Linux and `onnxruntime.dll` on Windows (CPU only for now). `release.yml` builds it in the same job as the vision packs and publishes `Telescope-matting-<system>-<id>.zip` next to the other files, where nightly builds find it under the `nightly` tag.

### The scrcpy server

[Android through scrcpy](https://telescope.webcam/reference/sources/#android-through-scrcpy) carries scrcpy's server inside the program, from `rust/crates/streams/scrcpy/`, used as released. `scrcpy.yml` opens an issue when there's a newer release. To update:

1. Run `python3 rust/tools/update_scrcpy.py <version>`. It downloads the server, checks it against the release's `SHA256SUMS.txt`, replaces the file and the licence and changes the version everywhere it's named.
2. Read the [release notes](https://github.com/Genymobile/scrcpy/releases) of every version in between and compare scrcpy's [developer guide](https://github.com/Genymobile/scrcpy/blob/master/doc/develop.md) and server code between the two tags. The protocol is internal to scrcpy and can change in any release. Check:
   - the names of the options that `rust/crates/streams/src/scrcpy/adb.rs` passes to the server
   - the greeting, the 12-byte packet headers and their flags in `rust/crates/streams/src/scrcpy/protocol.rs`
   - the output of `list_camera_sizes` that `parse_cameras` reads (`rust/crates/streams/tests/scrcpy/cameras.txt` is a sample)
   - the oldest Android version that can use a camera
3. Run the desktop tests. They use a stand-in for the server and still pass when the new one behaves differently.
4. Try it on a real phone before release, with the **Android through scrcpy** section of the [release checklist](release-checklist.md#android-through-scrcpy).

## The update path

The Python updater doesn't need to know about Rust. On Windows it swaps `TelescopeDesktop.exe` and starts it. On Linux it swaps the tarball's top-level entries and runs `start.sh --after-update`. It only accepts a tarball with `main.py` and a `telescope/` folder in it. So a Rust package has the same shape: `TelescopeDesktop.exe` on Windows and on Linux a `start.sh` that starts the binary, a `main.py` that hands over to `start.sh` and a `telescope/_build.py` stamp (`tools/package_linux.sh` and `tools/build_windows.ps1` make them and `tools/check_package.py` checks them).

`crates/system/src/update_guard.rs` does what the Python `update_guard.py` did, with the same journal, finishing a cut-short swap, confirming a trial once the window is up and rolling back one that never starts. Its tests use the journal states a Python update leaves behind. The first Rust start also cleans up what the Python build left behind (the `lib-<build>` folders, `.previous/` and the old requirements and guard files).

## CI

### `release.yml`

Runs on every push to `master` that changes more than docs or the website, and on every `v*` tag. It builds everything from one commit and publishes it together:

- a push to `master` replaces the rolling **`nightly`** pre-release
- a tag `vX.Y.Z` creates the stable release `Telescope X.Y.Z` (the tag must match `VERSION`)

The desktop tests have to pass before anything is published. A pull request whose every test part passed leaves a small artifact named after its exact files (`tested-<git tree hash>`, for a day). If a merge to `master` ends up with the same files, `release.yml` finds it, skips the tests and publishes about 15 minutes sooner. The part that saves the build pull requests start from still runs, next to the publishing. If `master` moved in between, a part was skipped or the lookup fails, the tests run as usual. Tags and manual runs always test.

Each release contains `Telescope.apk`, `Telescope-windows-portable.zip`, `TelescopeSetup.exe`, `Telescope-linux.tar.gz`, `Telescope-x86_64.AppImage` and `manifest.json` (version, build number, channel, commit, session protocol, and each file's URL, size and SHA-256). The desktop bundles include the APK for Install over USB. The zip is also listed as `Telescope-windows.zip`, its old name, which older copies still look for when they update. The apps' update check reads the manifest, where the phone compares `android.versionCode` and the desktop compares `build`. Every copy looks its own asset up by name. The Python app and older Rust copies pass over the AppImage and continue updating from the tarball.

The APK is signed with the release key from the repository secrets `TELESCOPE_KEYSTORE` (base64), `TELESCOPE_KEYSTORE_PASSWORD`, `TELESCOPE_KEY_ALIAS` and `TELESCOPE_KEY_PASSWORD`. A release fails rather than publish a debug-signed APK, because Android only installs an update signed with the same key as the installed app.

Before publishing, `.github/check_release.py` checks the files it's about to upload: the APK's certificate is the release key's (pinned in the script), the APK and the Linux bundle's stamp carry this version and build, both bundles hold the notices and the APK, the AppImage is there and listed, and `manifest.json`'s checksums match. `rust/tools/check_package.py --no-run` then looks through both bundles and the AppImage once more. That one is checked where the program can run, in `rust-package.yml`, because the Windows stamp is compiled in.

### The workflows for pull requests

These run on pull requests without publishing. `release.yml` calls them for the real thing. The checks called `android`, `windows` and `linux` have to pass before `master` takes a pull request (the maintainer can push past it). `build-apk.yml` and `rust.yml` each have a small `changes` job that skips the check when nothing it covers changed, which GitHub counts as passing. A docs-only pull request then doesn't wait on a check that isn't running. A new push to a ready pull request cancels checks still running. Every push to a draft runs to the end.

GitHub runs at most 20 jobs at once for this account. Drafts wait in three lines per test job and one line per CodeQL language. Waiting there doesn't hold a machine. The checks after a merge (ARM64, speed and CodeQL) go one at a time. The macOS ones have a line of their own because a free Mac can take over an hour.

| Workflow | Runs for | What it does |
|---|---|---|
| `build-apk.yml` | `android/**` and the files the phone's tests read (`docs/*.json`, the desktop's `theme.slint` and `link/src/aoa/mod.rs`) | `./gradlew lintDebug testDebugUnitTest` and `assembleRelease` next to each other. In a release it checks the APK isn't debug-signed and keeps its R8 `mapping.txt` for 90 days as the `android-mapping-<build>` artifact, to read crash traces from that build |
| `rust.yml` | `rust/**` | The `linux` and `windows` checks: each runs its tests with `cargo nextest` in parts (`linux (1/3)` to `windows (4/4)`, the check named `linux` or `windows` is green when all of its parts pass), and any compiler warning fails them. The last two parts share the test programs called `all`, the ones before them run every other one by name. A part builds only the programs it runs. A new program needs its `--test` there and a test fails without it. Tests that open the same window share its compiled file, as two starts of the app do. Every part uploads the ones it used (`rust/.config/compiled_windows.sh`), a job after a merge keeps them all in one cache and the next run's parts start with it. After a merge that its pull request already tested, they come from the pull request's run. `TELESCOPE_SAVED_WINDOWS=off` compiles each window every time. The `linux` check also runs the Python tests of the fake phone (`rust/tools/test_fake_*.py`). Its `changes` job also checks `VERSION` and that the release checklist names every file. On `master` it runs inside `release.yml` and doesn't start a second time. The matrix of `linux-kept` and `windows-kept` has to name the part with Clippy, as in the tests above them. Before the build is kept, `build_dates.sh prune` deletes what the current code doesn't use |
| `rust-package.yml` | `rust/tools/**`, `rust/windows/**`, `installer/**` | Builds both FFmpegs and both packages and an AppImage and runs `check_package.py` on them. On pull requests it also builds a quick `TelescopeSetup.exe` and checks the installer, update and uninstall paths and an unzipped copy moving to the installed one. A release does those on the setup it publishes, in `release.yml`. The Windows package starts from the outside crates that `master` built last, ours in `rust/vendor` included (the `package-windows-*` cache). Only the ones that changed are built again, and all of them once a month |
| `lenslink.yml` | `rust/crates/streams/**`, and daily | Runs the LensLink receiver against LensLink's own test phone at a pinned commit. The daily run uses their newest `main` and opens an issue when their test phone or protocol document changed or the test fails |
| `codeql.yml` | every pull request | GitHub's code scan, only for the languages the pull request changes. It skips test code and `rust/vendor`. On `master` and once a week it scans everything |
| `docs.yml` | every pull request | Lists the docs whose code changed since they were checked in the job summary (it never fails on that) and fails when a doc mentions a file that doesn't exist. See [Keeping docs fresh](../../CONTRIBUTING.md#keeping-docs-fresh). It also runs the tests of `tools/joint.py` |

The Windows setup (`installer/Telescope.iss`) installs for the current user by default, to `%LOCALAPPDATA%\Programs\Telescope` without admin, because the app updates itself in place and needs a writable folder. The first page also offers "Install for all users (requires admin)", which goes to `Program Files\Telescope Desktop`. `/ALLUSERS` and `/CURRENTUSER` pick a mode from a command line. A computer that already has one install gets no mode page, since Setup reuses the earlier mode. The folder page is shown. A folder with other files in it gets a `Telescope` folder inside it, because the uninstaller clears what the app adds there by name. `Program Files\Telescope` is refused because the camera driver lives there. The setup doesn't touch the camera driver (the first-run checklist installs that).

An update follows what the app can write to. In its default folder or one someone picked, it swaps its files in place. In a folder it can't write to (an all-users install in Program Files), it downloads `TelescopeSetup.exe` and hands it to `crates/core/src/admin_start.rs`. That gives one admin prompt, which names Windows PowerShell. As admin it copies the setup into a new `Program Files\Telescope setup <number>` only admins can change, checks the copy's hash, runs it from there and deletes the folder afterwards, or at the next sign-in if the computer restarts first. VB-Cable's setup starts the same way. The switches are `/ALLUSERS /DIR=<its folder> /RELAUNCH=1`. The setup closes Telescope, replaces the files and opens it again through Explorer, which runs it as the user and not elevated. The app quits once the setup runs. After a No, or when Windows can't start the setup, the Updates card explains and offers Open download page and Try again. An unzipped copy moving to the installed one passes `/CURRENTUSER` to stay per-user.

Uninstalling closes a running Telescope and deletes the log, the downloaded adb and the vision download. It asks before deleting settings and pairings. It offers to remove the camera driver and firewall rules, with one UAC prompt or none when the uninstaller already runs as admin. Leave the `AppId` unchanged because Windows finds an existing install by it. The mode dialog's all-users text is overridden for English only (`[Messages]`). Other installer languages use Inno's text until the next translation pass.

### Landing several pull requests at once

`python3 tools/joint.py 12 15 18` merges finished pull requests onto `master` one after another and opens one pull request to test them together. Run it again without numbers when the checks are done. Green lands them all, each with its own merge commit. GitHub then marks each one as [merged](https://docs.github.com/en/pull-requests/collaborating-with-pull-requests/incorporating-changes-from-a-pull-request/about-pull-request-merges#indirect-merges). It lands exactly the commit that was tested and starts again when `master` or one of the pull requests changed in the meantime.

- A pull request with a conflict or from a fork is left out and the script prints why.
- When the run is red, the script prints a `git bisect` command that finds the pull request with the failing test. `--without 15` then runs the others again. `--split` searches on GitHub for a failure that only happens there. `--again` is for a flaky test.
- One bad pull request holds up all of them. For one or two finished ones, mark them ready and merge them as usual.

### The workflows that run after merges or on a schedule

None of these publish anything or block a pull request.

| Workflow | Runs | What it does |
|---|---|---|
| `rust-arm64.yml` | On pushes to `master` that touch `rust/**`, or by hand | Builds the workspace and runs its tests on GitHub's ARM64 runners for Linux (in an Ubuntu 26.04 container, since the code needs FFmpeg 8) and Windows 11. A failure doesn't turn the commit red. See the [ARM64 item](../roadmap/future.md#arm64) for what still fails |
| `rust-macos.yml` | On pushes to `master` that touch `rust/**`, on pull requests that change the workflow, or by hand | Starts the app and runs the desktop tests on GitHub's Apple Silicon runners, with the tests split over three jobs. It isn't a required check, but a failure turns the commit red. See the [macOS item](../roadmap/future.md#macos) |
| `rust-speed.yml` | On pushes to `master`, or by hand | Runs the release-mode test that checks four 1080p streams draw quickly |
| `dependency-graph.yml` | On pushes to `master` that touch `android/**` or the vision pack's pins, or by hand | Sends the Gradle tree and the pinned Python versions to GitHub for Dependabot alerts |
| `deny.yml` | Mondays, or by hand | Runs `cargo deny` on `rust/Cargo.lock` against `rust/deny.toml` (advisories, yanked crates, licences and sources) |
| `scrcpy.yml` | Mondays, or by hand | Opens or updates an issue when scrcpy has a newer release than [the bundled server](#the-scrcpy-server) |

### `pages.yml`

Builds the website with `tools/site.py check` and publishes it to GitHub Pages on pushes to `master` that touch `site/` or `site-docs/`, on each release, and every 6 hours so the README's download and release badges stay current. It writes the badges' `release.json` and `downloads.json` first because the pages read the current version from `release.json`. The deploy is tried up to three times, 15 and then 60 seconds apart, because GitHub sometimes hasn't listed the new upload yet or refuses a deploy for a moment. The repository's Pages source has to be set to **GitHub Actions**. The page is served at `telescope.webcam`, set under Settings → Pages (not a `CNAME` file, which Actions deploys ignore), with DNS in Cloudflare as an unproxied CNAME to `lunarkittyy.github.io`.

### `site.yml`

Builds the website on pull requests that touch it and runs the same checks without publishing anything. The built site is attached to the run. [Website](website.md) has the details.
