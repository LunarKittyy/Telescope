<!-- covers: rust/crates/*/Cargo.toml rust/app/tests/architecture.rs rust/app/tests/plugin_removal.rs rust/crates/plugin-host/src rust/crates/core/src/plugin.rs rust/crates/core/src/snapshot.rs rust/app/build.rs rust/crates/plugin-host/tests/plugin_api.txt; checked: 68d0870fd -->
# How the desktop app is put together

How the desktop app in `rust/` is split up and the rules behind that split, for people changing the code. [crates/shell/README.md](crates/shell/README.md) covers how the window is built and [docs/development/writing-plugins.md](../docs/development/writing-plugins.md) is the guide to writing a plugin. [docs/development/packaging.md](../docs/development/packaging.md#the-update-path) has the update path from the old Python app.

## The crates

| Crate | What it holds | Uses |
|---|---|---|
| `core` | The plugin API, the event bus, frames, sources, the checks on H.264 and H.265 from outside, running adb, connections that can't wait forever, the traits between crates and the settings file | `person-net`, `start` |
| `person-net` | The person model Background finds you with, and the weights of it and of the plain one that checks on it. Only `core` uses it, as `core::person_net`. It is apart so that development and test builds can optimise it | nothing of ours |
| `start` | The start animations, their drawing over a frame and the frame's way there and back, the drawn wait screens and Background's pictures. Only `core` uses it, as `core::start`. It is apart so that development and test builds can optimise it | nothing of ours |
| `ui-kit` | The Slint theme, icons and the shared widgets every card is built from | nothing of ours |
| `link` | Discovery, pairing, routes over USB and Wi-Fi, sessions, the video feed, the Browser camera's page and server | `core` |
| `media` | Decoding with FFmpeg (VA-API on Linux, D3D11VA on Windows, VideoToolbox on macOS), reading RTSP, SRT and RTMP streams with it, the frame steps on the graphics card and the preview | `core` |
| `streams` | Stream sources for other camera apps, like LensLink Camera and the Network stream (RTSP, SRT, RTMP), each with its own connection and framing. `feed.rs` holds what the ones with a protocol of their own share. `streams/src/network/camera.rs` controls cameras with [the camera API](../docs/development/camera-api.md). `mic.rs` takes the sound that arrives with a source's video to the Microphone card. Every source puts its video through `core::h264`. FFmpeg's part reaches it through `core::media::Media::open_network_stream` | `core` |
| `outputs` | Virtual cameras (v4l2loopback, the Windows 11 camera, UnityCapture), the wait screen, Stream output and Webcam | `core` |
| `audio` | The microphone of a phone, browser or stream into a virtual one, RNNoise and the Microphone card | `core` |
| `system` | Tray, notifications, autostart, single instance, global shortcuts, the updater and its journal | `core` |
| `vision` | The vision pack's download, MediaPipe from it and the people tracking | `core` |
| `effects` | The cards that change the picture or read it: Transforms, Colour grading, Chroma key, Fun pack, Background, Privacy blur, Auto framing, Cinema tools, Name tag, Notes, QR codes, Photos, On Air and the rest | `core`, `ui-kit` |
| `setup` | Advanced settings, the Phone card and the Stats card | `core`, `ui-kit` |
| `plugin-host` | Plugins people add: Lua, shaders and `.slint` cards, with a boundary a WASM runtime can fill | `core`, `ui-kit` |
| `shell` | The window, the Settings window, the stream flow, the Camera and Preview cards | `core`, `ui-kit` |
| `app` | `telescope-rs` itself, which builds every crate's part and hands them to the shell as `core::services::Services` | everything |

Crates only meet through traits in `core`. The shell never names `link` or `media`. It gets a `dyn Link` and a `dyn Media` from the binary. `app/tests/architecture.rs` fails when a crate's `Cargo.toml` reaches past that. `core` only grows. A new event, host method or trait method gets added next to the old ones rather than changing them.

## The rules

**Plugins don't know about each other.** A plugin must not use another plugin's types or call its methods. To share something:

- put an event on the bus (add an `Event` variant in `core::event` with a comment saying when it fires)
- go through `Host` for what the window already has, like the canvas size
- move a plain shared helper into `core` or a module outside the plugins

**Every plugin except Connection can be missing.** People switch plugins off and the app still has to start, stream and quit. If you need something another plugin provides, handle it not being there. `app/tests/plugin_removal.rs` starts the window with optional plugins left out, each one alone on CI.

**Added plugins can name what they need and share values.** An added plugin's `plugin.json` can list built-in plugins it can't work without under `needs` and doesn't start while one of them is off or stopped (checked before its code runs and again before the ready hooks). `PluginInfo::added` marks a plugin as added. Every built-in name is reserved. Built-in plugins have no `needs` list (`plugin_removal.rs` checks it). Added plugins share values with each other through the host's registry (`Host::share`, `Host::shared`, `Event::SharedChanged`). A value is plain JSON under the owner's name and goes when the owner stops (after its shutdown hook). Whatever reads it copes with it being gone.

**A plugin that panics is switched off until the next start.** Release builds unwind and `State::call` catches a panic in any hook. The plugin's state can't be trusted after that and `State::stop_after_panic` calls its `shutdown()` once, releases what it had, hides its card and windows, drops its frame steps and shows a banner. A plugin that hides things is the exception (one at the Background, Privacy or Cover stage or with a step whose `hides()` was true this run, except the built-in Background comfort effect). Telescope closes when one of those panics, since a closed app shows no picture and one that continues could show what was hidden. Required plugins carry on after a panic since Telescope can't work without them. A panic in `setup()` leaves the plugin out of the start as before. An added plugin that hides things and is left out of a start, for whatever reason, holds the camera cover on (`CameraCover::hold`) until a person turns the cameras on. That cover isn't saved. A start where the plugin loads or is switched off has none.

**Plugins only use the public host.** If a plugin needs more from the window, add a method to `Host` in `core::host`, implement it in the shell and add it next to the old ones.

**Give every banner an end.** `show_issue` takes an `Until`. `Cleared` is for a question or a problem the plugin watches until it's over. For something that went wrong once use `Connected`, or one of the camera ones when it's about one camera.

**Settings go in the Settings window as sections.** A plugin hands over a section as a `.slint` component and it's built once.

**Don't count on registration order.** While one plugin is in `setup()` the ones after it don't exist yet. Emit again from `on_plugins_ready()` whatever the others follow.

**A frame's path is written down.** Each plugin that changes frames names its `FrameStage` (view, geometry, reading, background, effects, colour, privacy, overlay, combine, cover, final) and frames go through the stages in that order. Pick the stage by what has to come before and after and ignore where a plugin sits in `shell::plugins::ORDER`, which only orders plugins within a stage. A plugin whose work belongs at two places in the path (Filters cleans up before the grade and finishes after it) names the second place through `Plugin::staged_frame_steps`, which hands out steps with a stage each. Frame steps run in the Colour stage after the colour pipeline's own, which is how a step can follow the grade.

**A plugin reports whether it's on.** The status bar shows the **Active cards** from `Plugin::switched_on` and switches each with `set_switched_on`. A card with a header switch in its `Controls` has both already. The shell asks after a plugin was called, never on a timer and not at all while they're hidden in Settings. `app/tests/whats_on.rs` fails for a built-in card that has neither and isn't in its `NOT_LISTED` with a reason. `Switched::setting` is what a plugin is set to while on. The list keeps it for each row and hands it back to `set_switched_on`, no matter what switched the plugin off. Plugins don't remember it themselves. A card that isn't only about the shown camera explains that in `PluginInfo::all_cameras`, the tooltip of its tag.

**A button in one of the window's bars sits in a `ButtonSlot`.** The kit's slot carries its id and name, hides it and reports its place while **Edit buttons** is on. `edit_buttons.rs` has the list and the overlay draws it. The settings file has the hidden ids in `hidden_parts`, also those of plugins that are off now. `app/tests/edit_buttons.rs` fails on a button in a bar that has no slot.

**Cards fold without plugins knowing.** The window folds cards from what the kit's widgets built. A plugin builds its card completely and must not list titles or call fold code.

**Each hook means one thing.** `on_stream_start` and `on_stream_stop` are for a stream that really starts or ends. `on_focus_gained` and `on_focus_lost` are for the cards moving between streams that continue running. Events about a stream carry its source id. A card about the shown stream compares it with the focused one.

**While the panels move, the settings go first.** `on_profile_applied` comes with the next camera's settings while `focused_source_id` is still the one the panels leave. `picked_source_id` is the camera the settings belong to. A plugin that keeps something for each camera files it under that id and its frame step looks it up by `FrameContext::source_id`, like Fun pack does with the empty room. Packet steps (`Host::change_packets`) belong to the picked camera too and stay on its stream when the panels leave it. `Event::CameraForgotten` is when to drop what was kept.

**A source describes itself.** Lists take its icon, its words and what it comes from (which colours the icon) from `StreamSource::about`, and the colour a person gave it from `Link::source_colour`. Microphone takes whose mic it brings from `SourceAudio::mic_of`. Don't work either out from an id in another plugin. Use an id only to tell a saved phone from a source that isn't there yet (`source::is_phone_id`). The same goes for Add a source. A plugin announces its way in with `SourceKindOffer`, whose `systems` names the lists it belongs in (`android`, `ios`, `browser`, `network`, `program`, or several). With none it gets a row of its own on the first screen. The `program` row also shows while the plugin behind it is off and switches it on.

**A press that mutes or hides isn't refused.** Mute, mic off, Blur now and camera off work in every state, and what isn't live yet comes up muted or hidden. Global shortcuts, `--action` and the tray close `core::hush` on the thread they arrive on, before the window gets to them. `app/tests/always_mutes.rs` tries every way in every state.

**Text is translated where it's shown.** Wrap what people see in `tr()` at the place it's shown. Don't do it in a `const` or `static` that runs before the language loads. A table of texts holds `n_("...")`, which marks the text and gets its `tr()` where it's displayed. Texts used as an identity or saved (a fold key, a canvas preset, a shortcut's choice) remain in English. Diagnostics remain in English for bug reports. Slint texts use `@tr()`. [docs/development/translating.md](../docs/development/translating.md) has the details.

**A phone's answers come in at one place.** Its threads send a `Report` with the start or stream it belongs to. `phone_report` drops the ones for a start or stream that's over. A connection opened on a thread closes when the answer that carries it is dropped.

**The window drives the flow and sources.** The stream flow, sessions and sources don't use the window. What they need from it goes through `FlowHost` or `SourceHost`, and the session state has no Slint in it.

**Every wait ends.** New connections use `core::socket::DeadlineSocket`, which gives up at a deadline and hears Stop. Other programs run through `core::adb::run`, which kills one that takes too long. `app/tests/architecture.rs` lists the files with sockets of their own from before.

## Plain data across the plugin boundary

Built-in plugins are Rust but plugins people add are Lua scripts and a WASM module could be next. Neither can hold a Rust reference. Whatever a plugin and the host hand each other is data that could be written out as JSON:

- Hooks get `&mut dyn Host` for the length of the call and no handle to hold on to. Host methods take strings, `serde_json::Value` and small serialisable structs from `core::host`.
- Requests that finish later give a `RequestId` and an `Event::RequestDone`. Picks on the preview arrive as `Event::PreviewPicked`.
- A plugin gets the stream's source id and calls `host.phone_control()` to reach the phone.
- A card or settings section is a `.slint` component plus its properties (`ui::UiSpec`). The plugin changes properties with `host.set_ui_props()` and hears its callbacks as `ui::UiEvent`. A Lua plugin's card works exactly the same way.
- Frame work is a `FrameStep` the plugin hands out and replaces when its settings change (`host.refresh_frame_step()`). Rust plugins give a `Cpu` step, Lua and WASM ones a `Shader` step (WGSL plus uniforms as data), and a change that can go either way gives an `Either` step, which `core::balance` moves off the card while a game keeps it busy. The stream thread must not call methods on a plugin or touch its state.
- A Rust step whose job is to hide something (Privacy blur, the wait screen) declares that with `CpuStep::hides`. A step that panics or ends up skipped makes the pipeline send a dark frame and withhold the clear one it was given. A pipeline can also run only those steps again on the frame already out (`FramePipeline::hide_again`) to stop a stalled stream showing it the moment one changes. Background is a comfort effect. Its `hides()` and `set_hiding` are both false. Settings changes leave the current picture showing. It doesn't block unattended photos. Its last good mask is mapped from the geometry it was made for onto each current frame while a fresh mask is computed.
- A plugin that hides also tells the host whether it's hiding at the moment, with `Host::set_hiding`, each time that changes (a device-local plugin's report without a stream belongs to the shown camera only and is sent again whenever the shown camera changes, while a plugin that isn't device-local speaks for every stream). Photos come straight off the phone and skip the frame steps. A plugin that takes them unattended asks `picture_hidden` and sets `"skip_if_hidden": true` on the request. The host checks again right before the request leaves. A plugin with hiding steps that hasn't reported counts as hiding.
- Events serialise as `{"event": "<name>", ...}`. `plugin-host` shows the full shape. Its `GuestPlugin` turns any runtime that speaks JSON into a `Plugin` and `call_host` is that runtime's only way back in.

A WASM host can implement all of this without a change to `core` ([docs/development/plugin-wasm.md](../docs/development/plugin-wasm.md)).

## Keeping plugins working

What a plugin can use is listed in `crates/plugin-host/tests/plugin_api.txt` and `the_plugin_api_only_changes_on_purpose` fails when any of it changes.

- **Adding is fine.** Write the new list with `UPDATE_PLUGIN_API=1 cargo test -p telescope-plugin-host` and commit it.
- **Don't add a required argument to a hook or change what an event carries.** Add a new one next to it and fire both.
- **Renaming or removing** means keeping the old name working for at least one release, logging a warning once.
- **A hook means what its comment describes.** Calling it at another moment breaks plugins as much as changing its arguments.
- **Only when the old behaviour can't be preserved,** raise `PLUGIN_API` in `plugin-host/src/manifest.rs` (and `OLDEST_PLUGIN_API` if old plugins can't run at all) and mention it in the release notes. Plugins written for the old Python app are API 1 and don't load.

## The event bus

Any thread can emit (`BusSender`) and the host delivers on a thread of its own in emit order. An event emitted from inside a hook waits until that hook returns. Code that emitted and then read back what another plugin did in response has to wait for the event that answers it instead. Live phone camera readings are refreshed in `core::control_groups::refresh_live` so plugins don't reach into the window, and phone-driven framing or lens-scale updates reach `Transforms` via `Event::ViewAdopted`.

## Stats

Each stream's worker counts into a `core::stats::SourceStats` with relaxed atomics only, which leaves locks and allocation off the frame path. `perf::record` also adds a stage's time to the stream the thread is bound to (`stats::bind`). The link and decoder note drops the same way (`stats::note_drop`). Once a second `Hub` reads them into a `Snapshot` (numbers, with the last 60 s of every series) and puts it on the bus as `Event::StatsUpdated`. What costs something to measure (each plugin's frame step and hook time) only runs while a plugin has asked with `Host::want_stats`, like `want_people`.

When the computer or the network can't carry every stream, Stream output uses these numbers to decide which phones send less (`outputs/src/stream_output/others.rs`). One rule covers all the streams and orders them by how much of their picture people see:

- `SourceSnapshot::camera_read` is whether an app reads the stream's camera.
- `Event::PicturesUsed` is how big the stream is in a picture made of several. A plugin that puts streams together has to emit it. The stream it draws into keeps its rate, since the picture is drawn once for each of its frames.

`pace.rs` turns that order into plans, from everything as picked down to the lowest, with the main camera last. It also holds the rules against swinging. Only one phone at a time gets a new size, because its camera reopens. A phone in its slow motion mode is only asked for the sizes and rates that mode has. With a single stream the plans are that stream's own levels.

How the whole computer is doing (processor, graphics card, memory, power, the user's busiest programs) comes from `core::monitor`, which `Hub` only reads into `AppSnapshot::system` while a plugin has asked with `Host::want_system`. It needs no admin rights and is live only: never logged, saved, put in Copy diagnostics or the MCP server's tools, and left out when a snapshot becomes JSON for a script plugin. Telescope's own vision models are always timed (`stats::note_model`) into `AppSnapshot::models`.

`core::load` turns the same counters into the load in the status bar (`AppSnapshot::load`): the time or room needed over the time or room there is, for the fullest of the connection, the graphics card, the processor and memory. An estimate stops at 100. Only pictures that were lost or came late take it further. A part that can't be measured is left out.

## Frames

`Frame` holds packed planes in an `Arc`. Handing a frame to the preview, the virtual camera and other plugins (`FrameStore`) shares it. A step that changes pixels gets its own copy through `data_mut()`.

A frame can also carry an alpha plane (`Frame::alpha`), the cut-out Background or Chroma key makes. It survives only steps that leave every pixel where it was. A CPU step declares that with `keeps_geometry`. A step that only reads (`Touch::Reads`) doesn't lose it. A plugin's shader after Background drops it unless the shader sets `keeps_geometry`, which only the built-in colour shaders do. A step that paints on the picture makes the alpha solid under what it draws (`Frame::opaque_rect`). The virtual camera has no transparency. Frames get laid over a plain colour (`Frame::flattened`) before they go to it.

Only the stream the cards show gets new steps. Background hands out a step even while it's off, because a stream the cards don't show can be asked for its cut-out later. A step with nothing to do on a stream returns true from `CpuStep::idle` and frames of that stream skip it. `idle` is asked on every frame and a step that can also run on the graphics card doesn't build its shader before it's needed.

Several cameras in one picture answers `composes` for the stream it draws in and describes the picture as plain data (`core::compose`). `media` draws it from the pictures the streams already have on the card, with the same whole number sums as the processor's `compositor.rs`. `app/tests/layouts_on_card.rs` compares the two byte by byte. The processor still draws what the card can't: cut-outs, the Iris and Dissolve transitions, Windows for now, and everything once a card fails.

Hiding something in one stream has to show in every layout it is part of. A plugin that hides calls `Host::set_hiding`, which marks the streams at once (`StreamFrames::hiding_began`), before any of them has hidden its picture. From then on no camera is sent a picture from before the mark (`FrameSlot::owes_hiding`). The streams then hide their last picture one after another. A layout made meanwhile waits a moment for them, and one that still has a picture from before the mark is drawn by the processor with that picture blurred. A stream whose picture is still on the card hands out a dark one until the hidden one is made (`FrameSlot::withhold`). Each layout also carries how many times something had begun hiding when it was made (`Frame::set_layout_at`) and one from before the last time isn't sent to a camera. Whatever begins hiding also waits for the pictures that are leaving the app right then (`FrameSlot::sending`), for 100 ms at most, and an output that hangs is waited for only once. A camera that is merely slow is why each one looks once more right before it writes (`VideoOutput::goes_with`). The worker's own lock (`published`) is never held while a camera takes a picture, since the window needs it to hide. A camera that waits long for the next one shows its last picture blurred, or a dark one while no app reads it. `app/tests/layouts_hide.rs` checks it with two running streams. In the app every slot sits in a `WakingSlot`, which has to pass each call on.

A picture only counts as hidden if the steps it went through were handed over after the hiding was asked for. Until then the camera holds its last picture. A step that passes pictures to a thread of its own (Spout send) takes `FrameContext::leave` with each one and sends it inside `Leave::let_out`, which looks one last time and makes a hiding wait until the picture is out. Steps that hide without asking first (Background coming on) hold back the pictures from before them with `FrameSlot::leave_only_from`.

A step that only passes the finished picture on, like Spout send, takes it in `CpuStep::finished` and reads its pixels on a thread of its own once a program wants them. All readers of one picture share one readback.

## The start animation

`core::start` draws what the preview and the virtual camera show from a start to its first picture. A look is one file with a function from a `Moment` (size, clock and the time each step came) to flat shapes. `start::raster` draws those over a picture, for the window (`shell::start_art`) as for the camera. To add a look, write its file in `crates/start` and add it to `LOOKS`. Each stage in the window has a `start::Clock` of its own. It stands while nothing moves. That lets the end of a stream play in full however long it ran. A late frame holds it up instead of making it jump. The pictures a start opens onto are scaled on a thread (`start_art::Opener`) because the window would otherwise wait for the graphics card with each of them.

A wait screen (`start::wait`) is a file of the same kind, with its shapes in groups. A group is drawn again only when its key changes. `outputs::drawn` puts the changed parts into the camera's frame. A screen's `start` is the look it turns into. Outputs shares its id as `wait_screen.start`. Setup resolves the **Wait screen** choice to it before the window and the camera hear of it. Background's pictures are `start::rooms`, drawn once on a thread when one is picked. Both lists of someone's own pictures are `core::own_pictures`. `ui-kit`'s `PictureWindow` shows them. The app draws its tiles (`app/src/pictures.rs`), since the shell knows no plugin.

The stream flow passes each step of a start someone asked for to `Outputs::start_step`. A stream restarting on the camera it already had, for example after a reconnect, sends none. The wait screen's thread draws the look over its picture and keeps the camera until the stream opens it (`outputs::start_show`). That is what `WaitScreen::make_way` is for. `stop` always lets the camera go, and so does a start that comes to nothing. From then on the stream's camera loop passes the frames it is about to send through `Outputs::opening`. That comes after every step that hides something and before the last check for a new hiding, and the first hidden frame ends it. Recordings and other readers of the stream get the frames without it.

## Shortcuts for a camera behind the panels

A shortcut can name its camera. When that one isn't in the preview, `shell::visit` runs the action on a copy of the plugin (`Plugin::copy`). The copy gets that camera's settings through the same hooks a real move of the panels uses. What it changed is saved for that camera, its controls go to that phone and its frame steps to that stream. The plugin itself isn't called and the camera shown doesn't change. A plugin without a copy (Auto framing) only gets its part of a preset saved. A copy never waits for a file, because the window would wait with it. A thread reads it (`effects::shared::LateFiles`) and `Host::redo_elsewhere` sends another copy there once it's read. Until then Background blurs the room. One that keeps the settings of every camera itself (Webcams, PipeWire input) has no copy either and takes `Plugin::turn_to`. A new plugin about one camera needs `copy` and its group in `core::actions::ONE_CAMERA`.

## Pausing while the camera isn't watched

The main camera's frame steps and vision stop while no app has read the virtual camera for about 8 s and no other part needs frames; decoding and the phone's link carry on and the camera continues sending the last picture. `shell::idle::IdleGate` holds the answer and the stream worker (`spawn_steps`) looks at it once per frame and no plugin knows about it. The reader comes from the window's watch of the main camera (`crates/shell/src/main_camera.rs`), which emits `Event::CameraWatched` whatever plugins are on. Without the Wait screen plugin it also holds a black picture on that camera between streams on Linux, since v4l2loopback offers a camera to apps only while something writes to it. A computer with no reader signal doesn't pause and only slot 0 does. A reader or any other need for frames ends the pause at the next frame. The steps that hold on to pictures start again (`FramePipeline::forget_history`). `FrameStore::resting` tells a plugin that draws between frames (One picture) that a stream has no new ones because of this.

An open camera whose watch is certain that no app has read it for 2 s gets one picture a second in place of every one, and its pictures stay on the card. A reader brings the full rate back at once, and something being hidden goes out right away either way.

Frames are needed while the window is on screen, the preview is popped out, a plugin window is open, a motion watch runs, or any plugin has asked with `Host::want_frames`. A plugin that reads pictures and reports what it found asks for as long as it needs them (QR code reader, Auto colour grading's look, the MCP server's watch). A script's `host.want_people` asks for it. Any new code that acts on frames while no viewer is looking has to ask too, or it silently stops.

## Settings

`core::config` reads and writes `telescope_config.json` byte for byte the way the Python app did. An update then carries over every user's phones, presets and shortcuts. Python's json module has its own float formatting, escapes and indentation, which `core::json` copies instead of using serde_json's writer. A few things Python could hold and a `serde_json::Value` can't come out differently. NaN and Infinity load as null, an integer past 64 bits becomes a float and a lone surrogate in a string turns into U+FFFD. None of them shows up in a real settings file.

On Windows the settings can be on a server that doesn't answer when Telescope starts. `core::away` finds that out within 8 seconds (20 in the tray). For the rest of that run `config_path()` gives an empty folder on this computer. Nothing waits for the server then and nothing can be saved over the real files. Once the server is back a restart uses them. Anything kept beside the settings has to get its folder from `config_path()`.

The file is versioned (3 today) and has `selected_device`, `plugin_configs` (each plugin's global settings, with Connection's paired phones among them), `devices` (the settings of each phone, for the plugins that are `device_local`) and `plugins` (which built-in ones are switched off and which added ones are on). Each top-level section is checked separately. A damaged one resets and the rest remain. A file that can't be read at all is saved as `.invalid-<time>` and the window shows a banner. Telescope then loads `telescope_config.json.good`, a copy each start makes of a readable file. Since the file contains the pairing tokens, the folder is 0700 and the file 0600 on Unix.

`fixtures/configs` has settings files (real ones with all personal details swapped out and made-up ones for Windows, old versions, damaged sections and broken files), each with an `expected.json` of what the app should make of it (see its README). `telescope-rs config-snapshot <folder>` prints what this app makes of one, and `app/tests/config_fixtures.rs` and `core/src/snapshot.rs` check every fixture. That one check covers upgrading, pairings, presets, shortcuts and broken files.

The window never waits for the settings file to be written. A save hands the settings to `ConfigFile`, whose own thread puts them into the file as it is by then. What another program changed meanwhile stays. Every load has them at once, also after a write that failed. Quitting waits for the last write (`settle_all`), and a test that reads the file itself calls `settle()` first.

A phone's entry in `devices` (and its `output_slots` and place in `cameras`) lasts as long as the phone is in Connection's list. Removing the phone deletes it and a start drops the entries of phone ids that aren't listed (browser and webcam ids carry a prefix and are kept). A phone paired again under a new id gets a copy first, and the old entry goes after the save that lists the new phone (a copy that didn't save is written by that same save). No file written in between holds settings under an id that isn't paired. The start only drops entries when Connection's list is non-empty and every entry in it is readable; otherwise the unlisted phone ids are written to `spared_phone_settings` and no later start drops them, because Connection may be about to save a shorter list. Only removing the phone clears that.

`cameras` lists what the person picked in the Cameras window: its source, its last known name and the virtual camera it goes to (`output`, which can be missing). `shell::grid::Grid` holds the list while the app runs. A stream that a phone or browser starts or stops doesn't change the list. A single camera is `selected_device` and the key is left out. A camera saved without an `output` is only in the joined picture. An `output` past the last virtual camera (`core::output::goes_nowhere`, up to `MAX_STREAMS`) is a place in the window with no virtual camera behind it.

The joined picture (Several cameras in one picture) is something the first virtual camera can show in the Cameras window. The window doesn't know which plugin draws it: `Plugin::joined_picture` hands over the editor, which `shell::doc` builds into the window, and `core::joined` has what the two tell each other. The picture is drawn in the steps of the stream on the first virtual camera. A camera that is only in the picture streams under a number past every place. Its worker opens no output. `StreamFlow` moves it to the first virtual camera when the one there leaves. Such cameras run while the picture is on or its editor is open.

The other way out for a camera without a virtual camera is a plugin that sends single streams on (PipeWire output, Spout send). `Plugin::stream_sender` names it for the window and `Host::sends_streams` passes on which sources it sends. A camera on a place without a virtual camera opens no output either. It runs only while the picture or such a plugin takes it (`Grid::has_use`). Without either it's off to save power.

A stream that starts next to four others without a virtual camera is small (`Host::streams_small`): Stream output opens the phone at 720p unless a person picked a size. That is decided once at the start because a phone reopens its camera for another size. Stream output normally saves the size being sent even when nobody picked it. This one isn't saved. A picked 1080p is marked with `size_by_hand`.

A release build uses the real settings folder. A build from source uses `~/.config/telescope-rs` (`%APPDATA%\telescope-rs` on Windows, or `$TELESCOPE_RS_PROFILE`) as a dev profile unless `TELESCOPE_RS_REAL_CONFIG=1`. Trying it leaves the real settings alone. `telescope-rs dev` runs a dev desktop next to the real one (see [Building and CI](../docs/development/building.md#try-a-change-without-touching-your-real-install)).

## UI

Every `.slint` file imports the kit as `@ui-kit/ui-kit.slint`. Icons are in the `Icons` global, with `Icons.named()` for a plugin that names its icon in `PluginInfo`.

The shell interprets every card with `slint-interpreter` at startup, built-in ones included. Measured on an 8-core Ryzen with 30 copies of the Camera card (each renamed, with no shared parts): 56 ms to the first painted window compiled, 212 ms interpreted (120 ms compiling, 45 ms creating, 47 ms to paint). The old Python app took about 1070 ms. 150 ms more buys one path for built-in cards and the ones Lua and WASM plugins hand over. The built-in ones then prove the API added plugins get. It also leaves the window as one Slint tree, which is what makes Tab order and the screen reader tree run across cards (compiled built-ins plus interpreted added cards would need Slint's experimental `ComponentContainer`).

Compiling the window takes most of a start and gives the same result until a card, the kit or Telescope changes. A start that compiled it saves the result in a file, which later starts read back in about 20 ms. Packages come with a fresh start's windows, and switching a card has the next start's saved before the restart. How that works is in `crates/shell/README.md`, "Saved windows".

## Texts

The English is written in the code. `python tools/i18n.py extract` in `rust/` finds every text and writes `locale/telescope.pot` and brings each `locale/<lang>.po` up to date. `crates/core/src/i18n` loads them (`app/build.rs` puts them in the program). `app/tests/texts_in_code.rs` scans the code itself and fails when the template is out of date.

## What the tests check

- `app/tests/architecture.rs` checks that crates only meet through `core`, that no plugin uses another plugin or the window and that the pieces the window drives don't use it
- It also checks that every build script lists what it depends on, that CI runs every test program, that tests make their folders with `telescope_core::testing::scratch_dir`, that words in a box sit on its middle (see `word-height` in the kit's `theme.slint`) and that only Background uses the mask that lets go of people
- `app/tests/plugin_removal.rs` checks that every optional plugin can be left out. Without `TELESCOPE_FULL_SWEEPS=true` it leaves out half of them at a time
- `app/tests/cards_with_a_phone.rs` checks that every optional plugin's card shows and its first switch works with the real Connection and saved phones (a plugin with no card for a phone goes in its `NO_CARD` list)
- `app/tests/whats_on.rs` checks that every card can be an active card or is in `NOT_LISTED` with a reason and that switching off and on there loses nothing
- `plugin-host/tests/lua.rs` checks that the plugin API only changes on purpose
- `app/tests/stream_*.rs` check who hears which hook as streams start, stop and change focus
- `app/tests/texts_in_code.rs` and `core/tests/i18n.rs` check that every text in the code is in the template and in each language's catalogue and that a translation can't break a `{field}`
- `app/tests/config_fixtures.rs` checks the settings fixtures
- `app/tests/release_checklist.rs` checks that the release checklist names every file

When you add a rule that a test could check, add the test too.
