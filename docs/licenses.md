<!-- covers: LICENSE BRANDING.md rust/crates/ui-kit/ui/fonts rust/windows/unitycapture rust/crates/streams/scrcpy rust/tools/write_notices.py rust/tools/build_ffmpeg.sh rust/Cargo.lock; checked: 68d0870fd -->
# Licenses

Telescope is licensed under the [GNU Affero General Public License v3.0](https://www.gnu.org/licenses/agpl-3.0.html). The full text is in [LICENSE](../LICENSE).

    Copyright (C) 2026 LunarKittyy

    This program is free software: you can redistribute it and/or modify
    it under the terms of the GNU Affero General Public License as published
    by the Free Software Foundation, either version 3 of the License, or
    (at your option) any later version.

    This program is distributed in the hope that it will be useful,
    but WITHOUT ANY WARRANTY; without even the implied warranty of
    MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE. See the
    GNU Affero General Public License for more details.

You are free to use, modify and redistribute it, including for commercial purposes, provided derivative works remain under the AGPL-3.0 and you make the corresponding source available (including to users who interact with a modified version over a network).

## Name and artwork

The AGPL-3.0 covers the code. The Telescope name, logo, app icons, banner, website design and screenshots are not under it and forks need their own. [BRANDING.md](../BRANDING.md) lists what's reserved and what you can do with it.

## Third-party components

Full notices (the bundled binaries and every Rust crate in the program, with its licence) are in `THIRD_PARTY_NOTICES.txt`, which ships in every package. `rust/tools/write_notices.py` writes it from `rust/Cargo.lock` when a package is built. Summary:

**UnityCapture** (`rust/windows/unitycapture/`) - DirectShow virtual camera filter for Windows.
Copyright (c) 2018 Bernhard Schelling. MIT License. See `rust/windows/unitycapture/LICENSE`.
Source: <https://github.com/schellingb/UnityCapture>

**The Windows 11 camera** (`rust/windows/virtualcamera/`) - Telescope's own code under the AGPL-3.0. Its structure follows Microsoft's VirtualCamera sample, which is MIT licensed (Copyright (c) Microsoft Corporation).
Source of the sample: <https://github.com/microsoft/Windows-Camera/tree/master/Samples/VirtualCamera>

**IBM Plex Sans** - the font in both apps (Regular, Medium and SemiBold on the phone). Copyright (c) 2017 IBM Corp. SIL Open Font License 1.1. The licence text ships with each: `rust/crates/ui-kit/ui/fonts/OFL.txt` on the desktop, `IBMPlexSans-OFL.txt` in the phone app's assets.
Source: <https://github.com/IBM/plex>

**scrcpy-server** (`rust/crates/streams/scrcpy/`) - inside the program. [Android through scrcpy](https://telescope.webcam/reference/sources/#android-through-scrcpy) puts it on a phone over adb to reach its camera. Version 5.2, used as released. Copyright (C) 2018 Genymobile, Copyright (C) 2018-2026 Romain Vimont. Apache License 2.0, see `rust/crates/streams/scrcpy/LICENSE`.
Source: <https://github.com/Genymobile/scrcpy>

**Android SDK Platform Tools** - not included. On Windows, Telescope downloads `adb.exe` from Google when you ask for it, for USB mode.
Copyright (c) Google LLC. Android Software Development Kit License Agreement: <https://developer.android.com/studio/terms>

**MediaPipe's selfie segmenter** (`rust/crates/person-net/assets/person_net.f16` and `plain_net.f16`) - inside the program, the weights only. Background finds you with it. Copyright (c) Google LLC. Apache License 2.0. `plain_net.f16` has Google's own weights as 16-bit floats. `person_net.f16` is changed for Telescope: `rust/tools/teach_person_net.py` trained the weights further on CC0 and public domain photos from Wikimedia Commons (listed in `rust/tools/teach_person_net.txt`) and its first layer takes four more inputs. The photos aren't included.
Source: <https://github.com/google-ai-edge/mediapipe>

**MediaPipe** and its selfie segmenter, pose landmarker and face detector models - not included. Telescope downloads them from its own GitHub releases when you switch on a plugin that needs them, like Auto framing. Copyright (c) Google LLC. Apache License 2.0. The download includes MediaPipe's own licence and third-party notices and a notices file (`NOTICES.txt`).
Source: <https://github.com/google-ai-edge/mediapipe>

**Robust Video Matting** and **ONNX Runtime** - not included. Telescope downloads them from its own GitHub releases when you switch on High quality in Background. The model is by Peter Lin under the GNU GPL v3 and ONNX Runtime is by Microsoft under the MIT license. The download includes both licence texts, ONNX Runtime's own third-party notices and a notices file (`NOTICES.txt`).
Sources: <https://github.com/PeterL1n/RobustVideoMatting> and <https://github.com/microsoft/onnxruntime>

**FFmpeg** (libavcodec, libavformat, libavutil, libswresample, libswscale) - a small build under the LGPL v2.1 or later, in every package. It has decoders and what reading network streams needs, no encoders. `rust/tools/build_ffmpeg.sh` is the exact recipe and you can swap in your own build of the same major version.

**libsrt** - inside FFmpeg's libavformat, for SRT streams. Copyright (c) 2018 Haivision Systems Inc. Mozilla Public License 2.0. `rust/tools/build_ffmpeg.sh` pins the version and changes one thing in it.
Source: <https://github.com/Haivision/srt>

**IBM Plex Sans** (`rust/crates/ui-kit/ui/fonts/`) - the typeface of the window, in four weights. Copyright (c) 2017 IBM Corp., with Reserved Font Name "Plex". SIL Open Font License 1.1, the text is in `OFL.txt` next to the fonts.
Source: <https://github.com/IBM/plex>

**RNNoise** - the microphone's noise reduction. Copyright (c) Xiph.Org Foundation, Mozilla Corporation and others. BSD 3-Clause.

**three.js** (`site/static/js/three/`) - draws the planet on the website's "page not found" page, not in either app. Copyright (c) 2010-2026 three.js authors. MIT License, the text is in `LICENSE` next to it.
Source: <https://github.com/mrdoob/three.js>

**Bricolage Grotesque**, **Instrument Sans** and **JetBrains Mono** (`site/static/fonts/`) - the website's fonts, not in either app. SIL Open Font License 1.1, each with its licence text and copyright line next to it.
Sources: <https://github.com/ateliertriay/bricolage>, <https://github.com/Instrument/instrument-sans> and <https://github.com/JetBrains/JetBrainsMono>

**Rust dependencies** - every crate in the program, with the exact versions pinned in `rust/Cargo.lock`. The notices file lists each one's licence.
