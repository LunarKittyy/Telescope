# The shell

The window, the settings window and the plugins that belong to the window (`src/plugins/`). Everything from other crates comes in through `core`: `Services` for the link, decoding and cameras, `Plugin` for the cards.

## How the window is built

At startup `window::build` registers the plugins into `shell::State` (settings, device profiles, banners and folds, no Slint in it), then writes the window as one `.slint` document (`doc::window`) and compiles it with `slint-interpreter` (`compile.rs`), or reads it back from an earlier start (see "Saved windows").

- Every plugin's card is an element of that document. Cards don't move to another parent when the window crosses 1300 or 900 px. Each one works out its column, `y` and width from the window's `mode`. Each column scrolls separately like Qt's three scroll areas.
- Every property and callback a card's component declares (read off its source by `slint_source::scan`) is aliased on the window as `p<slot>-<name>`. That's how `host.set_ui_props()` reaches a card by name and how its callbacks arrive as `UiEvent`s. Header widgets are `h<slot>-…` and settings sections `s<n>-…`.
- `@tr("…")` texts don't use Slint's gettext. They're translated as a saved window is read back, or before compiling when nothing is saved (`slint_source::translate`). Texts with named blanks (`{name}`) are filled in on the Rust side.
- Folding goes through the kit's `Folds` global. A card gets its key (`<plugin>/<title in English>`) from the window and a `Section` gets its key from `scope: root.fold-key` plus its `key`.
- `settings.rs` builds the settings window the same way on the first click. Three seconds after the start a thread saves its page if that isn't saved yet (`save_ahead`), and the click then only has to read it. Its search walks the window's items when a search starts. Elements with `accessible-id: "setting"` or `"card"` are what it finds. The kit's `keywords` property puts extra words on them. `ElementHandle` can't do this as it leaves out whatever is scrolled off the page.

## How streams run

- `stream_flow.rs` is `stream_flow.py` and covers starting, stopping, waking and moving the cards between streams, with the bookkeeping in `session.rs`. It reaches the window only through `FlowHost` and its tests use a stand-in.
- `streams.rs` is the window's side (app.py's `_FlowHost`, `_SourceHost` and the worker's signals). It has a `Source` per id, starts workers and updates the status bar and tiles. Phones' threads report back to it on the UI thread.
- `sources.rs` contains the two kinds of source. A phone wakes through link's `check`, `open_route` and `ensure_streaming` and looks for another route when its stream drops. When Connection's USB watch requests a hand-over (`hand_over_stream`), the host gets the new route from link's `prepare_route`, the worker attempts it next to the running one and the phone then calls `commit_route` or `drop_route`. A plugin's `StreamSource` opens its own feed.
- `worker.rs` is `StreamWorker`. It reads the feed, decodes it through media's frame reader (H.264) or two JPEG decoders side by side, runs the plugins' frame steps and feeds the virtual camera. `telescope-rs stream` runs one without a window. It reconnects, hands over to another route without a gap, settles after camera restarts and reports the same status texts as Python.
- `preview.rs` and `plugins/preview.rs` are the Preview card. The plugin stores what the stage shows and the preview bar; a new frame in the live worker's slot wakes the window (`WakingSlot` in `streams.rs`, one wake waiting at a time, to let a busy window drop frames rather than queue them), which paints the newest at the stage's size, or the pop-out's. A 100 ms timer covers focus and the tiles. With a GPU painter from the app (`preview::use_gpu_painter`, media's scaler in `app/src/main.rs`), the window opens one wgpu device, hands it to Slint (`WGPUConfiguration::Manual`) and the painter draws into textures Slint shows as they are. Every window can show them and core never names wgpu. Without one, or with `TELESCOPE_NO_GPU=1`, Slint uses its default renderer and media's swscale scaler fills an RGB image.

## Why interpreted

Measured with `card-startup-bench` (a throwaway crate: 30 renamed copies of `ui/cards/camera.slint` in one window, compiled with `slint-build` or interpreted), release build, median of 5 on an 8-core Ryzen:

| | First painted window |
|---|---|
| Compiled | 56 ms |
| Interpreted | 212 ms (compile 120, create 45, paint 47) |
| Python app | about 1070 ms |

## Saved windows

Compiling is most of a start. `saved.rs` stores up to 8 compiled windows in `windows` in the cache folder (`~/.cache/telescope`, `%LOCALAPPDATA%\Telescope\cache` or `~/Library/Caches/Telescope`), or in the dev profile's own folder.

- A file is named by a hash of everything the compiler could read: the window's document, the cards, the kit, an added plugin's folder and the compiler itself (`build.rs`). There is nothing to invalidate, a change is another file.
- The texts in it are English and are translated when it's read. One file serves every language.
- A start that has to compile saves the window and then shows what it reads back. Both kinds of start show the same thing.
- An added plugin's card is tried in a window of its own at every start, before it goes in the real one. An empty file in `windows/checked` notes that it worked, and it isn't tried again until something changes.
- The first picture people see is the settled window. The kit's motions are off until it's drawn, or for 300 ms with a renderer that can't tell when that is (`appearance::apply_opening`).
- Packages have a fresh start's windows in `ui-kit/compiled`. The packaging scripts run the new build with `save-windows` to make them. `tools/check_package.py` starts the package with an empty profile and fails if anything has to compile. The file names are fixed there because an update has to replace them.
- Switching or moving a card starts a hidden `telescope-rs save-windows FOLDER CARDS` that saves the next start's windows (`next_start.rs`). The cards and their order are the only settings it gets. Plugins are asked for their cards without being set up, which keeps it away from phones, cameras, sound devices and the network. It has the lowest priority and ends when Telescope closes or restarts. It's skipped while an added plugin is on because it would run that plugin's code a second time.
- When Telescope updates itself, the new version saves its main window before the restart (`save-windows mine`). A first start after any other update compiles unless the cards are a fresh start's.
- The log has a line for every window with whether it was read or compiled and how long that took.
- `TELESCOPE_SAVED_WINDOWS=off` compiles every window like before. `TELESCOPE_SAVED_WINDOWS=FOLDER` saves them there, which works for `scenes` and the tests too.

Reading and writing Slint's compiled document is in `vendor/slint-interpreter/saved.rs`. The steps for a Slint update are in `vendor/slint-interpreter/PATCH.txt`.

## A hidden window

`asleep.rs` runs ten seconds after the window went into the tray. It drops the window's elements, its compiled document and, once nothing streams, the graphics card. `State` holds no Slint types and plugins, streams and sound carry on without the window. A click reads the saved document and rebuilds the window with the same values, scrolling and typed text.

- Values set while the window is away are stored and applied on the next click. `get_property` returns the latest one. An `invoke` rebuilds the window out of sight first, which takes about a tenth of a second and most of its memory for the next ten seconds. Don't use it for something that happens regularly in the tray.
- `Spoken` is quiet while the window is rebuilt, or a screen reader would read out every status in it.
- `scenes OUT --hidden` drops and rebuilds the window of every scene and lists what isn't as it was. `scenes_after_hiding.rs` does it for a few of them.
- A list whose rows moved while the window was away gives each row back what was its own, and a `changed` handler runs when what it watches isn't what it last saw. Both work as in a window that was only hidden (`tray_return.rs`).
- Hiding also destroys the native window, as Wayland always does. The graphics card can only go once that window is gone. On Windows it stays while Settings or another window it owns is open, and on X11 after a start in the tray until the window was open once.
- The main window isn't dropped while a dialog, a Settings window, a pop-out or a plugin window is open. Code that opens another window calls `asleep::ready` first, because that window reads the main one's values.
- For testing, `TELESCOPE_PUT_AWAY` takes a wait in milliseconds, `off` or `keep-card` (everything but the graphics card is dropped). The log has a line for each drop and the time each click took.

## Drawing scenes

```bash
cargo run -p telescope-app -- scenes OUT [ids]     # from rust/; --list shows the ids, --scale 1 1.5 picks the scales
```

`telescope-rs scenes` (`app/src/scenes.rs`) builds the real window offscreen for every card, dialog and Settings page and writes each as `OUT/<scale>x/<id>.png`. Each scene has a stand-in link that answers the phone check and pairing as the scene needs and a virtual camera check that never answers. `scenes.rs` here does the drawing. It uses a fresh profile per scene, waits until plugins' threads have returned and then grows the window to fit its columns. A dialog scene opens its popup through the card's own callback (`Window::call_ui`) and cuts it out of the window (`Page::Dialog`).

The pictures are for looking at a card in every state it has, with real texts and layout, without a phone. `shell-scenes OUT` draws a few window states on their own, for checking the shell's layout.

### Adding a card's scenes

1. Add a `Scene::new("<id>", || Setup { ... })` to `all()` in `app/src/scenes.rs`. `Setup` holds the services (give `SceneLink` the answer the phone gives), `telescope_config.json` as the window finds it (`main_window_config(true)` is a paired phone), the width (`WIDTH_THREE_COL` for `picture()`), the starting height (700 for `picture()`, 900 for `grow(win, ..., 900)`), `Page::Settings(tab)` for a settings page and `then` for what to do once the window has settled.
2. If the plugin needs something only the app sees (another crate's stand-in), add it next to `SceneLink`.
3. A single card (a plugin's panel 480 px wide with 16 px around it) uses `Page::Card { plugin }` with `CARD_WIDTH`. The window hides every other card and the card is cut out with its margin. `mic-off` is the example.
4. A popup: `Page::Dialog { frame, owner }` with the type names of the component that frames it and the one that opens it, and `then` calling the callback that opens it.

### Slint traps for card work

- A wrapped `Text` inside an `if` is measured as one line. The card lays out too short and the rest overlaps it. Don't remove the element and use `visible: …` with `height: visible ? self.preferred-height : 0px` instead.
- Font sizes have to be integer pixels, the ones Qt draws at (the point size times 4/3, rounded). A fractional size lays every line out a pixel off Qt's. `Theme` has them.
- Wrapped text drifts a pixel every few lines unless the `Text` has `line-height-factor: Theme.line-factor(self.font-size)`. Qt rounds the line pitch to integer pixels (17px for 13px Plex, where Slint's own line is 16.9px).
- A card waiting for a phone (Python's `dim_until_paired`) is faded to 0.4 and disabled as well. Give `Card` `enabled: false` and its controls `enabled`/`disabled` too, to make them take Qt's disabled colours.
- A card's `out` properties are readable from the window (`p<slot>-<name>`), but only `in` and `in-out` ones can be set.
