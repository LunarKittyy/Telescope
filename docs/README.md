<!-- covers: ; checked: 1cbb8644b -->
# Telescope developer docs

These are the docs for working on Telescope. Guides, troubleshooting and every setting are on [telescope.webcam](https://telescope.webcam), written in [`site-docs/`](../site-docs/). Bugs go in [issues](https://github.com/LunarKittyy/Telescope/issues/new?template=bug.yml) and questions in [Q&A](https://github.com/LunarKittyy/Telescope/discussions/categories/q-a).

- [Architecture](development/architecture.md) shows how the phone and desktop apps fit together
- [Desktop architecture](../rust/ARCHITECTURE.md) describes the crates and the plugin rules that make the desktop app work when parts are switched off
- [Control API](development/protocol.md) describes the phone's endpoints, the pairing QR code and the Browser camera messages
- [The camera API](development/camera-api.md) lets a camera you built or program be controlled from Telescope, with a pretend camera to try
- [Writing a plugin](development/writing-plugins.md) is a guide with examples in Lua, plus the [WASM design](development/plugin-wasm.md) for later
- [Translating](development/translating.md) covers adding a language to either app and keeping new texts translatable
- [Window parts](development/window-parts.md) has labelled pictures with the name of every part of both apps' main screens
- [Building](development/building.md) covers building the apps and trying a change with a dev app
- [A virtual camera on macOS](development/macos-virtual-camera.md) is a design note for the missing part of the macOS alpha
- [Website](development/website.md) covers previewing telescope.webcam and adding a page to it
- [Packaging and CI](development/packaging.md) explains how the desktop app is packaged, the update path from the Python app and what each workflow does
- [Release checklist](development/release-checklist.md) lists what to test by hand before tagging a release
- [Smoothness benchmark](development/smoothness-benchmark.md) measures how smooth and late the phone's video comes out over bad Wi-Fi, without a phone
- [Device compatibility](device-compatibility.md) has the table of tested phones and how to fill a row
- [Licenses](licenses.md) lists the third-party parts and their licences
- [Automation](../automation/README.md) covers translating with AI models and release testing in a VM and the emulator
- [Upstream bugs](development/upstream-bugs.md) lists dependency bugs that are worked around, where the workaround is and when to drop it
- [Roadmap](roadmap/README.md) has what's planned, ideas for some day and what each past release set out to do
- [CONTRIBUTING.md](../CONTRIBUTING.md) is the short version of how to help
