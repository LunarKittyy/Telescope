//! The editor for One picture, which the Cameras window shows in place of its cameras: a live preview to drag, resize and crop
//! the streams on, and the controls for borders, corners, the background and saved layouts. Changes to the layout that goes out are
//! seen at once, those to another one (the draft) when it's put on. It draws what editor_props says and reports the pointer in px of the picture.

use telescope_core::i18n::Fields;
use super::*;
use crate::composite::{self, crop_px, Tile, MAX_BORDER, MAX_RADIUS, MAX_TILES, MIN_SIZE, SNAP};
use telescope_core::frame::PixelFormat;
use telescope_core::host::{FileDialog, FileDialogKind, RequestId};

/// The editor, as a piece of the plugin's UI.
pub(super) const WINDOW: &str = "editor";
const EDITOR_UI: &str = concat!(include_str!("../ui/parts.slint"), "\n", include_str!("../ui/composite_editor.slint"));
const T_PREVIEW: &str = "editor-preview";
const PICTURES: &str = n_("Pictures (*.png *.jpg *.jpeg *.webp *.bmp)");
/// How far from a handle a click still grabs it, in px
const HANDLE_PX: f64 = 9.0;
/// About 15 pictures a second is plenty to line things up by
const PREVIEW_MS: u64 = 66;
const PREVIEW_MAX_W: u32 = 1280;
/// Arrow keys move the picked stream this many pixels of the picture (Shift: ten times as far)
const NUDGE_PX: f64 = 1.0;
const ZOOM_STEP: f64 = 1.1;
/// A name as an empty tile writes it: a long one ends in an ellipsis.
fn shortened(name: &str) -> String {
    if name.chars().count() <= composite::MAX_NAME {
        return name.into();
    }
    format!("{}…", name.chars().take(composite::MAX_NAME - 1).collect::<String>().trim_end())
}

/// The handles round a tile, as (name, across, down).
const HANDLES: [(&str, f64, f64); 8] =
    [("tl", 0.0, 0.0), ("t", 0.5, 0.0), ("tr", 1.0, 0.0), ("r", 1.0, 0.5), ("br", 1.0, 1.0), ("b", 0.5, 1.0), ("bl", 0.0, 1.0), ("l", 0.0, 0.5)];

#[derive(Clone, Debug, PartialEq)]
enum DragKind {
    Move,
    Resize(String),
    Pan,
}

struct Drag {
    kind: DragKind,
    /// Where it began, in fractions of the picture and in px, and the tile as it was.
    start: (f64, f64),
    pos: (f64, f64),
    /// The tile as it was drawn, at the zoom Max zoom allows.
    tile: Tile,
    /// The zoom the layout has for it, which can be past that: a drag that leaves the shown zoom alone leaves this alone.
    saved_zoom: f64,
}

/// The keys held during a pointer event.
#[derive(Clone, Copy, Default)]
struct Mods {
    ctrl: bool,
    shift: bool,
    alt: bool,
}

/// A row of the Streams list.
struct Entry {
    id: String,
    name: String,
    running: bool,
    /// As the window knows it. None for one it doesn't.
    camera: Option<CameraInfo>,
}

impl Entry {
    fn row(&self) -> Value {
        let c = self.camera.as_ref();
        let (word, about) = match c {
            Some(c) if !c.place.is_empty() => (c.place.clone(), String::new()),
            Some(c) if c.used && !c.there => (tr("Not connected"), tr("Its place in the picture is empty until it's connected.")),
            Some(c) if c.used => (tr("Only here"), tr("It has no virtual camera of its own.")),
            _ if self.running => (String::new(), String::new()),
            _ => (tr("Not in use"), tr("It starts when this layout is shown.")),
        };
        json!({
            "text": self.name, "icon": c.map(|c| c.look.icon.as_str()).filter(|i| !i.is_empty()).unwrap_or("camera"),
            "system": c.map_or("", |c| c.look.system.as_str()), "colour": c.map_or("", |c| c.look.colour.as_str()), "word": word, "about": about,
            "streaming": self.running, "status": if self.running { tr("Streaming") } else { tr("Not streaming") },
            // One with no virtual camera is stopped when it's taken out of here
            "leaves": c.is_some_and(|c| c.used && c.place.is_empty()),
            "needed": c.is_some_and(|c| c.needed),
        })
    }
}

/// What a name typed into the prompt is for.
#[derive(Clone, Debug, PartialEq)]
enum NameFor {
    Save,
    Rename(String),
}

pub(super) struct Editor {
    selected: i64,
    /// The tile and handle under the pointer.
    hover: (i64, String),
    drag: Option<Drag>,
    /// What the drag going on does, shown in the corner.
    mode: String,
    /// Snap lines to draw while dragging, in fractions of the picture.
    guides: (Vec<f64>, Vec<f64>),
    /// The picture's size on screen in px, from the last pointer event or the window.
    area: (f64, f64),
    cursor: &'static str,
    /// The name prompt's purpose and what it starts with.
    asking: Option<(NameFor, String)>,
    /// What was wrong with the name just entered, under its box.
    ask_problem: String,
    /// "There's already a layout called…": what asked, and the tidied name.
    replacing: Option<(NameFor, String)>,
    /// Which colour the sliders under its swatch change: "border", "background" or "".
    colour: &'static str,
    /// The open file dialog for a background, and the layout it was opened for.
    pub(super) picture_asked: Option<(RequestId, String)>,
    compositor: Compositor,
    prepared: Option<(Layout, (u32, u32))>,
    /// The streams whose pictures the last drawing had.
    drawn: Vec<String>,
    /// Tiles the eye took out of the layout while this window is open, with the layer they were on: the eye brings one back as it was.
    forgotten: Vec<(usize, Tile)>,
}

impl Editor {
    fn new(reader: PictureReader) -> Editor {
        Editor {
            selected: -1, hover: (-1, String::new()), drag: None, mode: String::new(), guides: (Vec::new(), Vec::new()), area: (960.0, 540.0),
            cursor: "", asking: None, ask_problem: String::new(), replacing: None, colour: "", picture_asked: None, compositor: Compositor::new(reader), prepared: None, drawn: Vec::new(), forgotten: Vec::new(),
        }
    }

    fn tile_rect(&self, tile: &Tile) -> (f64, f64, f64, f64) {
        (tile.x * self.area.0, tile.y * self.area.1, tile.w * self.area.0, tile.h * self.area.1)
    }

    /// (tile index, handle or "") under pos, the picked tile's handles first and then the frontmost tile.
    fn hit(&self, tiles: &[Tile], pos: (f64, f64)) -> (i64, String) {
        if let Some(tile) = usize::try_from(self.selected).ok().and_then(|i| tiles.get(i)).filter(|t| !t.locked) {
            let (x, y, w, h) = self.tile_rect(tile);
            for (name, across, down) in HANDLES {
                if (x + across * w - pos.0).abs() <= HANDLE_PX && (y + down * h - pos.1).abs() <= HANDLE_PX {
                    return (self.selected, name.to_string());
                }
            }
        }
        // a locked tile can't be moved by a click on the picture: the click goes through to what is behind it
        for (i, tile) in tiles.iter().enumerate().rev().filter(|(_, t)| !t.locked) {
            let (x, y, w, h) = self.tile_rect(tile);
            if pos.0 >= x && pos.0 < x + w && pos.1 >= y && pos.1 < y + h {
                return (i as i64, String::new());
            }
        }
        (-1, String::new())
    }
}

fn cursor_for(index: i64, handle: &str) -> &'static str {
    match handle {
        "tl" | "br" => "nwse",
        "tr" | "bl" => "nesw",
        "l" | "r" => "ew",
        "t" | "b" => "ns",
        _ if index >= 0 => "move",
        _ => "",
    }
}

/// tile with what it shows moved along with a right-drag of delta (px on screen), as if dragging the stream.
fn panned(tile: &Tile, from: &Tile, frame: Option<&Frame>, rect: (f64, f64, f64, f64), delta: (f64, f64)) -> Tile {
    let Some(frame) = frame else { return tile.clone() };
    let (fw, fh) = (frame.width as i64, frame.height as i64);
    let (x0, y0, x1, y1) = crop_px(tile, fw, fh, (rect.2.round() as i64).max(1), (rect.3.round() as i64).max(1));
    let rw = ((1.0 - tile.crop_l - tile.crop_r) * fw as f64).max(1.0);
    let rh = ((1.0 - tile.crop_t - tile.crop_b) * fh as f64).max(1.0);
    let cx = from.cx - delta.0 / rect.2.max(1.0) * (x1 - x0) as f64 / rw;
    let cy = from.cy - delta.1 / rect.3.max(1.0) * (y1 - y0) as f64 / rh;
    Tile { cx: cx.clamp(0.0, 1.0), cy: cy.clamp(0.0, 1.0), ..tile.clone() }
}

fn hex_channels(colour: &str) -> [u8; 3] {
    let byte = |i: usize| colour.get(i..i + 2).and_then(|h| u8::from_str_radix(h, 16).ok()).unwrap_or(0);
    [byte(1), byte(3), byte(5)]
}

impl CompositePlugin {
    pub(super) fn editor_spec(&self) -> UiSpec {
        UiSpec { source: SlintSource::Text(EDITOR_UI.into()), component: "CompositeEditor".into(), props: self.editor_props() }
    }

    /// The editor came up in the Cameras window.
    fn open_editor(&mut self, host: &mut dyn Host) {
        if self.editor.is_none() {
            self.editor = Some(Editor::new(self.reader.clone()));
        }
        self.thumbs.borrow_mut().show_again();
        host.schedule(PREVIEW_MS, T_PREVIEW);
        self.show(host);
    }

    fn close_editor(&mut self, host: &mut dyn Host) {
        self.editor = None;
        self.lost.clear();
        host.cancel_schedule(T_PREVIEW);
        self.show(host);
    }

    #[cfg(test)]
    pub(super) fn editor_open(&self) -> bool {
        self.editor.is_some()
    }

    fn frames_now(&self) -> Frames {
        let hub = self.shared.hub();
        self.shared.frames(&hub, None, monotonic_ns())
    }

    /// (source id, name, aspect) of the running streams that have a picture, in the order they started.
    pub fn streams(&self) -> Vec<composite::Stream> {
        let mut frames = self.frames_now();
        let aspect = |frame: &Frame| frame.width as f64 / frame.height.max(1) as f64;
        let mut out: Vec<composite::Stream> = Vec::new();
        for sf in self.shared.store().stream_frames() {
            if let Some((frame, _)) = frames.remove(&sf.source_id) {
                out.push((sf.source_id, sf.name, aspect(&frame)));
            }
        }
        // The main stream's picture with no frame of its own in the store comes last, as setdefault puts it
        out.extend(frames.iter().map(|(sid, (frame, _))| (sid.clone(), sid.clone(), aspect(frame))));
        out
    }

    /// What a new arrangement is made of: the running streams, or the cameras in use while nothing streams.
    fn to_arrange(&self) -> Vec<composite::Stream> {
        let streams = self.streams();
        if !streams.is_empty() {
            return streams;
        }
        self.cameras.iter().filter(|c| c.used).map(|c| (c.id.clone(), c.name.clone(), self.canvas_aspect())).collect()
    }

    fn canvas_aspect(&self) -> f64 {
        let (w, h) = self.size();
        w as f64 / h as f64
    }

    /// The stream's width over height, from its newest frame; None while it's off.
    fn source_aspect(&self, source_id: &str) -> Option<f64> {
        self.streams().into_iter().find(|s| s.0 == source_id).map(|s| s.2)
    }

    /// The selected tile as it is drawn, at the zoom Max zoom allows.
    fn picked(&self) -> Option<Tile> {
        let e = self.editor.as_ref()?;
        self.edited().tiles.get(usize::try_from(e.selected).ok()?).map(|t| self.capped(t))
    }

    /// The tiles as they are drawn: a zoom saved above Max zoom shows at Max zoom and is kept, to come back when Max zoom goes up.
    fn shown_tiles(&self) -> Vec<Tile> {
        self.edited().tiles.iter().map(|t| self.capped(t)).collect()
    }

    fn replace_tile(&mut self, host: &mut dyn Host, index: i64, mut tile: Tile) {
        let Some(at) = usize::try_from(index).ok().filter(|i| *i < self.edited().tiles.len()) else { return };
        let old = self.edited().tiles[at].clone();
        // a locked tile takes no change but its own lock
        if old.locked && (Tile { locked: old.locked, ..tile.clone() }) != old {
            return;
        }
        // an edit that leaves the shown zoom alone leaves the saved one alone too
        if tile.zoom == self.capped(&old).zoom {
            tile.zoom = old.zoom;
        }
        if old != tile {
            let mut layout = self.edited().clone();
            layout.tiles[at] = tile;
            self.edit(host, layout);
        }
    }

    pub(super) fn select(&mut self, index: i64) {
        if let Some(e) = self.editor.as_mut() {
            e.selected = index;
        }
    }

    // ── The picture ───────────────────────────────────────────────────

    fn pointer_down(&mut self, pos: (f64, f64), right: bool) {
        let tiles = self.shown_tiles();
        let Some(e) = self.editor.as_mut() else { return };
        let (index, handle) = e.hit(&tiles, pos);
        e.selected = index;
        if index < 0 {
            return;
        }
        let saved = self.edited().tiles.get(index as usize).map_or(1.0, |t| t.zoom);
        let Some(e) = self.editor.as_mut() else { return };
        let kind = if right { DragKind::Pan } else if handle.is_empty() { DragKind::Move } else { DragKind::Resize(handle) };
        let start = (pos.0 / e.area.0, pos.1 / e.area.1);
        e.drag = Some(Drag { kind, start, pos, tile: tiles[index as usize].clone(), saved_zoom: saved });
    }

    fn pointer_move(&mut self, host: &mut dyn Host, pos: (f64, f64), mods: Mods) {
        let tiles = self.shown_tiles();
        let Some(e) = self.editor.as_mut() else { return };
        let Some(d) = &e.drag else {
            let hover = e.hit(&tiles, pos);
            e.cursor = cursor_for(hover.0, &hover.1);
            e.hover = hover;
            return;
        };
        let (kind, tile, start, from, saved) = (d.kind.clone(), d.tile.clone(), d.start, d.pos, d.saved_zoom);
        let selected = e.selected;
        let (mut dx, mut dy) = (pos.0 / e.area.0 - start.0, pos.1 / e.area.1 - start.1);
        let snapping = !mods.ctrl; // Ctrl: no snapping, as in OBS
        let (xs, ys) = composite::snap_lines(&tiles, selected);
        let (mut guides_x, mut guides_y) = (Vec::new(), Vec::new());
        let (mode, new) = match &kind {
            DragKind::Move => {
                let (mut nx, mut ny) = (tile.x + dx, tile.y + dy);
                if snapping {
                    let (sx, gx) = composite::snap(&[nx, nx + tile.w / 2.0, nx + tile.w], &xs, SNAP);
                    let (sy, gy) = composite::snap(&[ny, ny + tile.h / 2.0, ny + tile.h], &ys, SNAP);
                    (nx, ny) = (nx + sx, ny + sy);
                    guides_x.extend(gx);
                    guides_y.extend(gy);
                }
                ("move", composite::moved(&tile, nx, ny))
            }
            DragKind::Resize(handle) => {
                // OBS's keys: Alt crops the side being dragged, Shift lets the shape go, a plain drag keeps it
                let mode = if mods.alt { "crop" } else if mods.shift { "stretch" } else { "scale" };
                if snapping {
                    let ex = if handle.contains('l') { Some(tile.x + dx) } else if handle.contains('r') { Some(tile.x + tile.w + dx) } else { None };
                    let ey = if handle.contains('t') { Some(tile.y + dy) } else if handle.contains('b') { Some(tile.y + tile.h + dy) } else { None };
                    if let Some(ex) = ex {
                        dx += composite::snap(&[ex], &xs, SNAP).0;
                    }
                    if let Some(ey) = ey {
                        dy += composite::snap(&[ey], &ys, SNAP).0;
                    }
                }
                let aspect = self.source_aspect(&tile.source_id);
                let new = composite::dragged(&tile, handle, dx, dy, mode, self.canvas_aspect(), aspect);
                if snapping {
                    guides_x = xs.iter().copied().filter(|g| [new.x, new.x + new.w].iter().any(|e| (g - e).abs() < 1e-6)).collect();
                    guides_y = ys.iter().copied().filter(|g| [new.y, new.y + new.h].iter().any(|e| (g - e).abs() < 1e-6)).collect();
                }
                (mode, new)
            }
            DragKind::Pan => {
                let frames = self.frames_now();
                let frame = frames.get(&tile.source_id).map(|f| &f.0);
                let now = tiles.get(selected as usize).cloned().unwrap_or_else(|| tile.clone());
                let e = self.editor.as_ref().unwrap();
                ("pan", panned(&now, &tile, frame, e.tile_rect(&now), (pos.0 - from.0, pos.1 - from.1)))
            }
        };
        let text = match mode {
            "move" => tr("Move"),
            "scale" => tr("Scale"),
            "stretch" => tr("Stretch"),
            "crop" => tr("Crop"),
            _ => tr("Pan"),
        };
        let e = self.editor.as_mut().unwrap();
        e.mode = if snapping || mode == "pan" { text } else { tr("{mode}, no snapping").field("mode", &text) };
        e.guides = (guides_x, guides_y);
        // switching between resize modes mid-drag works from the zoom the drag began with, not from one an earlier step of it wrote
        let new = if new.zoom == tile.zoom { Tile { zoom: saved, ..new } } else { new };
        self.replace_tile(host, selected, new);
    }

    /// Another layout is up: a drag and a pick were of a tile in the one before, and so were the tiles the eye took out.
    pub(super) fn let_go_of_tile(&mut self) {
        self.pointer_up();
        self.forget_hidden();
        self.select(-1);
    }

    fn pointer_up(&mut self) {
        if let Some(e) = self.editor.as_mut() {
            e.drag = None;
            e.mode.clear();
            e.guides = (Vec::new(), Vec::new());
        }
    }

    fn wheel(&mut self, host: &mut dyn Host, pos: (f64, f64), steps: f64) {
        let tiles = self.shown_tiles();
        let Some(e) = self.editor.as_mut() else { return };
        let (index, _) = e.hit(&tiles, pos);
        if index < 0 {
            return;
        }
        e.selected = index;
        let tile = &tiles[index as usize];
        let zoom = (tile.zoom * ZOOM_STEP.powf(steps)).clamp(1.0, self.max_zoom);
        self.replace_tile(host, index, Tile { zoom, ..tile.clone() });
    }

    /// One of the Left, Top, Width and Height boxes: to `px` (canvas pixels), or by that many (step), kept on the picture.
    fn set_box(&mut self, host: &mut dyn Host, field: &str, px: f64, by: bool) {
        let Some(tile) = self.picked() else { return };
        let (cw, ch) = self.size();
        let (cw, ch) = (cw as f64, ch as f64);
        let mut new = tile.clone();
        match field {
            "x" => new.x = (if by { tile.x + px / cw } else { px / cw }).clamp(0.0, (1.0 - tile.w).max(0.0)),
            "y" => new.y = (if by { tile.y + px / ch } else { px / ch }).clamp(0.0, (1.0 - tile.h).max(0.0)),
            "w" | "h" => {
                // a stream that keeps its shape when dragged keeps it when typed, as well: the other side follows
                let ratio = (tile.w * cw) / (tile.h * ch).max(1e-9);
                let wanted = if field == "w" { if by { tile.w * cw + px } else { px } } else { (if by { tile.h * ch + px } else { px }) * ratio };
                let mut w = (wanted / cw).max(MIN_SIZE);
                if !tile.stretch {
                    // as big as the picture allows from where the box starts, in the same shape
                    let most = ((1.0 - tile.x).min((1.0 - tile.y) * ch * ratio / cw)).max(MIN_SIZE);
                    w = w.min(most);
                    new.h = (w * cw / ratio / ch).max(MIN_SIZE);
                } else if field == "h" {
                    new.h = (if by { tile.h + px / ch } else { px / ch }).clamp(MIN_SIZE, (1.0 - tile.y).max(MIN_SIZE));
                    w = tile.w;
                } else {
                    w = w.min((1.0 - tile.x).max(MIN_SIZE));
                }
                new.w = w;
            }
            _ => return,
        }
        let index = self.editor.as_ref().map_or(-1, |e| e.selected);
        self.replace_tile(host, index, new);
    }

    /// One of the crop boxes: the side ("l", "t", "r", "b") to `pct` percent of the stream, or by that many (step). "reset" shows all of it.
    fn set_crop(&mut self, host: &mut dyn Host, side: &str, pct: f64, by: bool) {
        let Some(tile) = self.picked() else { return };
        let pinned = match self.source_aspect(&tile.source_id) {
            Some(aspect) => composite::pinned(&tile, aspect, self.canvas_aspect()),
            None => tile.clone(),
        };
        let new = if side == "reset" {
            let mut t = pinned;
            for s in ["l", "t", "r", "b"] {
                t = composite::crop_side(&t, s, 0.0);
            }
            t
        } else {
            let now = match side {
                "l" => pinned.crop_l,
                "t" => pinned.crop_t,
                "r" => pinned.crop_r,
                _ => pinned.crop_b,
            };
            composite::crop_side(&pinned, side, if by { now + pct / 100.0 } else { pct / 100.0 })
        };
        let new = composite::kept_inside(new);
        let index = self.editor.as_ref().map_or(-1, |e| e.selected);
        self.replace_tile(host, index, new);
    }

    /// The picked tile and another trade places and sizes; `other` counts the tiles but the picked one.
    fn swap_picked(&mut self, host: &mut dyn Host, other: i64) {
        let picked = self.editor.as_ref().map_or(-1, |e| e.selected);
        let others: Vec<usize> = (0..self.edited().tiles.len()).filter(|i| *i as i64 != picked).collect();
        let (Some(&there), true) = (usize::try_from(other).ok().and_then(|o| others.get(o)), picked >= 0) else { return };
        if self.edited().tiles[picked as usize].locked || self.edited().tiles[there].locked {
            return;
        }
        let mut tiles = composite::swapped(&self.edited().tiles, picked as usize, there);
        // each is cut to the shape of its new box, so a wide picture isn't squeezed into a tall box
        let canvas = self.canvas_aspect();
        for i in [picked as usize, there] {
            if let Some(aspect) = self.source_aspect(&tiles[i].source_id) {
                tiles[i] = composite::refit(&tiles[i], aspect, canvas);
            }
        }
        // the picked stream is now where the other was in the layers
        self.select(there as i64);
        self.edit(host, Layout { tiles, ..self.edited().clone() });
    }

    fn nudge(&mut self, host: &mut dyn Host, key: &str, shift: bool) {
        let Some(tile) = self.picked() else { return };
        let (mx, my) = match key {
            "left" => (-1.0, 0.0),
            "right" => (1.0, 0.0),
            "up" => (0.0, -1.0),
            "down" => (0.0, 1.0),
            _ => return,
        };
        let (w, h) = self.size();
        let step = NUDGE_PX * if shift { 10.0 } else { 1.0 };
        let index = self.editor.as_ref().map_or(-1, |e| e.selected);
        self.replace_tile(host, index, composite::moved(&tile, tile.x + mx * step / w as f64, tile.y + my * step / h as f64));
    }

    fn forget_hidden(&mut self) {
        if let Some(e) = self.editor.as_mut() {
            e.forgotten.clear();
        }
    }

    fn start_from(&mut self, host: &mut dyn Host, which: i64) {
        self.forget_hidden();
        let streams = self.to_arrange();
        let aspect = self.canvas_aspect();
        let tiles = match which {
            0 => composite::side_by_side(&streams, aspect),
            1 => composite::big_and_small(&streams, aspect),
            _ => composite::grid(&streams, aspect),
        };
        self.select(-1);
        let layout = Layout { tiles, ..self.edited().clone() };
        if self.draft.is_none() && self.drafts() {
            // As a layout clicked in the list: people keep seeing the one before
            self.draft = Some(Layout { name: String::new(), ..layout.clone() });
        }
        let name = self.edited().name.clone();
        self.edit(host, Layout { name, ..layout });
    }

    // ── Saved layouts ─────────────────────────────────────────────────

    fn unused_name(&self) -> String {
        let names = self.names();
        let mut n = names.len() + 1;
        loop {
            let name = tr("Layout {n}").field("n", n.to_string());
            if !names.contains(&name) {
                return name;
            }
            n += 1;
        }
    }

    fn ask_save(&mut self) {
        let start = self.unused_name();
        if let Some(e) = self.editor.as_mut() {
            e.asking = Some((NameFor::Save, start));
            e.ask_problem.clear();
        }
    }

    fn ask_rename(&mut self) {
        let old = self.edited().name.clone();
        if self.names().contains(&old) {
            if let Some(e) = self.editor.as_mut() {
                e.asking = Some((NameFor::Rename(old.clone()), old));
                e.ask_problem.clear();
            }
        }
    }

    /// What was typed into the prompt: as it'll be saved, so a name that only matches once tidied up still asks.
    fn name_entered(&mut self, host: &mut dyn Host, typed: &str) {
        let Some((purpose, _)) = self.editor.as_mut().and_then(|e| e.asking.take()) else { return };
        let name = clean_name(typed);
        if name.is_empty() {
            return;
        }
        if matches!(&purpose, NameFor::Rename(old) if name == *old) {
            return;
        }
        if self.names().contains(&name) {
            if let Some(e) = self.editor.as_mut() {
                e.replacing = Some((purpose, name));
            }
            return;
        }
        if purpose == NameFor::Save && self.layouts.len() >= MAX_LAYOUTS && !self.names().contains(&name) {
            if let Some(e) = self.editor.as_mut() {
                e.asking = Some((purpose, name));
                e.ask_problem = tr("There's room for {n} layouts. Delete one first.").field("n", MAX_LAYOUTS);
            }
            return;
        }
        self.apply_name(host, purpose, &name);
    }

    fn apply_name(&mut self, host: &mut dyn Host, purpose: NameFor, name: &str) {
        match purpose {
            NameFor::Save => {
                self.save_layout(host, name);
            }
            NameFor::Rename(old) => self.rename_layout(host, &old, name),
        }
    }


    // ── Which streams are in it ───────────────────────────────────────

    /// Everything the Streams list shows.
    fn stream_entries(&self) -> Vec<Entry> {
        let running = self.streams();
        let known = |id: &str| self.cameras.iter().find(|c| c.id == id);
        let entry = |id: &str, saved: &str| {
            let live = running.iter().find(|r| r.0 == id);
            let camera = known(id);
            let name = live.map(|r| r.1.as_str()).or(camera.map(|c| c.name.as_str())).filter(|n| !n.is_empty()).unwrap_or(if saved.is_empty() { id } else { saved });
            Entry { id: id.into(), name: name.into(), running: live.is_some(), camera: camera.cloned() }
        };
        // the tiles of the layout first, the front one on top
        let mut entries: Vec<Entry> = self.edited().tiles.iter().rev().map(|t| entry(&t.source_id, &t.name)).collect();
        for id in self.cameras.iter().filter(|c| c.used).map(|c| &c.id).chain(running.iter().map(|r| &r.0)) {
            if !entries.iter().any(|e| e.id == *id) {
                entries.push(entry(id, ""));
            }
        }
        entries
    }

    /// The sources that could be put in, by the list's order.
    fn addable(&self) -> Vec<&CameraInfo> {
        self.cameras.iter().filter(|c| !c.used).collect()
    }

    /// The row of Add a camera that was picked: one of addable(), or a new source after them.
    fn add_camera(&mut self, host: &mut dyn Host, at: usize) {
        let Some((id, name)) = self.addable().get(at).map(|c| (c.id.clone(), c.name.clone())) else { return host.use_in_picture(None, true) };
        host.use_in_picture(Some(&id), true);
        self.put(host, &id, &name, true);
    }

    /// Host::use_in_picture's new source is there.
    fn camera_added(&mut self, host: &mut dyn Host, id: &str) {
        self.cameras = host.cameras();
        if !self.edited().tiles.iter().any(|t| t.source_id == id) {
            let name = self.name_of(id);
            self.put(host, id, &name, true);
        }
    }

    fn put(&mut self, host: &mut dyn Host, source_id: &str, name: &str, on: bool) {
        let at = self.edited().tiles.iter().position(|t| t.source_id == source_id);
        let mut tiles: Vec<Tile> = self.edited().tiles.iter().filter(|t| t.source_id != source_id).cloned().collect();
        let mut picked = tiles.len() as i64 - 1;
        if !on {
            // the eye off: the stream leaves the picture, and its tile is remembered for as long as the window is open
            let taken = at.map(|i| (i, self.edited().tiles[i].clone()));
            if let (Some(taken), Some(e)) = (taken, self.editor.as_mut()) {
                e.forgotten.retain(|(_, t)| t.source_id != source_id);
                e.forgotten.push(taken);
            }
        } else if tiles.len() < MAX_TILES {
            let back = self.editor.as_mut().and_then(|e| e.forgotten.iter().position(|(_, t)| t.source_id == source_id).map(|p| e.forgotten.remove(p)));
            if let Some((layer, tile)) = back {
                let layer = layer.min(tiles.len());
                tiles.insert(layer, tile);
                picked = layer as i64;
            } else {
                let aspect = self.source_aspect(source_id).unwrap_or_else(|| self.canvas_aspect());
                let b = composite::fit_box(aspect, (0.3, 0.3, 0.4, 0.4), self.canvas_aspect());
                tiles.push(Tile { radius: 16, ..Tile::boxed(source_id, name, b.0, b.1, b.2, b.3) });
                picked = tiles.len() as i64 - 1;
            }
        }
        self.select(if on { picked } else { -1 });
        self.edit(host, Layout { tiles, ..self.edited().clone() });
    }

    // ── The picked stream ─────────────────────────────────────────────

    fn edit_picked(&mut self, host: &mut dyn Host, change: impl FnOnce(&mut Tile)) {
        let Some(mut tile) = self.picked() else { return };
        change(&mut tile);
        let index = self.editor.as_ref().map_or(-1, |e| e.selected);
        self.replace_tile(host, index, tile);
    }

    fn fit_shape(&mut self, host: &mut dyn Host) {
        let Some(tile) = self.picked() else { return };
        let Some(aspect) = self.source_aspect(&tile.source_id) else { return };
        let fitted = composite::fitted(&tile, aspect, self.canvas_aspect());
        self.edit_picked(host, |t| *t = fitted);
    }

    /// The stream on row `from` of the Streams list (the front layer first) dragged to row `to`.
    fn move_layer(&mut self, host: &mut dyn Host, from: usize, to: usize) {
        let n = self.edited().tiles.len();
        if from >= n || to >= n || from == to {
            return;
        }
        let (index, step) = ((n - 1 - from) as i64, from as i64 - to as i64);
        let picked = self.editor.as_ref().map_or(-1, |e| e.selected);
        let tiles = composite::raised(&self.edited().tiles, index, step);
        // whoever was picked stays picked, wherever its layer went
        let id = usize::try_from(picked).ok().and_then(|i| self.edited().tiles.get(i)).map(|t| t.source_id.clone());
        let now = id.and_then(|id| tiles.iter().position(|t| t.source_id == id)).map_or(-1, |i| i as i64);
        self.select(now);
        self.edit(host, Layout { tiles, ..self.edited().clone() });
    }

    fn restack(&mut self, host: &mut dyn Host, step: i64) {
        let index = self.editor.as_ref().map_or(-1, |e| e.selected);
        let tiles = composite::raised(&self.edited().tiles, index, step);
        let to = (index + step).max(0).min(tiles.len() as i64 - 1);
        self.select(to);
        self.edit(host, Layout { tiles, ..self.edited().clone() });
    }

    // ── Background ────────────────────────────────────────────────────

    fn ask_picture(&mut self, host: &mut dyn Host) {
        let dialog = FileDialog { kind: FileDialogKind::Open, title: tr("Background picture"), start: String::new(), filters: vec![tr(PICTURES)] };
        let asked = host.pick_file(&dialog).map(|request| (request, self.edited().name.clone()));
        if let Some(e) = self.editor.as_mut() {
            e.picture_asked = asked;
        }
    }

    /// A file picked for the background; true when it was the editor that asked.
    pub(super) fn editor_picked(&mut self, host: &mut dyn Host, request: RequestId, ok: bool, data: &Value) -> bool {
        let Some((_, layout)) = self.editor.as_mut().and_then(|e| e.picture_asked.take_if(|(id, _)| *id == request)) else { return false };
        // Another layout came up meanwhile, which nobody picked it for
        let same = self.edited().name == layout;
        if let (true, Some(path)) = (ok && same, data.get("path").and_then(Value::as_str)) {
            let picture = path.to_string();
            self.edit(host, Layout { picture, ..self.edited().clone() });
        }
        true
    }

    fn colour_changed(&mut self, host: &mut dyn Host, channel: usize, value: u8) {
        let target = self.editor.as_ref().map_or("", |e| e.colour);
        let current = if target == "border" { self.picked().map(|t| t.border_colour.clone()) } else { Some(self.edited().background.clone()) };
        let Some(mut rgb) = current.map(|c| hex_channels(&c)) else { return };
        rgb[channel.min(2)] = value;
        let colour = format!("#{:02x}{:02x}{:02x}", rgb[0], rgb[1], rgb[2]);
        if target == "border" {
            self.edit_picked(host, |t| t.border_colour = colour);
        } else if target == "background" {
            self.edit(host, Layout { background: colour, ..self.edited().clone() });
        }
    }

    // ── The window ────────────────────────────────────────────────────

    /// Everything the window shows, as it is now (a preset or a shortcut may have changed the picture).
    pub(super) fn editor_props(&self) -> Value {
        let Some(e) = &self.editor else { return json!({}) };
        let layout = &Layout { tiles: self.shown_tiles(), ..self.edited().clone() };
        let names = self.names();
        let (saved, matched) = (names.contains(&self.edited().name), !self.saved_as(self.edited()).is_empty());
        let (thumb_w, thumb_h) = self.thumbs.borrow().size(self.size());
        let layouts: Vec<Value> = self.layouts.iter().enumerate().map(|(i, l)| {
            let picked = l.name == self.edited().name;
            json!({"name": l.name, "picked": picked, "changed": picked && !matched, "on-now": self.on && self.target.is_some() && l.name == self.layout.name, "thumb-y": i as u32 * thumb_h})
        }).collect();
        let streams = self.streams();
        let live: Vec<&str> = streams.iter().map(|s| s.0.as_str()).collect();
        // A running stream's name as it is now, else the one it had when it was put in
        let name_of = |t: &Tile| streams.iter().find(|s| s.0 == t.source_id).map(|s| &s.1).or(Some(&t.name)).filter(|n| !n.is_empty()).unwrap_or(&t.source_id).clone();
        let tiles: Vec<Value> = layout.tiles.iter().enumerate().map(|(i, t)| {
            let label = name_of(t);
            let cut = shortened(&label);
            json!({"x": t.x, "y": t.y, "w": t.w, "h": t.h, "missing": !live.contains(&t.source_id.as_str()), "name": label,
                   "gone": tr("{name} isn't streaming").field("name", &cut), "cut": cut != label,
                   "hover": e.hover.0 == i as i64 && e.selected != i as i64 && e.drag.is_none()})
        }).collect();
        let picked = self.picked();
        let picked = picked.as_ref();
        let handles: Vec<Value> = picked.map(|t| HANDLES.iter().map(|(name, across, down)| {
            let dragged = e.drag.as_ref().is_some_and(|d| d.kind == DragKind::Resize(name.to_string()));
            json!({"x": t.x + across * t.w, "y": t.y + down * t.h, "corner": name.len() == 2, "wide": *name == "t" || *name == "b",
                   "hot": dragged || (e.hover.0 == e.selected && e.hover.1 == *name)})
        }).collect()).unwrap_or_default();
        let rows: Vec<Value> = self.stream_entries().into_iter().map(|e| {
            let at = layout.tiles.iter().position(|t| t.source_id == e.id);
            let mut row = e.row();
            row["on"] = json!(at.is_some());
            row["locked"] = json!(at.is_some_and(|i| layout.tiles[i].locked));
            row["picked"] = json!(at.is_some_and(|i| Some(i) == usize::try_from(self.editor.as_ref().map_or(-1, |e| e.selected)).ok()));
            row
        }).collect();
        let addable = self.addable();
        let picture_name = if layout.picture.is_empty() {
            tr("None")
        } else {
            std::path::Path::new(&layout.picture).file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned())
        };
        let colour_now = match e.colour {
            "border" => picked.map_or_else(|| "#000000".to_string(), |t| t.border_colour.clone()),
            _ => layout.background.clone(),
        };
        let index = e.selected;
        let (w, h) = self.size();
        let mut props = json!({
            "canvas-width": w,
            "canvas-height": h,
            "layouts": layouts,
            "saved": saved,
            "changed": saved && !matched,
            "starts-enabled": !self.to_arrange().is_empty(),
            "tiles": tiles,
            "selected": index,
            "selected-tile": picked.map_or_else(|| json!({"x": 0.0, "y": 0.0, "w": 0.0, "h": 0.0, "missing": false, "name": "", "gone": "", "cut": false, "hover": false}), |t| json!({
                "x": t.x, "y": t.y, "w": t.w, "h": t.h, "missing": false, "gone": "", "cut": false, "hover": false,
                "name": name_of(t)})),
            "handles": handles,
            "guide-xs": e.guides.0,
            "guide-ys": e.guides.1,
            "mode": e.mode,
            "cursor": e.cursor,
        });
        let side = json!({
            "streams": rows,
            "tile-shown": picked.is_some(),
            "zoom": picked.map_or(100.0, |t| (t.zoom * 100.0).round()),
            "zoom-max": self.max_zoom * 100.0,
            "zoom-text": picked.map_or_else(String::new, |t| format!("{} %", (t.zoom * 100.0).round())),
            "border": picked.map_or(0, |t| t.border),
            "border-max": MAX_BORDER,
            "border-text": picked.map_or_else(String::new, |t| format!("{} px", t.border)),
            "border-colour": picked.map_or_else(|| "#000000".to_string(), |t| t.border_colour.clone()),
            "border-swatch": picked.map_or_else(|| "#000000".to_string(), |t| t.border_colour.clone()),
            "radius": picked.map_or(0, |t| t.radius),
            "radius-max": MAX_RADIUS,
            "radius-text": picked.map_or_else(String::new, |t| format!("{} px", t.radius)),
            "fit-enabled": picked.is_some_and(|t| live.contains(&t.source_id.as_str())),
            "pos-x-text": picked.map_or_else(String::new, |t| format!("{}", (t.x * w as f64).round() as i64)),
            "pos-y-text": picked.map_or_else(String::new, |t| format!("{}", (t.y * h as f64).round() as i64)),
            "size-w-text": picked.map_or_else(String::new, |t| format!("{}", (t.w * w as f64).round() as i64)),
            "crop-l-text": picked.map_or_else(String::new, |t| format!("{} %", (t.crop_l * 100.0).round() as i64)),
            "crop-t-text": picked.map_or_else(String::new, |t| format!("{} %", (t.crop_t * 100.0).round() as i64)),
            "crop-r-text": picked.map_or_else(String::new, |t| format!("{} %", (t.crop_r * 100.0).round() as i64)),
            "crop-b-text": picked.map_or_else(String::new, |t| format!("{} %", (t.crop_b * 100.0).round() as i64)),
            "crop-any": picked.is_some_and(|t| t.crop_l + t.crop_t + t.crop_r + t.crop_b > 0.0),
            "size-h-text": picked.map_or_else(String::new, |t| format!("{}", (t.h * h as f64).round() as i64)),
            "swap-items": layout.tiles.iter().enumerate().filter(|(i, _)| *i as i64 != index).map(|(_, t)| name_of(t)).collect::<Vec<_>>(),
            "tile-locked": picked.is_some_and(|t| t.locked),
            "layer-count": layout.tiles.len(),
            "swap-enabled": picked.is_some() && layout.tiles.len() >= 2,
            "back-enabled": index > 0,
            "front-enabled": index >= 0 && index < layout.tiles.len() as i64 - 1,
            "background-code": layout.background,
            "background-swatch": layout.background,
            "picture-name": picture_name,
            "has-picture": !layout.picture.is_empty(),
            "colour-target": e.colour,
            "channels": hex_channels(&colour_now),
            "asking-name": e.asking.is_some(),
            "ask-title": match e.asking.as_ref().map(|a| &a.0) { Some(NameFor::Rename(_)) => tr("Rename layout"), _ => tr("Save layout") },
            "ask-start": e.asking.as_ref().map_or("", |a| a.1.as_str()),
            "confirming": e.replacing.is_some(),
            "confirm-text": e.replacing.as_ref().map_or_else(String::new, |r| tr("There's already a layout called \"{name}\". Replace it?").field("name", &r.1)),
        });
        if let (Value::Object(all), Value::Object(side)) = (&mut props, side) {
            all.extend(side);
            // outside the json! above, which is at its recursion limit
            if let Value::Object(switching) = self.switching_props() {
                all.extend(switching);
            }
            all.insert("tile-cut-out".into(), json!(picked.is_some_and(|t| t.cut_out)));
            all.insert("cut-out-text".into(), json!(self.cut_out_note.as_deref().unwrap_or_default()));
            let lost = self.lost.last();
            let (lost_name, deleted) = lost.map_or(("", false), |l| (l.layout.name.as_str(), l.from.is_some()));
            // Changes are right under the layout they were made in
            let lost_at = lost.and_then(|l| l.from.or_else(|| names.iter().position(|n| n == lost_name).map(|at| at + 1))).unwrap_or(names.len());
            all.insert("thumb-w".into(), json!(thumb_w));
            all.insert("thumb-h".into(), json!(thumb_h));
            all.insert("lost-shown".into(), json!(lost.is_some()));
            all.insert("lost-deleted".into(), json!(deleted));
            all.insert("lost-name".into(), json!(lost_name));
            all.insert("lost-at".into(), json!(lost_at));
            all.insert("add-items".into(), json!(addable.iter().map(|c| c.name.clone()).chain([tr("Add a source")]).collect::<Vec<_>>()));
            all.insert("add-icons".into(), json!(addable.iter().map(|c| c.look.icon.as_str()).chain(["plus"]).collect::<Vec<_>>()));
            all.insert("add-systems".into(), json!(addable.iter().map(|c| c.look.system.as_str()).chain([""]).collect::<Vec<_>>()));
            all.insert("add-colours".into(), json!(addable.iter().map(|c| c.look.colour.as_str()).chain([""]).collect::<Vec<_>>()));
            all.insert("add-enabled".into(), json!(self.cameras.iter().filter(|c| c.used).count() < MAX_TILES));
            all.insert("picked-name".into(), json!(self.edited().name));
            all.insert("ask-problem".into(), json!(e.ask_problem));
            all.insert("picture-problem".into(), json!(if e.compositor.picture_missing() { tr("Can't open that picture") } else { String::new() }));
        }
        props
    }

    pub(super) fn show_editor(&self, host: &mut dyn Host) {
        if self.editor.is_some() {
            if let Some(sheet) = self.thumbs.borrow_mut().sheet(&self.layouts, self.size(), &self.reader) {
                host.set_ui_image(WINDOW, "thumbs", &sheet);
            }
            host.set_ui_props(WINDOW, &self.editor_props());
        }
    }

    /// A callback of the editor's window.
    pub(super) fn editor_ui(&mut self, host: &mut dyn Host, event: &UiEvent) {
        let number = |i: usize| event.args.get(i).and_then(Value::as_f64).unwrap_or(0.0);
        let flag = |i: usize| event.args.get(i).and_then(Value::as_bool).unwrap_or(false);
        let text = |i: usize| event.args.get(i).and_then(Value::as_str).unwrap_or_default();
        match event.callback.as_str() {
            "shown" => return self.open_editor(host),
            "closed" => return self.close_editor(host),
            "picked" => return self.picked_for_camera(host),
            "put-on" => return self.put_on(host),
            "take-off" => return self.set_on(host, false),
            "layout-picked" => {
                self.pick(host, text(0));
                return;
            }
            "camera-added" => return self.camera_added(host, text(0)),
            // kind, x, y, width, height, right button, ctrl, shift, alt
            "pointer" => {
                if let Some(e) = self.editor.as_mut() {
                    e.area = (number(3).max(1.0), number(4).max(1.0));
                }
                let pos = (number(1), number(2));
                match text(0) {
                    "down" => self.pointer_down(pos, flag(5)),
                    "move" => self.pointer_move(host, pos, Mods { ctrl: flag(6), shift: flag(7), alt: flag(8) }),
                    "up" => self.pointer_up(),
                    _ => {
                        if let Some(e) = self.editor.as_mut() {
                            e.hover = (-1, String::new());
                            e.cursor = "";
                        }
                    }
                }
            }
            "wheel" => {
                if let Some(e) = self.editor.as_mut() {
                    e.area = (number(2).max(1.0), number(3).max(1.0));
                }
                self.wheel(host, (number(0), number(1)), number(4) / 120.0);
            }
            "key" => self.nudge(host, text(0), flag(1)),
            "box-committed" => {
                if let Some(px) = text(1).trim().trim_end_matches("px").trim().replace(',', ".").parse::<f64>().ok().filter(|v| v.is_finite()) {
                    self.set_box(host, text(0), px, false);
                }
            }
            "box-step" => self.set_box(host, text(0), number(1), true),
            "crop-committed" => {
                if let Some(pct) = text(1).trim().trim_end_matches('%').trim().replace(',', ".").parse::<f64>().ok().filter(|v| v.is_finite()) {
                    self.set_crop(host, text(0), pct, false);
                }
            }
            "crop-step" => self.set_crop(host, text(0), number(1), true),
            "crop-reset" => self.set_crop(host, "reset", 0.0, false),
            "swap-picked" => self.swap_picked(host, number(0) as i64),
            "stream-picked" | "stream-locked" => {
                let Some(sid) = self.stream_entries().get(number(0) as usize).map(|e| e.id.clone()) else { return };
                let Some(at) = self.edited().tiles.iter().position(|t| t.source_id == sid) else { return };
                if event.callback == "stream-picked" {
                    self.select(at as i64);
                } else {
                    self.replace_tile(host, at as i64, Tile { locked: flag(1), ..self.edited().tiles[at].clone() });
                }
            }
            "stream-moved" => self.move_layer(host, number(0) as usize, number(1) as usize),
            "start-from" => self.start_from(host, number(0) as i64),
            "layout-clicked" => {
                if let Some(name) = self.names().get(number(0) as usize).cloned() {
                    self.open_layout(host, &name);
                }
            }
            "layout-moved" => self.move_layout(host, number(0) as usize, number(1) as usize),
            "thumb-room" => self.thumbs.borrow_mut().set_room(number(0), number(1)),
            "save-clicked" => self.ask_save(),
            "update-clicked" => {
                let name = self.edited().name.clone();
                if self.names().contains(&name) {
                    self.save_layout(host, &name);
                }
            }
            "rename-clicked" => self.ask_rename(),
            "copy-clicked" => {
                let name = self.edited().name.clone();
                self.copy_layout(host, &name);
            }
            "delete-clicked" => {
                let name = self.edited().name.clone();
                self.delete_layout(host, &name);
            }
            "undo-clicked" => self.bring_back(host),
            "director-toggled" => return self.set_director(host, flag(0)),
            "pick-shows-toggled" => {
                self.pick_shows = flag(0);
                host.schedule_save();
            }
            "transition-picked" => {
                if let Some(kind) = TransitionKind::ALL.get(number(0) as usize) {
                    self.transition.kind = *kind;
                    host.schedule_save();
                }
            }
            "ease-picked" => {
                if let Some(ease) = Ease::ALL.get(number(0) as usize) {
                    self.transition.ease = *ease;
                    host.schedule_save();
                }
            }
            "transition-length-moved" => {
                self.transition.ms = (number(0).round() as i64).clamp(i64::from(crate::transition::MIN_MS), i64::from(crate::transition::MAX_MS)) as u32;
                host.schedule_save();
            }
            "add-camera" => self.add_camera(host, number(0) as usize),
            "take-out" => {
                if let Some(id) = self.stream_entries().get(number(0) as usize).map(|e| e.id.clone()) {
                    host.use_in_picture(Some(&id), false);
                }
            }
            "name-entered" => self.name_entered(host, text(0)),
            "name-cancelled" => {
                if let Some(e) = self.editor.as_mut() {
                    e.asking = None;
                }
            }
            "replace-answered" => {
                let replacing = self.editor.as_mut().and_then(|e| e.replacing.take());
                if let (Some((purpose, name)), true) = (replacing, flag(0)) {
                    self.apply_name(host, purpose, &name);
                }
            }
            "stream-toggled" => {
                if let Some((id, name)) = self.stream_entries().get(number(0) as usize).map(|e| (e.id.clone(), e.name.clone())) {
                    self.put(host, &id, &name, flag(1));
                }
            }
            "zoom-moved" => {
                let zoom = (number(0) / 100.0).min(self.max_zoom);
                self.edit_picked(host, |t| t.zoom = zoom);
            }
            "border-moved" => {
                let border = number(0).round() as i64;
                self.edit_picked(host, |t| t.border = border);
            }
            "radius-moved" => {
                let radius = number(0).round() as i64;
                self.edit_picked(host, |t| t.radius = radius);
            }
            "cut-out-toggled" => {
                let cut_out = flag(0);
                self.edit_picked(host, |t| t.cut_out = cut_out);
            }
            "fit-clicked" => self.fit_shape(host),
            "restack" => self.restack(host, number(0) as i64),
            "colour-clicked" => {
                let target = if text(0) == "border" { "border" } else { "background" };
                if let Some(e) = self.editor.as_mut() {
                    e.colour = if e.colour == target { "" } else { target };
                }
            }
            "channel-moved" => self.colour_changed(host, number(0) as usize, number(1).round().clamp(0.0, 255.0) as u8),
            "picture-clicked" => self.ask_picture(host),
            "no-picture" => self.edit(host, Layout { picture: String::new(), ..self.edited().clone() }),
            _ => return,
        }
        if self.editor.as_ref().is_some_and(|e| usize::try_from(e.selected).is_ok_and(|i| i >= self.edited().tiles.len())) {
            self.select(-1);
        }
        self.show_editor(host);
    }

    /// The editor's picture stands still while the window is away.
    pub(super) fn editor_seen(&mut self, host: &mut dyn Host, seen: bool) {
        self.window_hidden = !seen;
        if seen && self.editor.is_some() {
            host.schedule(PREVIEW_MS, T_PREVIEW);
        }
    }

    /// The live picture, about 15 times a second while the window is open.
    pub(super) fn editor_timer(&mut self, host: &mut dyn Host) {
        if self.editor.is_none() || self.window_hidden {
            return;
        }
        if self.thumbs.borrow_mut().take_drawn() {
            self.show_editor(host);
        }
        let frames = self.frames_now();
        let (full_w, full_h) = self.size();
        let layout = self.as_drawn(self.edited());
        let Some(e) = self.editor.as_mut() else { return };
        let width = (e.area.0.round() as u32).clamp(16, PREVIEW_MAX_W);
        let height = (((width as f64) * full_h as f64 / full_w as f64).round() as u32).max(9);
        let size = (width, height);
        if e.prepared.as_ref().is_none_or(|p| p.0 != layout || p.1 != size) {
            let before = e.compositor.picture_missing();
            e.compositor.prepare(&layout, size);
            e.prepared = Some((layout, size));
            if e.compositor.picture_missing() != before {
                self.show_editor(host);
            }
        }
        let Some(e) = self.editor.as_mut() else { return };
        let drawn: Vec<String> = frames.keys().cloned().collect();
        if e.drawn != drawn {
            // A tile says when its stream has no picture, which nothing but the picture tells
            e.drawn = drawn;
            self.show_editor(host);
        }
        let Some(e) = self.editor.as_mut() else { return };
        if let Some(picture) = e.compositor.render(&frames, PixelFormat::Rgba) {
            host.set_ui_image(WINDOW, "picture", &picture);
        }
        host.schedule(PREVIEW_MS, T_PREVIEW);
    }

    pub(super) const EDITOR_TIMER: &'static str = T_PREVIEW;
}
