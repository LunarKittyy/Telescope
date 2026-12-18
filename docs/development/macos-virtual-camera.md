<!-- covers: rust/crates/outputs/src/lib.rs; checked: d26de1d26 -->
# A virtual camera on macOS

A design note for something that isn't built. macOS is a very early alpha, work in progress and untested on real hardware. A stream only shows in the Telescope window there, because `rust/crates/outputs/src/lib.rs` hands the frames to a stand-in that drops them.

## What it takes

Apps on macOS (12.3 and later) see a virtual camera through a CoreMediaIO camera extension, which replaced the older DAL plug-ins. The extension is a system extension that runs in its own process and ships inside an app bundle:

- **The extension** is a small Swift or Objective-C program. It publishes one device with a source stream (what other apps read) and a sink stream (where Telescope writes its frames).
- **The app side** finds the sink stream through the CoreMediaIO C API and queues each frame as a `CMSampleBuffer`. That would be a new `VideoOutput` in the outputs crate. The frames arrive as I420, which needs converting to a format the extension offers, like NV12.
- **A bundle.** The desktop is a bare program today. It needs to be a `Telescope.app` in `/Applications` with the extension in `Contents/Library/SystemExtensions`.
- **Installing.** Telescope requests the extension through `OSSystemExtensionManager`. The user then approves it in System Settings.
- **Signing.** The app needs the `com.apple.developer.system-extension.install` entitlement, a Developer ID signature and notarisation. That needs a paid Apple Developer Program account.

## Why there is no smaller step

An unsigned build can only load a camera extension with System Integrity Protection switched off, which is too much to ask of a tester. CI runners can build the extension but can't approve it. The first real test needs a Mac with a person at it and a signing account.
