# Some day

Ideas worth keeping that nobody is about to work on. Move one to [next.md](next.md) once it's planned.

## Optional plugins

More ideas for plugins that start out off, for people who want more out of their webcam than a picture. Most of them need no new dependencies (FFmpeg is already there and the vision download already exists). Same rule as the Camera card. If the phone's camera exposes something, Telescope uses it.

Most of what they need underneath got built as host services along with the plugins in [4.3](4.3.md). A denoised "hold still" scan in document mode could still use the new frame stacking.

### 3D from two phones

An early version is out in [5.1.3](5.1.md#513-16-november-2026) as a Lab plugin. Two phones go out side by side or red/cyan on the Telescope camera, paired by when each frame was taken, with Fine tune sliders to line them up manually and Match for exposure and colour. What's left of the plan:

- **YouTube.** A recording from Telescope could carry the stereo metadata that makes an upload play as real 3D
- **Checking the timing.** Paper can't show time but the desktop screen can. A fast changing code on the monitor filmed by both phones shows the real offset between them, a good test of the clock sync

Small to medium for each. The plugin remains in Lab as a tech demo. Lab describes its state and it doesn't need to graduate.

### More for the MCP server

The MCP server is built (see [5.1](5.1.md#an-mcp-server)). What's left of the idea. `show` is the one to do, `frame` is a maybe:

- `show` opening the right tab and highlighting a setting, for when someone asks where something is
- `frame` sending a small frame, only when the user allows it and off by default. A middle step could blur the person out with the vision mask to let the model see the room and the light but not them. Telescope would show when a model is connected and separately when it's getting frames

## More platforms and devices

### macOS

The desktop is Linux and Windows only. A macOS version is an open question. The virtual camera, capture and hardware decoding would each need a macOS version, and none of it can be trusted without trying it on a Mac. That needs a tester with one, or a free way to run it in CI. It's also a third desktop to test every release on. Big. Nothing gets promised until someone has run it on real hardware.

### A Raspberry Pi as a camera

A small prepared system for a Raspberry Pi or a similar board that streams a camera plugged into it (the board's own or a USB one) to the desktop, like the phone app does. Pair with a code, stream, nothing else to set up. It wouldn't be a port of the desktop app. The board only captures and sends, and the effects stay on the desktop. Telescope controls the system on the board, so there's little to test. The board would need to speak the phone's protocol or a trimmed version of it (see `docs/development/protocol.md`). It's separate from the ARM64 desktop builds in [next.md](next.md#arm64).

Start with a stock Raspberry Pi OS Lite and a capture program that starts by itself, and only think about a Telescope system image once that works. An image needs security updates, an update route and a way to recover it. Big.

## Smaller things

Decided but small enough that none of them needs its own release.

### USB without adb

USB pairing and the USB route need adb on the computer (which Windows downloads from Google after asking) and USB debugging switched on in the phone's Developer options. Android's Open Accessory mode would let the phone talk to the computer over the cable with neither. The computer sends a plugged-in phone a request to switch into accessory mode and the Telescope app opens. The catch is that it needs a libusb-style driver on Windows. The phone app also has to handle a second kind of connection beside adb's reverse port (`rust/crates/link/src/adb.rs` and `service.rs` on the desktop). Big. It needs real phones from several makers to try.

### Windows decoding without a copy through memory

A hardware-decoded picture reaches the effects on the card without a copy through memory on Linux (VA-API) and on Windows when the picture work runs on DX12, falling back to the copy through memory for the rest of a stream if anything fails. On Linux a stream with no effects also converts on the card, which at 4K takes about a third off the processor time with the window open. At 4K the app's processor time on a short clip fell from about 4.3 s to 1.5 s on Windows. What's left is Vulkan, which is what Windows picks first and where sharing is still off. On the test laptop's discrete card, with its current driver, opening the shared texture a second time or taking it from an undefined layout loses the device. Keeping it open and taking it from the general layout doesn't, but then the colour plane reads wrong (zeros on the first picture) while brightness is right. Vulkan also can't wait for the copy on the card yet, since wgpu doesn't switch on semaphore sharing on Windows. A plain stream converting on the card is still off on Windows until it has run on a real card there (`TELESCOPE_PLAIN_ON_CARD=1` tries it). Medium, and partly waiting on wgpu.

### The window's weight and start time

Compiling the cards of hidden tabs only when they open would save more memory. Compiling is about 80 % of the time to the first frame, 600 to 1000 ms depending on how busy the machine is. Compiling ahead of time isn't a small change because the document is written at launch from the cards that are on, in the person's language, and the shell reaches every card by name through the interpreter. A compiled window would be a second path next to the one plugins use. Reusing the Vulkan instance would save 24 ms.

## Carried over from the desktop notes

- **Signed updates:** a changed manifest can name its own package and checksum because the updater relies on the update manifest over HTTPS. Sign the manifest with a key built into the app before anything in it is believed. The Python app worked the same way. Going to a signature needs a release that adds the key first.
- **Offering our Slint fixes upstream:** `rust/vendor/` carries patches to Slint's interpreter and core and to femtovg (each folder's `PATCH.txt` explains what and why). Release them first, wait a while for bugs to show up and only then think about offering them to Slint. The femtovg pipeline cache change goes away once Slint moves to femtovg 0.28.
