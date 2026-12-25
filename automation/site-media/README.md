# Site media

The tooling behind the pictures and clips on the website and in the README. It also makes two pages for looking through the app's screens.

## After a release

```
python pictures.py
```

This downloads the newest release and makes the pictures of the desktop app again. That covers the guides' screenshots and drawings, the window on the home page, the README banner, the social preview and the how-to clips. It takes about ten minutes, or one with `--no-clips`. Files that look the same stay as they are.

1. Open the page it names at the end. It has every changed picture before and after.
2. Read the list above them. It names pictures that couldn't be made and hand-made ones whose part of the app has changed.
3. If a changed picture has other words or buttons now, check its alt text and the steps around it.
4. Commit `site/media`, `docs/assets` and `made-from.txt`.

`made-from.txt` has the release the pictures show. `tools/docs_fresh.py` compares it with the newest tag. When the pictures are older, there's a line about it in the summary of the Docs check on every pull request.

Only a stable release can change files. `python pictures.py ../../rust/target/debug/telescope-rs` shows what your own build would change, without replacing anything. Names after it make only those pictures: `python pictures.py v5.5.0 mic-gain mcp`.

`pictures_list.py` has a line for each picture:

```python
app("mic-gain", "mic", "Gain", margin=16, row=True)
```

That's the picture's name, the screen it's on, the button to outline and how to cut it. Buttons go by their English text and the crop follows a button that moved. A renamed or removed button gives an error with the names on that screen. The old picture and `made-from.txt` stay until the line is fixed and the command has run again.

A screen is a scene of the app (`telescope-rs scenes --list`) or one card with settings from the list. They're drawn without access to your home folder, computer name or network. Their pairing codes are made up and pair with nothing.

## The other clips

The site's other clips (setup, pro, lenses, framing, chroma, desk, fun, grading and one-picture) aren't part of that command. None of them are screen recordings. Each one is a small web page that can be seeked to any moment, photographed frame by frame in Chromium, then encoded. The app's own windows and cards come from `telescope-rs scenes`. The effects (chroma key, Desk mode, Auto framing, colour grading, the Fun pack and the several-cameras layouts) run through the real plugins with `telescope-rs effect`, to show what the current build does. The pictures show a plush moth and a handwritten page, and `scenes/common/photo.js` puts them in the pages. There's no stock or face footage.

## You need

- For everything but `pictures.py`, the desktop app built in `rust/` (`cargo build -p telescope-app`), or `TELESCOPE_RS=/path/to/telescope-rs`. Run the scenes headless, never as a window on your desktop.
- Linux with `bwrap` (bubblewrap) for `pictures.py` and `window_parts.py`.
- Python 3 with `playwright`, `Pillow`, `numpy` and `opencv-python`, and a Chromium for Playwright (`playwright install chromium`, or `CHROMIUM=/path/to/chromium`).
- ffmpeg with libx264, libwebp and libaom-av1.

Run everything from this folder. Frames and other generated files go in `work/` (or `SITE_MEDIA_WORK`), which git ignores. Finished clips go to `site/media` under the same names as before: `NAME.mp4`, `NAME.webp`, `NAME-poster.webp`, plus `NAME.avif` for the README.

## How-to clips

`howto.py` plays a short script on the real desktop app and films it. The buttons, the dialogs and the way they move are the app's own. The code for the phone app downloads the newest release. The pointer finds every control by its name. After a layout change the same script makes a new clip.

```
python howto.py howtos/pair-a-phone.txt
python howto.py howtos/pair-a-phone.txt --lang de --look light --shape vertical
python howto.py howtos/pair-a-phone.txt --stills 0,3.5,11    # only these seconds, as pictures
python howto.py howtos/pair-a-phone.txt --plan               # only play it, to see that every step works
```

It writes the mp4, webp, avif and poster to `work/NAME/out`. Smaller files for the website go to `work/NAME/out/site`, and `--site` makes only those. `pictures.py` makes both shapes from the released app and copies them to `site/media/howto`. A clip of your own build could show something that isn't out yet. The scripts are in `howtos/`, one step on each line:

| Step | What it does |
|---|---|
| `start start-empty 1300x760 vertical 620x860` | Opens the app in a scene with a window of this size, with another size for the vertical clip. `start-empty` has no phone yet and `start-paired` has one |
| `caption "Click {Add a source}"` | Shows a caption once the last one has been up long enough to read. A name in braces is shown the way the app says it in that language. `{phone:VIEW}` is a text from the phone app |
| `read` | Waits until the caption could be read |
| `click NAME`, `move NAME` | The pointer goes there (and clicks) |
| `type "text"`, `key Enter`, `scroll 300` | Types with a person's rhythm, presses a key, scrolls down where the pointer is |
| `wait NAME`, `wait NAME gone` | Waits for a control to come or go |
| `zoom NAME`, `zoom NAME 1.4`, `zoom out` | Moves the view to something, as close as fits or this much closer than the whole window |
| `pause 0.5` | Waits this many seconds |
| `phone in SCREEN`, `phone show SCREEN`, `phone tap VIEW`, `phone over NAME`, `phone out` | Brings in the phone, changes its screen, taps it, holds it over a control and takes it away |
| `cue phone-pairs` | Something happens outside the app (the phone has read the code) |
| `poster` | The poster is this frame |

A NAME is the control's English text in quotes, in every language. `click button "Add" in "DialogFrame"` picks one when several have the name. The role goes before it and the area after it. `nth 2` takes the second one. Cards and dialogs go by their component, like `"ConnectionCard"`. A name that isn't on the screen stops the script and lists what is there. To see all the names on a screen, run `telescope-rs scenes OUT main-wide --controls` and read the JSON next to the picture.

Captions are only in English so far. A `pair-a-phone.de.txt` next to `pair-a-phone.txt` is used for `--lang de`.

**The phone's screens** are in `phone/LANGUAGE-LOOK` and come from the real app on an emulator, scanner included. Take them again when the phone app changes, or for another language:

```
python phone.py          # the first run only writes work/monitor.png
emulator -avd NAME -read-only -no-window -camera-back imagefile:$PWD/work/monitor.png
adb install -g ../../android/app/build/outputs/apk/debug/app-debug.apk
python phone.py --lang de --look light
```

It needs a 1080x2400 emulator with a Google APIs image. It clears the app's data there.

## Comparing two builds

```
python compare.py master ../../rust/target/debug/telescope-rs
python compare.py v5.4.0 v5.4.1 --lang en
```

It draws every scene with both and writes `work/compare/index.html` with only the screens that changed. Each one is there before and after with a box around every difference. A changed screen is drawn twice to leave out clocks and live graphs, which never look the same two times running. Each side is a built program or a commit, which it builds in a worktree of its own under `work/builds` (`git worktree remove` it when you're done, it's large). The languages are English, German, Ukrainian and Japanese by default (`--lang` changes them). `--width 560` draws the main window and Settings at the narrowest size, which needs two builds that know the option.

## Every screen on one page

`python gallery.py` writes `work/gallery/index.html` with every screen. All languages, looks and sizes together take over half an hour, `--lang en --look dark --width 0` a few minutes. You can search their names and the text on them. Switches change the language, look and window size.

## Making a clip by hand

Every clip ends the same way. Render the page to `work/NAME/c%05d.png` and encode it:

```
python render.py scenes/PAGE/index.html work/NAME --prefix c
clips/encode.sh NAME CRF WEBPQ POSTERFRAME
```

I used CRF 21 to 26 and WebP quality 50 to 70, depending on how much the picture moves. Look at the poster frame before you pick it. `python webp.py` makes the plain animated WebPs if you want those too.

**setup.** The app windows and the Add phone dialog:

```
python clips/states.py setup > work/setup-states.jsonl
../../rust/target/debug/telescope-rs scenes work/setup-win --setup-clip work/setup-states.jsonl --scale 2
cp work/setup-win/2x/*.png scenes/setup/img/
python render.py scenes/setup/index.html work/setup --prefix c --fps 60
clips/encode.sh setup 25 60 235 60 1080
```

It's the one clip at 1080p and 60 fps. The places of the dialog, the buttons and the pointer are numbers in `scenes/setup`. Check them on a few `--stills` when the app's layout has changed.

The phone's own screens are the three small pictures in `scenes/setup/img` (`p-home`, `p-paired`, `p-scan-clock`). They're crops of the Android app on an emulator. Redo them if the phone app's home screen changes.

**pro and lenses.** The Camera card with a pretend phone attached, drawn once per state:

```
python clips/states.py pro work/pro-map.json > work/pro-states.jsonl
telescope-rs scenes work/pro-win --card camera_control --window --card-width 1300 --config-lines work/pro-states.jsonl --name p --scale 2
python clips/pro_build.py
python render.py scenes/pro/index.html work/pro --prefix c

python clips/states.py lenses > work/lenses-states.jsonl
telescope-rs scenes work/lenses-win --card camera_control --window --card-width 1300 --config-lines work/lenses-states.jsonl --name l --scale 2
python clips/lenses_build.py
python render.py scenes/lenses/index.html work/lenses --prefix c
```

**chroma, fun, grading and one-picture.** These start from a page that shows one of the photos with a little movement. The real plugins then change its frames:

```
for n in chroma fun grading camA; do python shoot.py scenes/tiles/shot_$n.html work/seq/$n; done
python clips/chroma.py
python clips/fun.py
python clips/grading.py
python clips/one_picture.py
```

**desk and framing.** These use a photo directly: `python clips/desk.py` and `python clips/framing.py`. Auto framing needs the vision download. Get it in the app, or point `TELESCOPE_VISION_PACK` at its folder.

**The focus peaking still.** `site/media/steps/focus-peaking.webp` is the main photo with Cinema tools' own outlines and lines of thirds, made with `telescope-rs effect cinema 1600 900 --config '{"peaking": true, "guides": "thirds"}'` and halved to 800x450.

**The QR outline still.** `site/media/steps/qr-outline.webp` is the main photo with a made-up Wi-Fi code put in its corner. The outline follows the corners QR code reader finds in that picture, in its own colours and widths for a 520 px wide preview.

The scripts in `clips/` write `work/NAME/c%05d.png` directly. Skip `render.py` and go to `encode.sh`.

Look at the frames before you encode them. An effect that does nothing looks like a fine clip until you compare it with the first frame.

**The README banner and the social preview.** Both come from `scenes/banner/index.html` and `pictures.py` makes them. To try something on them:

```
python banner.py work/banner
```

It writes `banner.png` for the README (2560x1280 with round, see-through corners) and `social-preview.png` (1280x640). The first is `docs/assets/banner.png` and the second `site/media/social-preview.png`, which link previews of the website use. When it changes, upload the second one under Social preview in the repo's settings on GitHub too (it has to be under 1 MB).

To change the picture in the app, replace `site/media/pictures/lens-23.webp`, or pass a 16:9 file with `--picture photo.jpg` to try it first. The window around it is `site/media/hero/app.webp`.

## Other photos

The photos are in `site/media/pictures`, one for each lens button (15, 23 and 85 mm). To make every clip with another set, put files with the same names in a folder and set `SITE_MEDIA_PICTURES` to it. `render.py`, `shoot.py`, `banner.py` and the scripts in `clips/` take them from there. The chroma key picks its colour from the paper in the photo. If it leaves some paper behind, or Auto framing doesn't find the moth, put a `clips.json` in the same folder with another `chroma_tolerance` or `framing_view` (left, top and width of the crop).

## Pictures of other programs and the phone

The guides also show Windows, Android, OBS and the phone app. `doc_pictures.py` cuts those out of full captures. `doc_pictures_list.py` has a line for each one with its capture, the crop and the box that gets outlined, in pixels of the capture. The drawings are the sections of `scenes/docs/index.html`.

```
python doc_pictures.py CAPTURES win-edge-keep phone-moon
```

The captures aren't in the repo. `CAPTURES` is a folder with these in it:

| Folder | What | How |
|---|---|---|
| `live` | Banners that need a running stream | The desktop app in a hidden session with a stand-in phone, the way `rust/tools/stress/stress.py` starts it, at 2x |
| `phone` | The phone app and Android's questions | `adb exec-out screencap -p` on a 1440 pixel wide phone or emulator |
| `windows` | Windows' own windows, the installer and OBS | A 1920x1200 screen at 150 % |

If a capture comes out different, measure the crop again and change its line. Use two crops of the same height next to each other. Look for names, addresses, serial numbers and notifications before you add a picture.

A hand-made picture that shows Telescope also has a line at the end of `pictures_list.py` with the code it depends on. `pictures.py` names the ones whose code changed since they were taken.

## What's in here

- `scenes/`: the pages (`setup`, `lenses`, `pro`, `tiles`, `banner`), the guides' drawings in `docs/`, the shared photos in `common/`, and `fonts/`.
- `clips/`: the scripts that use the app (`lib.py` has the shared bits) and `encode.sh`.
- `pictures.py` and `pictures_list.py` make every picture of the desktop app from a release.
- `window_parts.py` draws the labelled pictures in [Window parts](../../docs/development/window-parts.md).
- `doc_pictures.py` and `doc_pictures_list.py` cut the pictures of other programs and make the drawings.
- `howto.py`, `howtos/`, `phone.py` and `phone/` make the how-to clips with their page in `scenes/howto`.
- `compare.py` and `gallery.py` make the two pages of screens from `scenes/studio`. `app.py` has what they share with `howto.py`.
- `render.py`, `shoot.py`: frames of a page, `window.READY`, `seek(t)` and `DURATION` being what a page has to offer.

Generated pictures such as `scenes/pro/card/`, `scenes/lenses/img/` and the app windows in `scenes/setup/img/` aren't committed.

## Fonts and pictures

All fonts are free to redistribute under the SIL Open Font License 1.1 and come from Google Fonts: Bricolage Grotesque, Instrument Sans, Inter and JetBrains Mono.

The three phone pictures are crops of Telescope's own Android app with the emulator's clock showing 9:41. The pictures of the moth and the page were made for this project. The call window and the stars are drawn in code. The names in the scenes (Pixel 9 Pro, Studio PC, Sam) are made up.
