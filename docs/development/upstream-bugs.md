<!-- covers: rust/crates/link/src/https.rs rust/crates/shell/src/parent.rs rust/crates/shell/src/covered.js rust/crates/link/src/adb.rs rust/crates/core/src/gpu_pick.rs rust/crates/core/src/socket.rs rust/crates/outputs/src/pipewire/ffi.rs; checked: 68d0870fd -->
# Upstream bugs

Bugs in Android, adb, winit or other dependencies that Telescope works around. Every line of a workaround carries the bug ID in a comment to let `git grep <ID>` find all of it even after the line numbers below drift.

When a release bumps the pinned version of a dependency listed here, check its entries. If the bug is fixed in that version, drop the workaround and the entry.

## adb

### adb's forward leaves Nagle on

- **Bug:** the adb server sets no `TCP_NODELAY` on sockets a `forward` listener accepts (seen with strace on 37.0.0).
- **Symptom:** on USB the end of a Light frame can wait for the desktop's delayed ACK, 40 ms. A frame then arrives 40 ms late with the next one right behind it, which reads as an 80 ms gap and a skipped frame about once a second.
- **Workaround:** on Linux the desktop sets `TCP_QUICKACK` after each read from a loopback address. Windows has none. A loopback test on Windows 11 with the same write pattern (a frame's body, then a short tail right behind it) showed no wait, 0.03 ms with or without `SIO_TCP_SET_ACK_FREQUENCY`. Windows seems to ack loopback at once. Not tried with a phone over USB.
- **Code:** `ack_now` in [`rust/crates/link/src/https.rs`](../../rust/crates/link/src/https.rs)

## PipeWire

### A blocking invoke leaves the loop locked in PipeWire 1.0

- **Bug:** `pw_loop_invoke` with `block` set, called without the thread loop's lock, returns with that lock held (seen on 1.0.5, which Ubuntu 24.04 and Mint 22 ship).
- **Symptom:** the thread that dropped a stream kept the lock and `pw_thread_loop_stop` waited for ever. Telescope froze while closing once the microphone had been on.
- **Workaround:** `loop_drain` never sets `block`. It queues a call and waits for that on a channel of its own.
- **Code:** [`rust/crates/outputs/src/pipewire/ffi.rs`](../../rust/crates/outputs/src/pipewire/ffi.rs)
- **Fixed when:** no supported distro ships PipeWire 1.0 any more.

## winit

### winit 0.30 has no parent window on Wayland or X11

- **Bug:** a window can't be given a parent after it's made, or at all on Wayland and X11. Only Windows has a call (`with_owner_window`) and `focus_window` does nothing on Wayland.
- **Symptom:** the Rust app's Settings could go underneath the main window. Bringing it up again meant hiding and showing it, which lost where the person had put it.
- **Workaround:** Windows owns the window when it's made. X11 sets `WM_TRANSIENT_FOR` through Xlib. Wayland sends `xdg_toplevel.set_parent` and `xdg_activation` for the keyboard, on a second connection to winit's own display, with winit's toplevel and surface pointers wrapped. Nothing in winit is patched.
- **Code:** [`rust/crates/shell/src/parent.rs`](../../rust/crates/shell/src/parent.rs)
- **Fixed when:** a winit release has a parent and an activation call for Wayland and X11. Then `parent.rs` can be a few lines.

## Slint

### Slint asks for more than the compositor gave

- **Bug:** a window's first `show()` creates it at its preferred size, which winit cuts to the bounds a Wayland compositor sends. Slint then requests the preferred size again, and winit doesn't cut that one. Seen in i-slint-backend-winit 1.18.1.
- **Symptom:** on Plasma the main window's status bar was under the panel on every screen with less than about 970 logical pixels of height, such as 1080p at 125 %. GNOME cuts the window itself.
- **Workaround:** the script Telescope gives KWin cuts a window that opens too big for the screen.
- **Code:** `fit` in [`rust/crates/shell/src/covered.js`](../../rust/crates/shell/src/covered.js)
- **Fixed when:** without `fit`, the main window on a 1440x900 Plasma screen ends above the panel.

### Slint drops the last line of a wrapped text in a tall font

- **Bug:** eliding text checks a line against the height of its letters, where the text's `preferred-height` adds up the line heights. A fallback font such as Noto Sans CJK has letters taller than the line. Seen in i-slint-core 1.18.1 with parley 0.11.1.
- **Symptom:** a wrapped status or link in Japanese ended in "…" with its last line missing, in a box of exactly the height it asked for.
- **Workaround:** `rust/vendor/i-slint-core` leaves that overhang out of the check (see its `PATCH.txt`).
- **Code:** `paragraph_line_within_box` in [`rust/vendor/i-slint-core/textlayout/sharedparley/layout.rs`](../../rust/vendor/i-slint-core/textlayout/sharedparley/layout.rs)
- **Fixed when:** `every_line_of_a_wrapped_text_shows_at_every_scale` passes without the change.

### parley leaves part of a cluster out of a line's width

- **Bug:** parley 0.11.1 can leave part of a cluster of several characters ("करें") out of the line's width.
- **Symptom:** in Hindi, a text at its own preferred width lost its last word to the ellipsis, and a right-aligned or centred one stuck out of its box.
- **Workaround:** `rust/vendor/i-slint-core` counts a line as wide as its glyph runs (see its `PATCH.txt`).
- **Code:** `run_width` in [`rust/vendor/i-slint-core/textlayout/sharedparley/layout.rs`](../../rust/vendor/i-slint-core/textlayout/sharedparley/layout.rs)
- **Fixed when:** `a_hindi_text_shows_whole_at_its_own_width` passes without the change.

### The Slint interpreter works out every item's geometry again on each walk

- **Bug:** in 1.18.1 it clones the geometry expression and builds a hash map from it every time it walks the item tree.
- **Symptom:** walking the window took about 46 % of the window thread at 4K with every plugin loaded.
- **Workaround:** `rust/vendor/slint-interpreter` borrows the expression and caches each item's rect until something it read changes. It has more changes than this one (see its `PATCH.txt`).
- **Code:** `item_geometry` in `rust/vendor/slint-interpreter`
- **Fixed when:** a Slint release does the same. Check the other changes in `PATCH.txt` too before dropping the copy.

## femtovg

### femtovg 0.27 compiles its pipelines again every frame

- **Bug:** it drops every pipeline a flush didn't use, and a Slint frame flushes several times.
- **Symptom:** 8.3 ms a frame for a still window, 1.9 ms with the fix.
- **Workaround:** `rust/vendor/femtovg` doesn't drop them. It has more changes than this one (see its `PATCH.txt`).
- **Code:** `rust/vendor/femtovg/src/renderer/wgpu.rs`
- **Fixed when:** Slint moves to femtovg 0.28, which fixes this. The copy stays while `PATCH.txt` has changes that are still wanted.

## accesskit

### accesskit_unix leaves a closed window on the accessibility bus

- **Bug:** when a window's adapter is dropped, accesskit_unix sends "window destroyed" but doesn't unregister the D-Bus objects of its nodes. zbus also holds on to the window's own path. Seen in 0.22.1. The code in 0.24.2 is the same.
- **Symptom:** on Wayland, Slint closes the real window each time it's hidden. Hiding the main window left about 170 objects and 0.2 MB in memory every time. A closed Settings window left 88 objects. Linux only, with accessibility on.
- **Workaround:** `rust/vendor/accesskit_unix` lists what each window registered and unregisters it when the window closes (see its `PATCH.txt`). `closed_windows_tests.rs` in `rust/crates/system` counts the objects on a private bus.
- **Code:** `unregister_adapter` in [`rust/vendor/accesskit_unix/src/atspi/bus.rs`](../../rust/vendor/accesskit_unix/src/atspi/bus.rs)
- **Fixed when:** accesskit_unix unregisters the nodes of a dropped adapter and the test passes without the vendored folder.

### accesskit_atspi_common leaves out values in words

- **Bug:** a control's value only reaches AT-SPI when it is a number, and a disabled button is still reported as enabled. Seen in 0.19.1. The disabled state is fixed in 0.21.
- **Symptom:** Orca read "Zoom, slider" with no value and nothing while it moved. The picked item of a list was missing too. Linux only.
- **Workaround:** `rust/vendor/accesskit_atspi_common` passes the words on as the `valuetext` attribute and announces them when they change (see its `PATCH.txt`).
- **Code:** [`rust/vendor/accesskit_atspi_common/src/node.rs`](../../rust/vendor/accesskit_atspi_common/src/node.rs)
- **Fixed when:** `a_value_in_words_and_open_or_shut_reach_a_screen_reader` in `rust/crates/system` passes without the vendored folder.

### accesskit_atspi_common takes controls off the bus that are still shown

- **Bug:** when a control is hidden, everything that was below it is unregistered, even a control that now sits somewhere else. Slint reuses the ids of parts that are gone. To this library, a new control with such an id is one that moved. Seen in 0.19.1. The code in 0.21.2 is the same.
- **Symptom:** after adding a source in the Cameras window, screen readers found no Done button and no tile for that camera. The window itself looked right. Linux only.
- **Workaround:** `remove_subtree` in `rust/vendor/accesskit_atspi_common` leaves what is still shown on the bus (see its `PATCH.txt`).
- **Code:** [`rust/vendor/accesskit_atspi_common/src/adapter.rs`](../../rust/vendor/accesskit_atspi_common/src/adapter.rs)
- **Fixed when:** `a_control_stays_when_what_it_was_in_goes` in `rust/crates/system` passes without the vendored folder.

## mdns-sd

### mdns-sd ends a search after a busy moment

- **Bug:** a search ends without a word once 1000 events wait to be read. Seen in 0.22.0. The code in 0.23.1 is the same.
- **Symptom:** after many devices announced themselves on the network at once, the app found no new phones until it was restarted.
- **Workaround:** `lan.rs` in `rust/crates/core` starts a search that ended again. The cache in `rust/vendor/mdns-sd` has a fixed size and drops what ran out (see its `PATCH.txt`).
- **Code:** [`rust/crates/core/src/lan.rs`](../../rust/crates/core/src/lan.rs), `make_room` in [`rust/vendor/mdns-sd/src/dns_cache.rs`](../../rust/vendor/mdns-sd/src/dns_cache.rs)
- **Fixed when:** the tests in `lan.rs` pass without the vendored folder.

## Vulkan loader

### The Vulkan loader crashes while a card is being looked for

- **Bug:** the loader (`libvulkan`) looks up which driver a device belongs to under one lock and changes its lists of drivers and devices under another. Looking for graphics cards drops the drivers that have no card here, and another thread can be reading them right then ([KhronosGroup/Vulkan-Loader#1866](https://github.com/KhronosGroup/Vulkan-Loader/pull/1866)).
- **Symptom:** a debug build closed when the preview was popped out during a stream (Linux). wgpu names what it makes in debug builds, and every name is such a look-up. Released builds name nothing, and we couldn't make one crash this way.
- **Workaround:** `rust/vendor/wgpu-hal` has a lock of its own around both. `rust/vendor/i-slint-core` no longer looks for cards when a window opens, it asks the one that's open (see each `PATCH.txt`).
- **Code:** `LOADER_LISTS` in [`rust/vendor/wgpu-hal/src/vulkan/mod.rs`](../../rust/vendor/wgpu-hal/src/vulkan/mod.rs), `any_wgpu30_adapters_with_gpu` in [`rust/vendor/i-slint-core/graphics/wgpu_30.rs`](../../rust/vendor/i-slint-core/graphics/wgpu_30.rs)
- **Fixed when:** the oldest system we support has loader 1.4.350 or newer.

## wgpu

### wgpu 30 crashes Intel's Windows Vulkan driver

- **Bug:** [gfx-rs/wgpu#9845](https://github.com/gfx-rs/wgpu/issues/9845). wgpu 30 makes a descriptor pool with no pool sizes while it opens a device. Vulkan only allows that since 1.3.215 and Intel's Windows driver (`igvk64.dll`, seen on HD 630 and UHD 630) crashes on it.
- **Symptom:** Telescope closes at start on laptops with these Intel cards (#489). wgpu 29 was fine.
- **Workaround:** `rust/vendor/wgpu-hal` is wgpu-hal with the same small fix as [gfx-rs/wgpu#10124](https://github.com/gfx-rs/wgpu/pull/10124) (see its `PATCH.txt`). Intel cards on Windows can then draw the window on Vulkan, where DX12 leaks memory. Their frame pipeline stays on DX12 first, where decoded pictures are shared on the card, and Intel cards ignore the Windows Graphics API preference in Settings. If Vulkan fails to open, the card's DX12 adapter is next in the list.
- **Code:** `[patch.crates-io]` in [`rust/Cargo.toml`](../../rust/Cargo.toml)
- **Fixed when:** a wgpu release has gfx-rs/wgpu#10124 (merged on trunk in September 2026 and missing from 30.0.2). Then this entry goes. The vendored folder and the `[patch]` stay as long as the two entries below need them.

### A window waiting for its next image delays other work on the card

- **Bug:** on Linux wgpu-hal leaves the wait for the next image of a window to the queue. If the compositor hasn't let go of the image yet, the driver can block `vkQueueSubmit`, and wgpu holds a lock that every other submission needs.
- **Symptom:** with a busy graphics card, pictures reached the camera a little less evenly while the window was open (Linux, AMD).
- **Workaround:** `rust/vendor/wgpu-hal` waits for the image before the window is drawn, as wgpu already does on Windows.
- **Code:** `acquire` in [`rust/vendor/wgpu-hal/src/vulkan/swapchain/native.rs`](../../rust/vendor/wgpu-hal/src/vulkan/swapchain/native.rs)
- **Fixed when:** a wgpu release does the same on Linux.

### wgpu gives up on a window while a stream sends work

- **Bug:** `Surface::configure` in wgpu 30 waits for the work it knows of, then fails with "Failed to wait for GPU to come idle" when another thread has sent more by then. If a new window has no surface yet, its first frame panics, past the error handler of the device. The failed call also forgets the readbacks that were under way ([gfx-rs/wgpu#11111](https://github.com/gfx-rs/wgpu/issues/11111)). On Vulkan the work isn't allowed to overlap the call at all ([gfx-rs/wgpu#10675](https://github.com/gfx-rs/wgpu/pull/10675)).
- **Symptom:** Telescope could close when a window opened during a stream. Slint sets a new window up twice before its first frame, and only failing both times was fatal. One of them failed in 16 of 1,000 returns from the tray with a 1080p stream.
- **Workaround:** a window that is setting itself up holds back what streams send the card. Every submission goes through `Gpu::submit`, which clippy checks. `rust/vendor/i-slint-core` runs the setup inside `alone_on_card` (see its `PATCH.txt`).
- **Code:** `alone_on_card` in [`rust/crates/core/src/busy.rs`](../../rust/crates/core/src/busy.rs), [`rust/crates/media/src/gpu_turns.rs`](../../rust/crates/media/src/gpu_turns.rs)
- **Fixed when:** a wgpu release has gfx-rs/wgpu#10296 and gfx-rs/wgpu#10675, both merged on trunk and missing from 30.0.2.

### wgpu panics once the card is lost

- **Bug:** after a driver reset wgpu 30 panics in `Device::poll`, in `create_buffer_init` and when a window goes whose last picture was never presented. It reports the loss as an error everywhere else.
- **Symptom:** Telescope closed in the middle of a stream when the driver reset an older Intel chip (#908).
- **Workaround:** polls go through `Gpu::tidy` and `Gpu::guarded`. `rust/vendor/femtovg` and `rust/vendor/wgpu-hal` no longer panic there (see each `PATCH.txt`). Slint then ends its event loop with an error, and `goes_on` in `window.rs` puts the windows on a new card and runs the loop again.
- **Code:** `tidy` in [`rust/crates/media/src/gpu.rs`](../../rust/crates/media/src/gpu.rs), `on_a_new_card` in [`rust/crates/shell/src/asleep.rs`](../../rust/crates/shell/src/asleep.rs)
- **Fixed when:** wgpu returns an error in all three. The part in `window.rs` goes once Slint recovers from a lost card.

### wgpu keeps every command buffer an encoder has used

- **Bug:** wgpu-hal's Vulkan backend allocates command buffers as they're needed and doesn't free them. wgpu reuses its encoders, and each one holds on to the most it has ever needed.
- **Symptom:** graphics memory grew as the window went to the tray and back, from 135 to 377 MB after 16 times (Linux, AMD). The first frame after coming back has hundreds of render passes.
- **Workaround:** `rust/vendor/wgpu-hal` frees the buffers above 80 when an encoder is reset and trims its pool. Ordinary and animated frames use 66 at most and don't reach that limit.
- **Code:** `reset_all` in [`rust/vendor/wgpu-hal/src/vulkan/command.rs`](../../rust/vendor/wgpu-hal/src/vulkan/command.rs)
- **Fixed when:** a wgpu release frees them.

## polling

### polling leaves a handle behind

- **Bug:** on Windows, a poller that is dropped right after its sockets were deleted never picks up the waits that were cut off. Each keeps one handle and some memory until the program ends. Seen in 3.11.0. The code in 3.12.0 is the same.
- **Symptom:** Telescope looks for iTunes' service every few seconds, for iPhones on a cable. Without iTunes each try left a handle, about 12 a minute, also with nothing streaming.
- **Workaround:** the poller gets one more wait of no length before it goes.
- **Code:** `collect_ended` in [`rust/crates/core/src/socket.rs`](../../rust/crates/core/src/socket.rs)
- **Fixed when:** `connections_that_end_leave_no_handles_open` passes on Windows without `collect_ended`.
