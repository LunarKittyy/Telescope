# UI kit design guide

Every card is built from the widgets in `ui/widgets`. This is what they share. A later restyle changes a kind in one place. Tokens live in `ui/theme.slint`. What each part of the window is called is in [Window parts](../../../docs/development/window-parts.md).

## The only knobs

Three base values drive every size. Widgets must not write a literal radius, gap or font size.

| Knob | Token | Now | Everything else |
|---|---|---|---|
| Text size | `Theme.body` | 13px | `small`, `tiny`, `card-title`, `icon` are ratios of it |
| Corner roundness | `Theme.radius` | 6px | `r-ctl`, `r-card`, `r-handle` are ratios of it |
| Spacing | `Theme.unit` | 2px | `Theme.u(n)` is n units; `row`, `gap`, `pad`, `stroke`, `track`, handle and switch sizes are multiples |

Appearance in Settings sets these from fixed steps and has no free value. Each step has a render test in `app/tests/appearance_render.rs`.

| Option | Steps | Sets |
|---|---|---|
| Corners | sharp 0, default 6, round 10 px | `Theme.radius` |
| Text size | small 12, default 13, large 15 px | `Theme.body` |
| Density | compact 1.75, default 2, comfortable 2.25 px | `Theme.unit` (`stroke` and `hair` stay whole pixels, `control-w` stays 260px, 244px at the largest text and 272px there at Comfortable) |
| Higher contrast | off or on | `Theme.contrast`: text, lines and the accent go through `Theme.lift`, `muted`, `lit` and `edge` give the full colour, and the outline tokens OLED uses are drawn in every look |
| Card colours | colourful or monochrome | `Theme.own-hues` |
| Motion | system, full, reduced, off | `Motion.reduced` and `Motion.off` |
| Tooltip delay | 0 to 1.5 s, and whether the next tip skips the wait | `Tips.delay` and `Tips.warm` |

A new widget follows all of them as long as it reads only tokens. A literal size, radius or colour would not.

## Colour tokens

Dark (the new one), Classic (the deep blue of 5.0), OLED and Light share the same tokens. Each token has one value per look, written `pick(dark, classic, oled, light)` and chosen by `Theme.look` (0 to 3, set from Appearance in Settings; `Theme.classic`, `oled` and `light` are the same as booleans). Every colour a widget draws is a token. A literal colour in a .slint file is only for what is content (a picture's overlay, a colour a person picked, a gradient that depicts a value) and not for what is UI. The old names (`bg`, `surface`, `border`, `text-dim` and so on) are aliases for cards not yet moved over.

| Token | For |
|---|---|
| `stage`, `chrome`, `ground` | Behind the preview, the header and status bars, the window |
| `card` | A card's surface, one tone above the window |
| `raise` | A control's resting surface: picker, button, segment, switch track, slider track |
| `hover`, `sel` | A control under the pointer, an open control, a tooltip |
| `press` | A control held down (one step above `hover`, so a press never reads as a hover) |
| `bubble` | A bubble's surface, a touch above the card so a control at rest in it still shows |
| `trough` | Recessed: a disabled box, an off switch's inside |
| `line`, `line-strong`, `line-hover` | The few real lines (a divider that splits meaning, a pad's crosshair) |
| `ink` | Primary text, values |
| `ink2`, `faint` | Secondary text: nearly white, so hierarchy comes from size and weight |
| `dis` | Disabled |
| `outline`, `outline-hover`, `outline-press`, `outline-w`, `outline-w-over` | OLED only (transparent and 0 elsewhere): a control's outline at rest, hovered or open, and held, and its widths (hairline at rest, `stroke` hovered or held). Read them through `Theme.ctl-outline(over, held)` and `ctl-outline-w(over, held)` |
| `card-outline`, `card-outline-w`, `pop-outline`, `pop-outline-w`, `dis-outline` | OLED only: a card's hairline, a popup's (menu, tip, dialog, dropdown list; a shadow can't lift anything off black), a disabled box's |
| `menu`, `menu-hover`, `menu-dis` | A menu's or dropdown list's surface, its row under the pointer or the keys, and a disabled row's words |
| `shadow`, `scrim`, `scrim-a`, `well`, `shade`, `on-fill` | What a tooltip, a bubble and a dragged row cast, the dimming behind a dialog and its strength, a recess's darkening, a pressed face's darkening, and the text on a violet fill |
| `danger`, `danger-hover`, `danger-press`, `danger-outline` | The red button |
| `accent`, `accent-soft` | Links and the keyboard focus ring |
| `fill` | The one filled violet button (Start streaming) |
| `ok`, `warn`, `err` | Status |
| `err-menu`, `err-menu-lit` | The red of a menu row that deletes, at rest and lit. Both read at 4.5:1 on a menu, where `err` doesn't |
| `plugin-hue(group)` | The card's own colour, by plugin group (camera, look, vision, preview, on_screen, sound, streaming, extras) |
| `source-colour(name)`, `system-hue(system)`, `source-hue(system, own)` | The eight colours a source's icon can have, the one of what it comes from (android, ios, browser, network, program, webcam) and the one it has: a person's own, else its system's |
| `system-tile(hue)` | The square tile behind the icon of a kind of source |

Category colours remain. A card's hue goes on its icon and on its controls' active state. `Theme.muted(hue)` is the hue quietened for rest, `Theme.tint(hue)` the muted inside of an active control and `Theme.held(hue)` the same while it is held down.

### The four looks

- **Dark** is the redesign, with layers told apart by fill from `stage` up through `card`, `raise`, `hover` and `press`.
- **Classic** is 5.0's deep blue, unchanged.
- **OLED** is true black (`stage`, `chrome`, `ground`, `trough`, `card`, `raise`, `bubble` are all `#000000`), with the card hues of Dark. On black an outline tells layers apart instead of a fill, using a hairline `card-outline` round a card, a brighter `outline` round every control at rest and a thick `stroke` in `outline-hover` or `outline-press` when it is hovered, open or held (the fills still step a hair, `#121212` to `#262626`, only as reinforcement). Popups get `pop-outline`; their shadows can't show. Widgets must not ask "is this OLED". They draw `border-width: Theme.ctl-outline-w(over, held)` and the looks that layer by fill return 0.
- **Light** layers by fill the other way up: `card` is white on a `ground` a step darker and `raise`, `hover`, `press` step darker from the card as Dark's step lighter. Greys are truly neutral (only lightness makes them ours), violet remains the brand colour (a deeper `accent` and `fill`), the card hues are darker variants of Dark's (the same hue angles at OKLCH lightness 0.53, enough for each to clear 5:1 on white) and a hue-filled button takes white text and darkens on hover (`hue-hover-to`).

### One source and a kind of source

A coloured icon on a square tile (`system-tile`) means a kind of source: Add a source's first screen, or a heading over a kind. One source of someone's is a `SourceIcon`, the coloured icon alone, everywhere it is named: the Sources tab, the picker and its button, the camera tiles and any other list. `design.rs` fails on a tile anywhere but in Add a source's rows.

A person's own colour for a source shows with Card colours on monochrome too, where every kind has the accent. The colours to pick from are discs and never tiles.

A banner is coloured by its kind (`BannerTone` in the shell's `frame.slint`). `info` is calm: `card` with `card-outline` and the `info` icon in `ink2`. `warn` and `err` are tinted in their own colour with the triangle. One that comes up while someone may be clicking goes in `PICTURE_BANNERS`: it lies over the preview and the cards stay where they are.

`tests/colours.rs` measures the category hues in OKLCH, in all four looks and expects each to be within 0.04 of the middle lightness, with chroma under 0.14, at least 3:1 against the card and at least 30 degrees of hue from `ok`, `warn` and `err` (greys have no hue to compare). A colour that fails is listed in the test's `KNOWN` with why. The test fails again when a colour changes either way. Add a ninth hue and the test reports whether it fits. The colours of sources are measured the same way, and also at least 3:1 on their kind's tile, the card and a row (hovered and held too) and 30 degrees from each other.

## Type

One family, IBM Plex Sans, bundled in `ui/fonts` (regular, medium, semibold, bold, with its OFL licence beside them) and imported by `theme.slint`, to make the window independent of system fonts. A few styles, weight and size carrying the hierarchy (no capitals and no tracking tricks, as some scripts have no case). Plex doesn't cover Hindi, Japanese, Korean or Chinese. Those fall back to a system font. `Theme.line-factor` puts a wrapped line on Plex's whole-pixel pitch. A text that needs a baseline by hand uses Plex's ascent of 1.025 em.

| Style | Size | Weight | Use |
|---|---|---|---|
| Title | `card-title` | 600 | Card titles |
| Value | `body` | 600 | A current value, a picked option, a button label |
| Label | `body` | 500 | Parameter names, option text |
| Section | `small` | 600 | A group's title inside a card |
| Unit | `tiny` | 500 | Units and captions beside a value |

Text that remains in a card is styled as something, such as a status, a badge, a key or an empty state. No loose explaining sentences.

## Text

The window has no explaining text. A sentence that explains goes in a tooltip (one friendly sentence) or is dropped. What remains is styled as something, either a status (a coloured word or short phrase), a badge (`Tag`), a key or an empty state (dim placeholders of the real thing's shape, or a short name like "No devices yet"). Something that can't be used yet is a disabled control with a tooltip saying why ("Start streaming to take photos"), not a sentence in the card. A menu or picker button must not end in "...", since the picker's chevron already shows that it opens.

## Stability

The window doesn't jump when a state changes (streaming starts or stops, a device connects, a plugin turns on). Either the move is one the eye can follow, or the empty state reserves the space of what will appear, a placeholder roughly the shape and height of the real content, like the Camera's lens row, which is three dim tiles until the phone names its lenses.

The swap from placeholder to content happens in one frame. There must be no frame where the old thing is gone and the new one isn't there yet (a model cleared then refilled, an `if` that removes one element before another is made, a size that collapses while data loads). Build it so both come from the same state change, by updating a model in place, switching visibility in one property change or holding the reserved height until the new content is laid out. `app/tests/card_stability.rs` steps a card through a state change one loop turn at a time and checks its height only ever goes from the one height to the other.

What is under the pointer never moves unless the person did something. When a banner, a row or a card above it takes or gives up room, its column, page, dialog or open list gives way by the same height, and glides back once the pointer has left (`shell/src/steady.rs`). A banner that comes while the pointer is on the tiles or at the top of the cards stands under the cards instead. If the control does go away, a press in the next 0.4 s does nothing. A plugin has nothing to do for it, except give the rows of its lists a `key` or an `id`.

A column's scrollbar always has its room (`doc.rs`'s gutter is a gap and the 11 px bar, with a settings page's `ScrollPage` the same) and the cards neither move nor narrow when the bar appears. The last column's bar sits in the window's own right margin, flush with the window's edge.

## Lines

No hairline border round a box. Surfaces separate by tone steps and spacing. A line is only for something that splits meaning. The thick outline (`Theme.stroke`) is for state, below.

### What floats over the window

A menu, a dropdown list and a dialog are a layer above the window, with no line round them except in OLED. The shadow is a `SoftShadow` behind the face, a wide soft one that falls 10 px and a close one that falls 2 px (14 and 3 px for a dialog, which is `large`). A menu's face is `menu`, a step further from the card than a control. A dialog's is `card`.

The shadows are pictures in `ui/shadows`, blurred beforehand and stretched to size. Slint's `drop-shadow` is drawn by the graphics card only, and a PC without one had none. A little noise in them keeps bands out of a dark window. `rust/tools/soft_shadows.py` draws them and has their numbers.

`DialogFrame` dims the window behind it by `scrim-a` and brightens it again as it fades. Nothing that opens a dialog draws a dimming of its own (`design.rs` checks). A question over another dialog sets `dims` to false and lays a `DialogShade` on that dialog. That way the window is only dimmed once (`shell/ui/ask.slint`). **Edit buttons** has its own dimming, which leaves the bars and the preview clear.

## States

- Rest is muted, with a raised surface, ink2 text and muted colour.
- Hover is one tone up (`hover`).
- Active (picked segment, lit switch) is a thick border in the card's hue with a muted inside (`tint`), not a flat fill.
- Grabbed (a slider held) is full colour, handle included. Any other control held down goes to `press` (a lit switch or picked segment to `Theme.held`), a different look from hover.
- Disabled is `dis` text on a `trough` surface, with no hue. It reads as there but unavailable, with an icon button retaining its `trough` square and a slider retaining its handle outlined in `dis`.
- Long text in a label, option, readout, link, button or box that doesn't fit ends in an ellipsis and must not leave its row. A tip grows down instead.
- Keyboard focus is the accent ring (`FocusRing`), shown only after Tab or an arrow key.

## Keyboard and screen readers

The kit's controls do all this already. It matters when you draw something new or give a control its words.

- Tab stops once at every control and once in a group of options, a list or a menu, where the arrows move on. Enter and Space do what a click does, Delete resets a slider and Escape leaves whatever opened. F6 goes to the next card, Shift+F10 opens the right-click menu.
- A drag needs keys that end in the same place (the arrows on a `Pad`, up and down on a row that moves).
- A control has a role, a name for its purpose ("Zoom", not "2x") and its state. A number is read as it is shown, with its unit (`accessible-value`). The tooltip's words become the description through `Spoken.more`, which leaves out what the name said.
- Every text is heard once. A word inside a control that already has it as its name gets `accessible-role: none`. Icons get it too.
- News is announced (a lost phone, a finished download). `Status`, banners and rows with a problem do it already and anything else holds an `Announce`. Each window has one `Voice` for it, which also covers a card that is scrolled away. Never announce something that changes every second.
- A dialog takes the focus when it opens and its title is read. With a text box in it, set `takes-focus: false` and focus the box.

`telescope-rs scenes OUT --check` goes through every scene with Tab and prints what breaks these rules, and `OUT/<scene>.txt` is what Tab stops at, in order. The app's tests do the same for the windows and one scene of each kind.

## Control kinds

Each exported widget declares its kind in code: `out property <string> control-kind`. A test checks every widget has one from this list and that cards outside the kit draw no controls of their own.

| Kind | Widget | May vary |
|---|---|---|
| `card` | Card | title, icon, hue, header action or switch |
| `row` | FormRow, RailRow, SwitchRow | label, or an icon and its tooltip word (FormRow only in Settings' pages, where the rows are named); `icon-on-first-line` for a row of several lines |
| `section` | SectionHeading, Section | title, folding |
| `button` | Button | text, icon, role (plain, primary, danger, quiet, outline: no fill and a thin dark line, only for a button on a coloured bar) |
| `icon-button` | IconButton | icon (a raised square at rest; `bare` only for an icon inside a field) |
| `link` | LinkText | text, address |
| `switch` | Switch | hue, danger |
| `toggle` | SwitchTile, ToggleTile, PinStar, PartCover | icon, name, hue; the star that pins a stat's number into the status bar; the eye over a part of a bar in Edit buttons |
| `slider` | Slider | range, fill, readout, marks, the live value of a threshold bar |
| `segmented` | Segmented, PictureSegmented, LensRow, AnchorFrame | options, icons or drawings, places in a frame, lenses that come and go, hue |
| `picker` | ChoiceField, PictureField | options, icon, caption; a file as a thumbnail and its name |
| `field` | TextField, NumberField, TextArea | text, placeholder, icon, skeleton lines |
| `pad` | Pad, KeyPointer | ranges, the drawing on it, readout, a frame handle for a map; the ring the arrow keys move over a picture |
| `wheel` | ColourWheel | the puck's place, the colour it adds, hue |
| `dial` | Dial | stops, which of them are named, whether it goes between them (`free`) |
| `jog` | Jog | range |
| `stepper` | Stepper | range |
| `shot` | ShotControls | shutter, ISO, focus |
| `strip` | SettingRow | title, controls: a row of a Settings card, on the card itself (no box of its own) |
| `badge` | Tag, ProblemMark, KeyCaps | text, tint, detail (tooltip); the round red "!" and its reason; the keys of a shortcut |
| `word` | Word | one line of text on the middle of its box or row, ink (its colour) |
| `status` | Status | one coloured word or short phrase, kind (quiet, ok, warn, err), detail (tooltip) |
| `tiles` | PictureTiles | the pictures, each with a name and a tooltip, their shape, which of them are someone's own: the first tile adds one, someone's own have a cross, and Tab stops once |
| `well` | Well, CommandWell | what is in it: a recessed box for an empty slot or a meter's track (outlined in OLED); a command to copy, which wraps at its spaces and never inside an option or a path |
| `ghost` | Ghost | a row on no fill that answers the pointer (a tab, a search result) |
| `list-row` | ListRow, DragRow, DragTile, PickList | name, a dim line, icon, the row's buttons: a raised strip in a list (dialogs, devices); a DragRow is one that is dragged to another place, a DragTile a picture in a grid with such a strip under it; a PickList is rows that are picked and dragged, with small icons under the name and keys and a word at the end |
| `dialog` | DialogFrame | title; `back-shown` puts an arrow before the title for the step before; `room` is how tall its inside may get before it has to scroll; `holds-tab` for one drawn in the window instead of a pop-up |
| `menu` | MenuSurface, MenuItem | the rows: a context menu, the Presets menu; an icon and a dim word for things to pick from |
| `bubble` | Bubble, BubbleFrame | what is inside, width |
| `colour` | ColourField | colour, hex and channels shown |
| `tip` | TipBody | name, detail, keys, tint |
| `icon` | Icon, SourceIcon | picture, tint; a source's icon in its own colour |
| `outline` | FocusRing, TouchRing, Worm | radius, the picked cell's place (the inside is a `WormFill` under the text) |
| `scrollbar` | ScrollBar, ColumnScrollbar, FlickBar | extent |
| `progress` | ProgressBar | value (0 to 1), track and fill colours |
| `image` | QrCode | picture; `flush` lines its squares up with the text in Light, where the white round them can't be seen, and `gap` is the room the layout leaves above and below it |
| `readout` | PinReadout, PinChip, WhatsOn | a pin of the status bar (its icon, value and place), the "+N" that holds the pins that did not fit, and the active cards (a button with the count, a chip each, the list it opens) |
| `helper` | no drawing of its own (search words, `Tip`, `TipLayer`, `Peek`, `PeekLayer`, shortcut menu, `Unfolding`, `UnfoldGroup`, `Announce`, `SoftShadow`, `Voice`, `CommandWords`, `RowHover`, `ButtonSlot`, `EditSpot`, `EditRoom`, `BarFrame`, `FlickWheel`, `FitScroll`, `MenuAround`, `MenuRows`, `DialogButtons`, `LensArt`, `FineAxis`, the motions) | nothing |

A menu button must be a `picker`, showing the value and a chevron and no "..." in a label. Glyphs inside controls (the chevron, a clear cross, a tick, a plus, the stepper's arrows) are heavier than the card icons, with a 2px stroke against the icons' 1.4px. The picker's chevron is 16px.

Every control in a card sits between the same two edges, which are the card's own, in a label column (an icon rail, below) with the control out to the right edge, or in a row that runs across (`SwitchTile`, `ToggleTile`, a full-width `Button`). No inset boxes and no tiles side by side that end at different places. A box that only groups (a status, a warnings list) isn't drawn and the rows sit on the card.

## Sliders

Every slider has one anatomy of a track, a handle, the value on the right and a tick at the centre when the slider goes both ways (a range that crosses zero, or `two-way`). Only the fill varies, by name, from a fixed list in `ui/widgets/fills.slint`. A card names a fill and must not draw one. Every fill has the same rounded ends as the track.

- `plain`: the card's colour from the start of the track up to the handle.
- `gradient`: the range's own colours along the whole track (`grad-a`, `grad-b`, `grad-c`), the handle taking the colour under it. Temperature, tint and saturation.
- `temperature` (blue, grey, amber) and `tint` (green, grey, magenta): white balance, the same colours on every card, the handle taking the colour under it. Two ordinary sliders, never a pad: colour correction needs the whole track's travel for each and must not snap.
- `vibrance`: pastels that grow more saturated to the right, the handle taking the colour under it.
- `shadows` (black to grey), `highlights` (grey to white), `pivot` (black to white, with the handle marking the brightness contrast turns around).
- `lift` (dark), `gamma` (mid), `gain` (bright), `offset` (a plain grey ramp): the four sliders under the colour wheels.
- `contrast`: flat grey that fades into 45 degree black and white stripes, ending on a white one.
- `tolerance`, `spill`: two colours from the card (`grad-a` to `grad-b`, left to right) with the handle taking the one under it. Chroma key's tolerance runs from the screen's colour to a grey, its spill from a skin tone with the screen's colour on it to a clean one.
- `edges`: `grad-a` on the left, `grad-b` on the right and a step between them that is hard at the track's start and spreads over the whole track at its end, making the handle's place the softness. The handle uses the card's colour.
- `threshold`: a bar as tall as the row whose fill is a live value (`level` on the handle's own scale, `has-level` off while there is none), making the handle the level to warn at. It is the one fill that changes the anatomy: no readout column, the handle's number (`readout`) sits beside the handle on the side with room and the live one (`level-text`, with an optional `level-icon`) at the far end away from the handle: right while the handle is in the left half, left once it passes the middle. The fill rounds its start like the bar and ends square where the value is; it is muted at rest and full colour while held. With no live value the bar remains, empty, with a dash.

The grey ramps use the card's colour on the handle as black or white would vanish into the track.

Keys and typing, the same on every slider (the focused slider takes them; tested in `crates/shell/tests/slider_keys.rs`):

- Arrow keys step by one `step` (`key-small`).
- Shift with an arrow, Page Up and Page Down step by a tenth of the range in whole steps (`key-big`: 10 on 0 to 100, 100 on 0 to 1000).
- Home and End go to the minimum and the maximum.
- Enter on the slider, or a click on its value, opens a box with the number, unless the readout isn't that number (a word like "Chest"; one that starts with a digit, a plus or a minus is). In that case no box is offered and the keys above still work. Enter sets it (held to the range and rounded to the step, a non-number is dropped), Escape and clicking away leave the value as it was. After a key opened it, the focus returns to the slider.
- A slider with `typing` set (a value that isn't its position, like a shutter time) opens its box on a click and hands the text to `typed` for the owner to read. `type-in: false` turns the number box off. A double-click on the track returns a slider that has a default (`has-default`) to it.

A key, a click on the track, a reset, a typed number and a change from outside (Auto, a preset, the phone) glide the handle to its place when the pointer isn't taking it there (`Settle`, a key's repeats retargeting it with its speed preserved); only a hand on the handle puts it there at once. A slider whose step is a visible jump on the track (16 px or more, such as a 1 to 5 or 1 to 10 slider) glides between steps even while it is dragged, on a quicker settle (half the time), with the handle and the fill sliding from step to step and a pointer that crosses several at once retargeting it mid-flight. A press that lands on the handle sticks to the pointer with no lag from the first pixel; a press on the track glides to the pointer and sticks to it from the moment it arrives. On a slider with a default, the value and the handle move on a click on the track only after the double-click interval (`Motion.double-click`, 350 ms). A double-click goes straight to the default and not to the click first; a drag that starts on the track, or a press held past the interval, takes hold without waiting.

Every one of these emits `moved` then `released` like a drag and emits neither when the value didn't change. An owner doesn't have to know how a value was set.

At rest everything is muted, with the fill and the handle's border in the quietened colour and the handle's inside in the card's (`tolerance`, `edges` and `spill` lie under a heavier veil, `Fills.rest-veil`, since their colours run bright along the whole track). While the slider is grabbed its full colour comes up (handle included) and dims when it is let go. The colour eases up and down (see Motion).

Text over a threshold bar's live fill is `Theme.on(fill)`, held or not. It takes the card colour or the ink, whichever is further from the fill in lightness. A full colour fill under higher contrast never carries light text.

A control may show a pick before its card has answered, but it lets go of it when `Answers.count` moves (or `Answers.quiet` for one that is dragged). So it ends up showing what the card holds, also when the card refused or rounded the value.

## Shift is finer

Shift while dragging goes a tenth as far on everything that is dragged (sliders, the pan map and every other pad, the dial, the jog, the colour pad and hue strip, the scroll bars, the colour wheel, the curve editor's points, the picture's pan and pick). One factor, `Fine.factor` (`ui/widgets/fine.slint`, the colour wheel's tenth; `WHEEL_FINE` in `effects/src/editors.rs` is the same number) and one way of stopping the value jumping. A control holds a `FineAxis` for each axis it is dragged along, calls `begin` with where the pointer went down and passes every move through `at(pointer, shift, lo, hi)`. Moves made with Shift held count a tenth. What was held back remains held back when Shift is let go (the value doesn't jump when Shift is pressed or released mid-drag). What a value would be past an end is not forgotten and coming back takes the same way back. Callers get it for free because no card handles Shift for a drag. A new draggable control uses `FineAxis` and `tests/design.rs` fails until it does (or it is listed there with why not, as the composite editor reserves Shift for stretching, a pin follows the pointer and a menu only hovers). `crates/shell/tests/kit_fine.rs` has a test per kind that a Shift drag goes a tenth as far as a plain one.

## Tiles, pictures, pads and dials

Four controls that the card redesigns need, built on the same states as the rest (muted at rest, a thick border and muted inside when active, `press` or `Theme.held` while held, `dis` on `trough` when disabled, the accent ring from the keyboard). Each holds its size in every state (empty or disabled included).

- `ToggleTile` (kind `toggle`) is a `SwitchTile` without its switch. An icon and a name on a raised tile `Theme.tile` high. The thick border in the card's colour is the state. With no text it is an icon tile (Previous, Play, Next), named by `name`. Space and Enter flip it.
- `PictureSegmented` (kind `segmented`) is a `Segmented` whose options are drawings. Same tiles, same picking, same keys (Tab stops once, arrows move and pick). The drawing is the caller's and goes inside the control, with option `i` in the square from `x: i * pitch`, `cell-width` by `art-height` and reads `shown` and its own `disabled` for how to look. `show-names` writes each option's name under its drawing, the drawing (`art-size` tall) and the name centred in the tile as one group; otherwise the name is the tooltip. If any name in the row is too long for its tile, no name in that row is drawn (all names or none, with none cut short or shrunk) and the tooltips carry them all. A drawing takes no pointer and draws no `border-width` (use a `Path` outline).
- `Pad` (kind `pad`) is one box that sets two numbers (the Transforms card's pan map is the one use now, as Desk mode's sheet size went back to a Width and a Height slider and white balance is two sliders too), `value-x` across and `value-y` up and down (`y-up` sets which way is more), each with its own range and step. Its height is 2 for every 3 of its width unless the caller overrides it (about 230 px in the card's 342 px column) and in a layout it can't be squeezed flatter than 1 for every 2 of width, to give both axes a similar length of movement. A crosshair marks where both are neutral (`centre-x`, `centre-y`), the handle is a circle that takes the card's colour held, with a halo. What is drawn on it (the sheet) and any button on it (a Reset) are its children. A drawing can follow the handle through `handle-x` and `handle-y`. `handle-fill` puts the colour under the handle in the handle. `readout` is a chip at a corner. The pad rounds its own corners over any drawing. Arrow keys move one step, Shift moves a tenth of the range, Home and a double-click go to the default (`has-default`, else the centre). It reports `moved` then `released` with both numbers like a slider and skips both when neither changed. No typed value yet.

  With `box-w` and `box-h` the handle is a frame instead of a puck, for a crop on a map. The frame's middle runs from half its size in and always lies on the pad. What is outside it is dimmed (`Theme.stage` at 0.6) and its outline is the card's colour (quiet at rest, full colour while held or hovered, tinted inside while held, `dis` when disabled). A press inside the frame sticks to where it was taken and follows the pointer's own distance without jumping; a press outside brings the frame's middle there. The pad still shows its drawing when disabled (the frame goes grey, no veil over it), `has-centre: false` leaves out the crosshair, `spoken` is what a screen reader reads in place of the readout and `shortcut-adds` gives the add items of a pad that stands for two actions. `held` is true while a press has the handle.
- `ColourWheel` (kind `wheel`) is a puck on a disc inside a ring of hues, for a colour that is added to the picture (lift, gamma, gain, offset). The ring is full colour (what the wheel is for, like the colour picker's pad), the disc a `raise` well that lightens under the pointer, with a quiet crosshair and two rings but no scale. The puck is filled with the colour it adds and edged in the card's colour (quiet at rest, full colour held or hovered), takes a halo while held and a line runs back to the middle. It must not snap and a drag must not jump to the pointer. It reports `pressed`, `dragged(dx, dy, shift)` with the pointer's distance from where it went down in radii of the disc and `released`. The owner moves the puck by what the pointer travelled since the last report. Holding Shift goes slower (a tenth as far; the halo turns to ink, the puck takes a dot and the pointer a crosshair), taking Shift up or down mid-drag changes the speed from there without a jump. The arrow keys move one hundredth of the radius, Shift with an arrow a twentieth, Home, Delete and Backspace and a double-click return it to the middle. The disc's size is whole physical pixels for a ring as thick on every side. The puck and the crosshair are whole physical pixels too (an even number across) to put the puck on the crosshair's centre at every scale. Under each wheel sits the master slider with its `lift`, `gamma`, `gain` or `offset` fill and the wheels go two by two in the card (four across is too small to set a colour with and three leave one alone).
- `AnchorFrame` (kind `segmented`) is a `PictureSegmented` whose options are places in a frame instead of tiles in a row (a name tag's corner). A recessed frame holding the outline of a picture, with a dot at each anchor (`across` and `down` place option i from 0 to 1) and the picked one a bar with the thick outline in the card's colour and a muted inside. The name of an anchor is its tooltip. Click an anchor, Tab between them, Space or Enter picks and an arrow goes where `moves` sends it (four numbers per option in the order left, right, up, down, -1 for nowhere).
- `TextArea` (kind `field`) is the many-line `TextField`, a recessed `trough` box that wraps and scrolls to follow the cursor, with the thick accent outline while it has the focus. Empty, `skeleton` draws dim lines of text instead of a sentence. `placeholder` is what a screen reader hears.
- `Dial` (kind `dial`) is a strip of ticks under a mark at the centre, for a value that moves in steps (ISO, shutter time). It must sit in the card and not in a bubble. Every tick is a value of its own. The camera's third stops are the ticks and every third one (`per-label` 3, from `label-from`) is a full stop, taller and named, small, in the strip; the ticks between are not named. A fixed readout at the mark always shows the current value, big, at one place. Its text only changes and never fades or crossfades. It can't flicker or go blank. The strip's names fade out as they come to the readout so they never lie over it. The readout is smaller while the dial is being moved (a drag held, wheel notches or keys coming) and swells when it is let go (about 200 ms after the last step), shrinking again quickly when it moves; the swell is a layer (`cache-rendering-hint`, only while scaled), because femtovg hints glyphs and rounds a text scale. A font size or a plain scale moves in whole pixels with the same height for several frames, then a jump; at rest the readout is plain text, pixel sharp. A plain drag, a mouse notch of the wheel and the arrows step through every tick, a click on a tick beside the mark picks it, Shift with an arrow and Page Up and Page Down go a tenth of the ticks, Home and End the ends. On a `free` dial (the camera's, whose ranges are continuous) Shift while dragging or scrolling goes a tenth as far and between the ticks (`moved-between`, the nearer tick and how far from it) and a click on the readout types one (`typed` hands over the text as it was written; the owner puts the value in through `current`, `between` and `value-text`, which the readout shows between ticks, or counts up `rejected` and the numbers shake back). The mark is muted at rest and full colour with the border lit while the dial is grabbed. Its value is a place in `stops`; with no stops it shows a dash and is the same height.
- `ShotControls` is two rail rows for one photo's settings. Shutter and ISO dials sit side by side with a Focus slider below. Each dial starts with a Camera stop that means like the camera. The slider's unset state has no handle or fill and reads Camera. The owner gives the stops, indices, focus position, readout, enabled flags and reason tips. `show-shutter` hides the Shutter dial where a card has its own. Own values mark the rail changed. Picks and the focus reset are reported through callbacks.

### Selection is the outline

Every picked thing is the thick outline in a hue over a muted inside, whether a segment, a tile, a toggle or (in Settings) the picked tab of the column (the accent) or the picked search result. The filled violet is for the one filled button and a lit switch's glyph. `tests/design.rs` fails on a card that uses `Theme.fill` (a step's done mark in the setup card is the one listed exception). Settings' All, On and Off is the kit's `Segmented`. A plugin tile or row there sits on the card or the window, with no hairline round it and no second box inside a card.

Two or more switches that belong together are `ToggleTile`s, each its own tile with its own outline (Transforms' Mirror and Upside down, Cinema's four tools), rather than a joined pair of filled segments.

### Bars: raised squares and one rule for labels

The header bar's controls are one height (`Theme.u(18)`, a little taller than a card's row) and all raised squares or raised buttons. They are the source picker, the Sources button, Presets, Settings, Plugins, Cameras and the MCP button (two raised segments side by side, outlined in the accent while an AI is changing things). A layout of their own centres each on the bar's height (a `y` inside a layout is ignored). The preview's chin follows the card rule. Sources, Settings, Plugins and Cameras show their word beside the icon like Presets, since the bar has the room and people misread those icons. In a narrower window these four words go first, together (`TopBar.bare`). Every other control is an icon with its word in the tooltip, the actions (Hide, Pop out) are raised icon buttons and the ones that remain on (Camera, Skeleton, Lens outlines) are icon `ToggleTile`s lit with the outline in the preview's colour. The window's footer is the header bar's colour, with the streaming camera in ink and its size dim on the left (or the status in a word) and while streaming the frame rate and throughput on the right as readouts in a card's value type, each behind a small icon with its full name as the tooltip, in a box wide enough for its widest value. It has no dot or pill.

When a shortcut or a Stream Deck key is refused, the status bar shows the reason for six seconds in `warn`, in the place of the status (`Host::tell`). With another window in front it's a notification too, never over something full screen.

On Windows 11 and on KDE Plasma the OS title bar's caption takes the header bar's colour (`Theme.chrome`) and its text the bar's ink, set again when the look changes (`frame::dress` and `kde.rs` for Plasma). GNOME and the other desktops draw their own from the system.

### A button in one of the window's bars

A button in the header bar, preview bar or status bar goes in a `ButtonSlot` with a `part` (its id in the settings file, which can't change later) and a `name`. **Edit buttons** can hide it then and the right-click entry comes with it. The slot brings the gap to its neighbour in `before` or `after` and the bar's layout has no spacing. That way a hidden button leaves no double gap.

- `stays: "why"` is for the few that can't be hidden. The reason is its tooltip while editing.
- `speaks: <condition>` with `returns: "when"` brings a hidden button back while it has something people have to see (the camera is off, an AI app is at work).
- `comes-up: true` is for what only shows when it matters (Update, On air, Adjusting). It gets no eye.
- `EditSpot` instead of the slot is for a part that places itself, like a pin. `EditRoom` is the bar's empty room and goes in first.

While editing, a hidden button is a ghost at 0.45 with a grey eye and the others have a violet one. A button here can't have an eye as its own icon, since these are the only eyes in the bars. Hide preview is a monitor and is crossed out while the preview is hidden, like the camera beside it.

### Icons

Icons share one drawing language of a 16 unit grid, a 1.4 stroke with round caps and joins and filled shapes only where the thing is solid (a stop, the contrast half). Every icon shows what its row does to someone who hasn't seen it. A new one is looked at on the contact sheet at 8x for gaps, bumps and uneven strokes before it goes in. The camera has one base drawing (`camera`, the Camera card's) and every other camera is an edit of it, with `camera-off` as the base crossed out and `snapshot` as the base with a flash dot.

### Icon rail

A card's label column is a column of icons, where the icon is the label and the full word is its tooltip, in every card (Settings' pages use named rows). A slider on the rail is the effects crate's `RailSlider`, which marks itself changed by comparing with its default; a row of picture settings the camera reports (the Webcam card) takes its icon from the control's name. `RailRow` (kind `row`) is the one row for that, made of an icon (`icon`, in the card's colour quietened, grey when disabled), the word it stands for (`label`, which is the tooltip, what a screen reader reads and what the settings search finds), an optional longer `tip` and then the control. A row that goes on from the one above has `has-icon: false` and leaves the rail's room blank.

One on/off setting gets a `SwitchRow` (kind `row`) with the icon, the setting's name as text beside it (cut with an ellipsis and a tooltip when it doesn't fit) and the kit `Switch` out at the right edge, centred on the row. A lone switch row must carry its label, since the icon alone is unclear for an unusual setting. Under it is a `RailRow` with `named` set, which is the one option that writes the label out. A `ToggleTile` is only for a group of them (Camera's four, Phone's Notify and Stop pairs) or an icon-only tile in a row of buttons; a single one across a full row is not used. `design.rs` fails on a `RailRow` that contains a lone `ToggleTile` or a lone `Switch`. A `ToggleTile` with no `icon` has no icon slot, its text starts at the tile's padding.

An icon that is part of a row follows the row. In a `named` row (a plugin row, a `SwitchRow`) the icon, the name and the control all show the row's own tip (`tip`, `tip-detail`) and the icon takes none of its own; a card header's icon shows the title's tip. Only a bare icon that is the whole label (a `RailRow` that isn't `named`) has a tip of its own, its word. A `ProblemMark` is centred on its row's control and its "!" is drawn (a stem and a dot, centred by their own height) rather than typeset, giving the same room above and below it inside the circle.

A setting changed from its default gets a quiet mark on its row, from `changed` on the `RailRow` (the card works it out from its own values). There is no reset icon, since a double-click on a slider resets it. A card with a header Reset lights it when something on the card is off its default. `Theme.mark-dot` picks how the mark looks, in one place for every card. False lights the row's icon (the card's colour mixed half towards the text colour) and true leaves the icon quiet and puts a small dot in the card's colour at its corner. The specimen's rail row shows it in the "on" column.

## Bubbles

One popover for every place that needs one (the colour picker now; the live crop, the chasing dots and the like later). It is the kit's `Bubble`, a frame in the card's colour with a pointer at the control it belongs to, a `bubble` surface, `Theme.stroke` for its line and `r-bubble` for its corners. It sits inside the control it points at, as big as that control and takes no room in the card. Opening it moves nothing. It opens above the control, flips below when it doesn't fit above, holds its frame inside the window (`BubbleSpot` has the arithmetic) and puts the pointer over the control's middle. A press anywhere outside closes it and the card behind never sees that press; Escape closes it too. The focus goes in when it opens and back to the control when it closes. What goes inside is up to the caller and built from kit controls.

The frame and its pointer are one outline, a single closed path stroked at `Theme.stroke`, giving the pointer the frame's own line and joining it with no seam wherever along the edge it sits. It pops in from `Motion.pop-from` with a hair of overshoot and fades in. It fades out when it closes (Escape closes it instantly; a press outside eases it out) and the pop-up goes when that is over.

## Live pictures

A picture in a card or a bubble is a small copy that costs nothing until someone touches the control. The held bubbles below are the one use now. The Transforms card's zoom and pan map used to have one under its crop and doesn't, because the phone only streams the crop and the main preview already shows it. The map is the frame's shape on an empty field with the crop drawn on it (the pad's frame handle, a rounded outline with the surround dimmed round the same rounded cut).

### Held bubbles

The popup bubble takes the focus and the pointer (a press outside closes it), which a slider being dragged or keyed can't spare. A bubble that explains a number is drawn another way, with a `Peek` in the control, the one `Peeks` global and a `PeekLayer` at the top of the window (next to the tooltips' layer, in the main window's document). It draws the same `BubbleFrame` (frame, pointer, `BubbleSpot`'s placement) at one size, `PeekBox`, for every kind. What is inside changes and the bubble doesn't. It points at the control's handle (the slider gives `Peek` the handle's place: `has-point`, `point-x`, `point-y`, `point-w`, `point-h`) and follows it while it fits; near a window edge the frame remains inside the margin and its pointer slides along the frame's edge to go on pointing at the handle (`BubbleSpot.tip`). It takes no press and no key and the drag or key that opened it goes on. It sits over the card and takes no room in it. A tooltip waits while it is up.

When there is one:

- Only while the control is touched, meaning held with the pointer or keys used on it (arrows, Page keys, Home, End) and for a moment after the last one (about a second) and only while it has the focus. Hovering alone shows the tooltip, never the bubble.
- Only when the main preview can't show the change right then, because the effect is off or because the setting is a behaviour over time. The card passes `peek` (a kind) to the slider, or `""` for none. A grade on a stream that's on has none.

What it draws, by kind: `picture` (a small picture the plugin gives it through `set_ui_image`), `chase` (a ring and a dot from four numbers for where you are and where the framing is) and `text` (a sample at a size, with the phone's 360 dp screen as the scale).

The cost rule is that a live picture in a bubble is a small, low-frame-rate copy (about 8 a second) that only exists while the bubble is up. The slider emits `peek-changed(open)` when its bubble comes up and goes down. The card hands that to its plugin and the plugin makes pictures, asks for people or moves dots only between the two. Nothing runs while it is closed. `app/tests/peek_cards.rs` and `crates/shell/tests/peek.rs` check it.

## Status, lists, dialogs and rows that come and go

- `Status` (kind `status`) shows what a card is doing as one coloured word or short phrase (`kind` quiet, ok, warn, err), on one line with an ellipsis and no surface; the sentence goes in `detail`, its tooltip. `Tag` is a small raised label (`r-ctl` corners, no pills) with the same `detail`.
- Every button has a surface at rest: `Button` (every role) and `IconButton` are raised squares; only an icon inside a field is `bare`. An `IconButton` or icon-only `ToggleTile` in a `ListRow` sets `on-strip`, since the strip is the same raise and a raised square on it would not show. `Button.reserve` lists every text a label can be, to stop the button changing width; `Button.dialog` gives an even floor for a dialog's button row (`DialogButtons`).
- `Card` has the header's one reset button (`has-reset`, `reset-lit`, `reset-label`, icon only, as tall as the header switch and a little narrower so the two sit as a pair, lit only while something is off its default), `idle` (fades to the disabled look and back), a card with no content under its header is no fold (no hover and no cursor), `action-reserve` for a header action whose text changes.
- `ListRow` (kind `list-row`) is a raised strip in a list, with name and a dim line on the left and its buttons on the right. A dialog is a title, section headings with ListRows or controls and a `DialogButtons` row, with no Card inside a Card.
- `SwitchRow.problem` is the round red "!" (`ProblemMark`) before the switch (a pixel above the middle), with tooltip name and body from `problem-title` and `problem`. `SwitchRow.word` is a short dim word next to the switch, where a second line of text under the row would have said it, limited to one word or two rather than a sentence.
- `PictureField` (kind `picker`) is a file a card takes (the picture behind you, a LUT) as a raised slot with its thumbnail or an empty glyph and its name; a file that can't be opened gets a `ProblemMark` with the reason. The state must be in the control and not in a line of text beside it.
- `LensRow` (kind `segmented`) is the lens tiles, up to five in a row. Each tile's width is a separate spring and its drawing fades with it. Three lenses becoming two or five reflow with motion (the others slide, a new one grows, a lost one shrinks and holds what it said while it goes). A change mid-way turns round from where everything is. More lenses than five are rows of a `PictureSegmented` with the same `LensArt`.
- `Card.reset-shortcut` is the reset button's own shortcut (a right-click on the button offers it); the card has no copy of it.
- Settings rows share one width for the control at their right edge, `Theme.control-w`. In a named row the control sets `preferred-width: Theme.control-w`, `min-width: Theme.control-min` and `max-width: Theme.control-w`. A long name then takes room from the control and gets its own width up to `u(80)`. A `Segmented` writes `self.room` for `preferred-width` and `max-width` instead. That is `control-w`, or what its names need when that is more (a long translation). At the largest text `control-w` grows with a loosening density (244 px, 272 px at Comfortable) so Comfortable beside Compact and Default fits the same width as every other row. No name touches its segment's edge. A `ChoiceField` prefers `control-w` too and one in a layout that gives it no width still has a real one.
- `Status` shows a tooltip with its full text only when the text is cut short (and its `detail` when it has one). `LinkText`'s words sit on the line of what is beside it, like every other word the kit centres. A `Segmented` gives each name its own room while the row has it and shrinks every name's room by the same share when the row is too narrow and fits at any width a card gives it. A held bubble that changes what it draws (`Peek`) fades the new drawing in over the old.
- Rows that appear with a state are an `Unfolding` in an `UnfoldGroup`, opening and shutting in height and opacity, both ways, turning round mid-way, without `if state: Row`.
- Menus: `MenuSurface` and `MenuItem` (kind `menu`) are the one menu look and motion. A row that deletes or removes something sets `danger` for red words and a red icon. Slint's own `MenuItem` has no such property. In a `ContextMenuArea` a row is red when it is called Remove or Delete.
- Sliders and pads with a default show "Double-click to reset" themselves and `tip` is only the name; a first click waits for the double-click interval (`ClickWait`), a drag does not.

## Tooltips

Most cards will turn labels into icons and put the word in a tooltip. A tooltip is how people learn the window. It is part of the kit's look and not a system popup, because Slint's own `Tooltip` follows the pointer, waits a fixed 500 ms and can't be placed. The kit draws its own. Don't write `Tooltip { }` in a card.

A tooltip has up to four parts and only the first is needed:

- The name (`tip`) is in body size and semibold. Most tooltips are only this.
- A detail (`tip-detail`) is a line or two in `small` and `ink2`, wrapping at about 36 characters (the box is at most 260px wide with its padding, `Theme.u(120)` of text). It explains, the name doesn't repeat itself. A text that reads "Name. Longer explanation" is split into the two.
- A hint (`tip-hint`) is a last line in `tiny` and `faint`, smaller and dimmer than the detail, for what a gesture does ("Double-click to reset"). Every kit control that takes `tip-detail` takes `tip-hint` too.
- Keys are small keycaps on the right of the name. A control with a `shortcut` shows the keys of its saved shortcut without being told (`Shortcuts.key-chips`); `tip-keys` gives them explicitly.

The look is the `sel` surface (the token for a tooltip), a 1px `line-hover` outline, `r-ctl` corners so the roundness setting moves it, `u(5)` by `u(3)` padding and a soft shadow (the software renderer the specimen uses doesn't draw shadows; the window does). Keycaps are `card` chips. All tokens, which Classic and a later look follow. A dot in the card's colour before the name is there (`hue` on `Tip` and `TipBody`) and the kit's controls don't use it, since only the controls that are given the card's colour (switch, slider, segmented) could carry it and a card whose buttons and fields have none would show half its tooltips tinted. To get it, a card passes `hue`.

A tooltip sits below the control it explains, centred on it, `u(2)` away and flips above when it would run off the bottom and there is more room above. It is held `u(4)` inside the window's sides and never follows the pointer (`TipSpot` has the arithmetic). Timing is meant to be quiet while someone is working and quick while they are reading. All the numbers are named properties of the `Tips` global, beside `delay`:

- The wait counts from when the pointer rests, not from when it came in. The pointer rests while it remains inside `rest-radius` (4px) of where it last left that circle; a move that leaves it restarts the wait and recentres the circle there. A pixel or two of jitter is still a rest and a slow creep is not. The window's input watch (`input.rs`) tells `Tips.moved` where the pointer is, since Slint only gives a touch area its own pointer position.
- The first tip comes up after a rest of `delay` (500 ms). For `warm-for` (1 s) after a tip went down the next one needs only `warm-rest` (100 ms). Crossing a row of controls shows no tip until the pointer settles.
- A press, the start of a drag or the wheel anywhere ends the warm time (`Tips.cool`, done by a `Tip` from `press` and `wheel` and by the input watch for a press or wheel on any other element). The next tip needs the full `delay` again and it remains cold until a tip has shown.
- For `quiet-for` (2.5 s) after any value is changed from the window (a slider, dial, switch, choice, field), every wait is `quiet-factor` (2.5) times as long, warm ones too. The window calls `Tips.changed` whenever a card or a settings section sends one of its callbacks to its plugin.
- A press or the wheel on a control takes its tooltip down until the pointer leaves it. The keyboard focus (after Tab or an arrow key) shows it instantly, with no wait. A tooltip is there for people who don't use a mouse.

A window gets these hooks by exporting `Tips` from its document (the main window, Settings and plugin windows do); without it the tips still show, after the plain `delay` from when the pointer came in.

How a control has one:

- A kit control takes `tip` (and `tip-detail`, `tip-keys`). It contains a `Tip`, written `usage := Tip { says: root.tip; hover: touch.has-hover; inert: !root.enabled; focused: ...; }`, calls `usage.press()` and `usage.wheel()` from its touch area and sets `inert` when its own touch area is off, to let a disabled control still give its reason.
- A control that can cut its own words short (a label, a value, a readout) passes them as `cut` while they are cut and "" otherwise. The tip then opens with the whole text and `says` moves into the lines under it. Every text that ends in "…" can be read whole this way.
- A text or a box with no touch area of its own contains `Tip { says: ...; inert: true; }`, which watches the pointer over it. Put it first among its siblings so it doesn't cover a clickable element. An elided text only has its tip while it is cut.
- A `Tip` goes in a control (not in a layout) and covers it. That is what the tooltip points at. It isn't under an `if` (apart from the tip of an elided text), since no signal tells a tooltip its control was removed, though the window takes a tooltip down within a second of its control going.
- Every window has a `TipLayer` as its last child, which draws the tooltip over the rest of the window. The kit's pop-ups with tooltips (`DialogFrame`, `Bubble`, `WhatsOn`) hold one each since a pop-up covers the window's. Without a layer a tooltip doesn't show.

`tests/tooltips.rs` has the timing, the placement and the parts; the specimen's second sheet (`tips-new.png`, `tips-classic.png`, `tips-oled.png`, `tips-light.png`) draws a name, a detail, keys, a long detail, a tint and a tooltip flipped above and held in from the edge.

## Colours

`ColourField` is the one way to pick a colour, a swatch as wide as its row that shows the colour itself, in a raised well so a colour near the card's own still reads as a control. A click opens a bubble with a saturation and brightness pad, a hue strip, a pipette that picks from the preview (the plugin starts that pick) and, behind a small switch, the exact values, with hex on a separate line with its `#` and then red, green and blue in three equal boxes (three digits fit). The values open and close with the bubble growing and shrinking round them and the fields fading in a touch behind (`Unfold` and `Fade`). Typed hex is read with or without the `#`, as 3 or 6 digits, or with an alpha on the end (4 or 8 digits) which is dropped; any other text reverts (`effects::shared::parse_hex`). The pad and strip hold full colour and don't use the muted look of a slider's fill, since the colour is what they are for. The plugin records hue, saturation and brightness as the pad left them so a grey or a black retains its hue and stores whatever it already stored.

## Specimen sheet

Every kind in every state, side by side, in each of the four looks. Rows are kinds and columns are rest, on, hover, focus, held, disabled, placeholder and a long text (what a German translation gives). A kind with no cell in a column has no such state. Read it as a picture. A kind whose hover or held cell looks like its rest cell is the usual fault, as is a long text that is cut off or runs out of its row.

```
cargo run -p telescope-shell --bin shell-specimen -- OUT
```

in `rust/` (with `SLINT_BACKEND=testing`, which opens no window) writes `OUT/new.png`, `classic.png`, `oled.png` and `light.png` (and `tips-` ones for the tooltips). The cells are drawn from `crates/shell/ui/specimen.slint` and the grid is laid out in `crates/shell/src/specimen.rs`. A new kind or a new state is a line in its `KINDS` table and a block in the .slint file. Regenerate it after changing a widget and look at what moved.

## Shot tests

The tests named `*_shots.rs` in `app/tests` and the film tests in `crates/shell/tests` (`kit_motion_film.rs`, `kit_r2_film.rs`, `kit_leftovers.rs`) draw pictures from the real kit and card sources with the software renderer and save PNGs when `CARD_SHOTS`, `MOTION_SHOTS` or `KIT2_SHOTS` names a folder; without it they pass and save no PNGs. They are snapshots in the sense of pictures rather than stored pictures. Nothing is compared with an earlier PNG and none is committed. A change in how a widget looks is found by regenerating the pictures and looking. What the same tests assert (sizes, where things are, how a motion moves frame by frame) is checked every run. Render them under `SLINT_BACKEND=testing` so no window opens.

## Adding or changing a control

Put it in `ui/widgets`, give it a `control-kind` from the table (add the kind here first if it is truly new), build it from tokens only, add it to the specimen sheet and use it from the card. A card that needs a look the kit lacks requests a new kind or a new variation of one and doesn't draw its own.

## Motion

All movement goes through `ui/widgets/motion.slint`. How the app feels is tuned in one file. A motion is a spring that Slint steps itself (`easing: spring(bounce)`, `duration` is the spring's period). Give a spring a new target mid-move and it continues at its speed. A retarget bends the movement and no motion restarts or fights. Springs only ask for frames while they move.

Two families. Spatial motions (a place, a size) may overshoot a little when they are small and fast; effects (colour, opacity) never do and are held inside 0 and 1.

| Motion | For | Spring |
|---|---|---|
| `Settle` | A handle, a strip or a height that something other than the person moved | 200 ms, no overshoot |
| `Flick` | A switch's handle | 260 ms spring, bounce 0.22 (about 2% overshoot, so it never touches the track's border): a short move takes at least 220 ms, so its first frame moves under 1.5 px and its peak is about 3 px a frame |
| `Worm` | The picked option's outline in a one-of choice (segments, picture tiles, corner picker, tabs, the settings nav) | the leading edge on a 110 ms critical spring, the trailing edge on a 280 ms spring with bounce 0.3 that starts at the same moment (no delay); on a grid the second axis is 1.3x longer and the first 0.9x |
| `Unfolding` | Rows that come and go with a state (the blur sliders after Blur) | the `Unfold` spring drives height and opacity together, both ways |
| Restart bars, the download banner | A bar whose room opens and shuts with it | the `Unfold` spring through its `lands`, which aims a little past shut, so the bar reaches 0 px while it still moves instead of creeping through its last pixels |
| `Page` | The contents of a tabbed or optioned place (Primaries, Curves, LUT; Off, Blur, Picture): the picked page and the one that goes share one period both ways, so their heights always add up to one page's and the card goes straight from one height to the other; they overlap and cross-fade (`PageGroup`) | `Motion.reflow-open`, both ways |
| `ClickWait` | How long a first click waits for a double-click (a reset) | 350 ms, shared by sliders and the pan map |
| `Pop` | A bubble's size coming in, from 0.9 | 150 ms, bounce 0.4 |
| `Tone` | Hover, press and held colour (0 rest, 1 lit) | 90 ms up, 140 ms down, press at once |
| `Fade` | An opacity: bubbles, tooltips | 120 ms in, 100 ms out |
| `Unfold` | A card or section opening and closing | 170 ms open, 130 ms shut |
| `Press` | A button's face going back after a click | 220 ms, in at once |
| `Gone` | Says when what is leaving has faded out, for its pop-up to close | the length of a `Fade` out and 40 ms more |
| `Glow` | The accent ring round Start streaming until the first stream ever: the only thing that moves without being touched | three breaths of 2.6 s at about 30 pictures a second (fewer on a slow computer, in the same time), then a still ring; still from the start with motion reduced or off |
| `StartStage` | What the preview's stage draws from a start to its first picture (`telescope_core::start`): the longest motion in the app, as long as the start itself, and the only one that opens onto a live picture (0.3 to 0.75 s) | springs in Rust from the times of the steps, so a retarget bends them too; nothing flashes or goes through white; a still per step with motion reduced or off and in a window the processor draws |
| `Arrival` | Content that took a placeholder's place: half solid in the first frame, then up to full | via `Fade` |

The lens row's outline is not a Worm element. Its two edges are tile numbers on the worm's springs and where a tile number is on screen is read from the tiles each frame, because a spring that chases a place another spring is still moving only moves once that one has stopped (the outline would sit at the placeholder's place and then jump).

A one-of choice (`Segmented`, `PictureSegmented`, `AnchorFrame`, the settings nav, All/On/Off, colour grading's pages) draws its picked outline and muted inside as one `Worm` over the options' surfaces and under their text. A pick stretches it onto the new option. The edge on the side it moves to leads (stiff, quick, lands exactly) and the other trails a beat later and passes its place a little as it snaps in. It takes the same time however far it goes. On a grid (the corner picker) it goes across first and down a beat later and the path bows. A key moves it like a click does. The first place it is given is never travelled to. A layout that resizes moves it with the layout (it glides while a pick is under way and until it has arrived; every pick sets that and arriving clears it; a pick mid-flight, or back to where it came from, does not snap it). The outline is drawn above the tiles, the names and the drawings and the muted inside under them (`outline-only` and a `WormFill`), in that order every time. `PictureSegmented` has `columns`, giving one control, one worm and arrows along rows and up and down columns, rather than a one-dimensional index. The lens row's tiles make room for each other on `Motion.reflow-open` and `reflow-close` (the pace of the Name tag's position move, slower than a fold's `unfold-*` so the eye can follow it), both ways. A multi-select (`ToggleTile`) has no worm. Its outline and inside fade in and out together (`Motion.tile-in`, `tile-out`), since the outline does not move between the tiles.

Beyond those, a dropdown's list fades in with a small drop and fades out after a pick (a key closes it instantly); a button's click darkens its face instantly and eases back, with its words sinking a pixel to make even a quick click visible; a card's rows fade as it closes round them to stop a clipped handle showing as a stray arc; a shut card has the same room above its title as below it (the bottom padding goes with the fold); a dial's stops fade in when they arrive after the dash that was in their place.

Rules:
- The person always wins. Only a finger on a control puts it where it is going at once (`snap`, a dragged slider or pad or dial strip). Keys, clicks on a track, resets and a change from outside (Auto, a preset, the phone, an MCP client) all glide. No key snaps a place or a size (a key may make a colour follow at once). A fold the person makes, by click or key, glides; state loaded from outside snaps.
- Every motion chains with no seam. A new target mid-move holds the place and the speed, however often it comes (`tests/kit_hammer.rs` retargets each motion 60 times at random moments and checks it against the ideal chain of springs). Slint starts the new spring from the place the property last evaluated. A control that moves a target from a callback reads the motion's place first (`xyz.sync()`) or every retarget loses up to a frame of the move. No `delay`, no `cubic-bezier` or `ease` curve on a moving element, no `snap` that a key sets (`tests/design.rs` checks all three).
- Whatever is removed is removed after its out-motion. A dropdown's list (a pick, Escape, a click outside, a lost focus), a dialog (`DialogFrame.leave()`, `left`), a menu (`MenuSurface.leaving`) and a bubble all fade out and the pop-up goes after; clicking the field while its list is going turns it round. A tooltip goes down with its owner (`Tips.dismiss()` for what hides with `visible`; the heartbeat for what is removed).
- A stepped slider (steps of 8 px or more) is a magnet while dragged. The handle follows the pointer, held back near each step (`detent`), the value changes at the midpoint between steps and the handle springs into its slot when let go.
- A stroked `Path` is drawn 1:1: its element is the box, its viewbox the box less one stroke, making a unit a pixel (`bubble.slint`, `pad.slint`, `stepper.slint`); positions that a handle moves are whole physical pixels (`round(x / 1phx) * 1phx`).
- A word in a pill, a button, a bar or beside an icon is a `Word` (`ink` is its colour), because Plex's capitals sit low in its line box and a centred `Text` comes out up to two pixels low. A `Text` that wraps takes `height: Theme.words-height(parent.height, self.font-size, self.preferred-height)` with `vertical-alignment: center`. Both are worked out for Plex. Text in `Theme.mono` (the system's font) is centred by its own height. A drawing and a name in a tile are centred as one block from the drawing's top to the name's baseline.
- A move across and down leads with one axis (`Motion.lead`, `Motion.trail`), giving a path that bows and does not run straight or turn a corner.
- A colour that depends on state animates with `animate background { duration: Motion.tone-for(pressed); easing: Motion.tone; }`; a colour that comes up while held is a `Tone` and is mixed with `Theme.lit` or `mix`, which hold their factor between 0 and 1.
- No motion but `Glow` and `StartStage` runs longer than about 400 ms. No animation changes a card's height except a fold, which is the height change.
- Reduced motion (the desktop's setting, `TELESCOPE_MOTION=full|reduced|off`, or the `Motion` global) snaps every move but still animates colour and opacity; off turns all animation off.
- A step of an animation is cheap, for a slow computer's sake. What nobody can see follows nothing: a hidden `Tip` or `Peek` doesn't read its `absolute-position`, and neither should a `changed` handler. `rust/app/tests/smooth_motion.rs` counts what a step works out.
- An animation starts with the first picture that shows it, not with the click, whose work would use up its first steps. Wait for its end with `Gone`, not with a `Timer`.
- Springs are animated on a built-in element number (a border width), not on a property of the component and not on an x, since the interpreter the app runs the kit through only preserves the speed for built-in non-geometry properties.
- `transform-scale` (the bubble's pop) is drawn by the femtovg renderer and ignored by the software one, which the tests and renders use.
- Put a motion that is not a child of a layout inside a Rectangle, since an empty element in a layout takes a cell.

