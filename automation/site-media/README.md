# Site media

The tooling behind the clips on the website and in the README (setup, pro, lenses, framing, chroma, desk, fun, grading and one-picture). None of them are screen recordings. Each one is a small web page that can be seeked to any moment, photographed frame by frame in Chromium, then encoded. The app's own windows and cards come from `telescope-rs scenes`. The effects (chroma key, Desk mode, Auto framing, colour grading, the Fun pack and the several-cameras layouts) run through the real plugins with `telescope-rs effect`, to show what the current build does. The pictures show a plush moth and a handwritten page, and `scenes/common/photo.js` puts them in the pages. There's no stock or face footage.

## You need

- The desktop app built in `rust/` (`cargo build -p telescope-app`), or `TELESCOPE_RS=/path/to/telescope-rs`. Run the scenes headless, never as a window on your desktop.
- Python 3 with `playwright`, `Pillow`, `numpy` and `opencv-python`, and a Chromium for Playwright (`playwright install chromium`, or `CHROMIUM=/path/to/chromium`).
- ffmpeg with libx264, libwebp and libaom-av1.

Run everything from this folder. Frames and other generated files go in `work/` (or `SITE_MEDIA_WORK`), which git ignores. Finished clips go to `site/media` under the same names as before: `NAME.mp4`, `NAME.webp`, `NAME-poster.webp`, plus `NAME.avif` for the README.

## Making a clip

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

**The home page's window.** `site/media/hero` is the app with a hole where the live picture goes, plus the Camera card once for each lens:

```
python clips/states.py window > work/window-states.jsonl
telescope-rs scenes work/window --site-window work/window-states.jsonl --scale 2
python clips/window_build.py
```

**The README banner and the social preview.** Both come from `scenes/banner/index.html`:

```
python banner.py work/banner
```

It writes `banner.png` for the README (2560x1280 with round, see-through corners) and `social-preview.png` (1280x640). Copy the first one to `docs/assets/banner.png` and the second to `site/media/social-preview.png`, which link previews of the website use. Upload the second one under Social preview in the repo's settings on GitHub too (it has to be under 1 MB).

To change the picture in the app, replace `site/media/pictures/lens-23.webp`, or pass a 16:9 file with `--picture photo.jpg` to try it first. The window around it is `site/media/hero/app.webp`.

## Other photos

The photos are in `site/media/pictures`, one for each lens button (15, 23 and 85 mm). To make every clip with another set, put files with the same names in a folder and set `SITE_MEDIA_PICTURES` to it. `render.py`, `shoot.py`, `banner.py` and the scripts in `clips/` take them from there. The chroma key picks its colour from the paper in the photo. If it leaves some paper behind, or Auto framing doesn't find the moth, put a `clips.json` in the same folder with another `chroma_tolerance` or `framing_view` (left, top and width of the crop).

## Pictures in the guides

`doc_pictures.py` cuts the small screenshots for the guides out of full captures and writes them to `site/media/steps`. `doc_pictures_list.py` has a line for each one with its capture, the crop and the box that gets outlined, in pixels of the capture. It also makes the drawings, which are the sections of `scenes/docs/index.html`.

```
python doc_pictures.py CAPTURES                  # all of them
python doc_pictures.py CAPTURES wifi-guest       # only this one
```

The captures aren't in the repo. `CAPTURES` is a folder with these in it:

| Folder | What | How |
|---|---|---|
| `app`, `pairing` | Whole windows of the desktop app | `telescope-rs scenes OUT --scale 2` |
| `card` | One card | `telescope-rs scenes OUT --card NAME --card-width 400 --config-lines STATES.jsonl --scale 2` |
| `live` | Cards and banners that need a running stream | The desktop app in a hidden session with a stand-in phone, the way `rust/tools/stress/stress.py` starts it, at 2x |
| `phone` | The phone app and Android's questions | `adb exec-out screencap -p` on a 1440 pixel wide phone or emulator |
| `windows` | Windows' own windows, the installer and OBS | A 1920x1200 screen at 150 % |
| `site` | The two wide checklists from 5.3 | `checklist.webp` and `checklist-windows.webp` in `site/media/steps` |

Some captures need a change before they're right for a guide:

- The scenes pair on port 47000 and a real install uses 7479. Change the port in `rust/app/src/scenes.rs` before you capture `pairing`.
- The checklist's code downloads the nightly phone app, in stable versions too. `code=` in the list swaps it for the stable one.
- The Video settings name your graphics card. Crop that line out.

If a capture comes out different, measure the crop again and change its line. Use two crops of the same height next to each other. Look for names, addresses, serial numbers and notifications before you add a picture.

## What's in here

- `scenes/`: the pages (`setup`, `lenses`, `pro`, `tiles`, `banner`), the guides' drawings in `docs/`, the shared photos in `common/`, and `fonts/`.
- `clips/`: the scripts that use the app (`lib.py` has the shared bits) and `encode.sh`.
- `doc_pictures.py`, `doc_pictures_list.py`: the pictures in the guides.
- `render.py`, `shoot.py`: frames of a page, `window.READY`, `seek(t)` and `DURATION` being what a page has to offer.

Generated pictures such as `scenes/pro/card/`, `scenes/lenses/img/` and the app windows in `scenes/setup/img/` aren't committed.

## Fonts and pictures

All fonts are free to redistribute under the SIL Open Font License 1.1 and come from Google Fonts: Bricolage Grotesque, Instrument Sans, Inter and JetBrains Mono.

The three phone pictures are crops of Telescope's own Android app with the emulator's clock showing 9:41. The pictures of the moth and the page were made for this project. The call window and the stars are drawn in code. The names in the scenes (Pixel 9 Pro, Studio PC, Sam) are made up.
