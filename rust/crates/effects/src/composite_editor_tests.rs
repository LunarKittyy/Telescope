//! The Composite plugin's editor tests. The editor reports the pointer in px of a picture this big.

use super::*;
use crate::composite::{DEFAULT_MAX_ZOOM, MAX_NAME};

const AREA: (f64, f64) = (800.0, 450.0);

fn open() -> Rig {
    let mut r = rig();
    r.two_streams(0.0);
    r.plugin.shared.hub().main_frame = Some((solid([255, 0, 0], (90, 160)).into(), monotonic_ns() + 3600 * SECOND));
    r.ui("shown", json!([]));
    r
}

impl Rig {
    fn ui(&mut self, callback: &str, args: Value) {
        let args = args.as_array().cloned().unwrap_or_default();
        self.plugin.on_ui(&mut self.host, &UiEvent { ui: "editor".into(), callback: callback.into(), args });
    }

    fn pointer(&mut self, kind: &str, at: (f64, f64), right: bool, mods: (bool, bool, bool)) {
        self.ui("pointer", json!([kind, at.0 * AREA.0, at.1 * AREA.1, AREA.0, AREA.1, right, mods.0, mods.1, mods.2]));
    }

    /// Press at start, move to end with (ctrl, shift, alt) held, let go.
    fn drag(&mut self, start: (f64, f64), end: (f64, f64), mods: (bool, bool, bool)) {
        self.pointer("down", start, false, (false, false, false));
        self.pointer("move", end, false, mods);
        self.pointer("up", end, false, (false, false, false));
    }

    fn picture(&mut self, tiles: Vec<Tile>) {
        self.plugin.set_layout(&mut self.host, Layout::of(tiles));
    }

    fn tile(&self, i: usize) -> Tile {
        self.plugin.edited().tiles[i].clone()
    }

    fn props(&self) -> Value {
        self.plugin.editor_props()
    }

    fn sources(&self) -> Vec<String> {
        self.plugin.edited().tiles.iter().map(|t| t.source_id.clone()).collect()
    }

    /// A name in the prompt the button opened.
    fn name(&mut self, button: &str, typed: &str) {
        self.ui(button, json!([]));
        assert_eq!(self.props()["asking-name"], json!(true));
        self.ui("name-entered", json!([typed]));
    }
}

fn near(a: f64, b: f64, by: f64) -> bool {
    (a - b).abs() <= by
}

const NO_KEYS: (bool, bool, bool) = (false, false, false);
const CTRL: (bool, bool, bool) = (true, false, false);
const SHIFT: (bool, bool, bool) = (false, true, false);
const ALT: (bool, bool, bool) = (false, false, true);

#[test]
fn a_closed_editor_is_freed() {
    let mut r = open();
    assert!(r.plugin.editor_open());
    r.ui("closed", json!([]));
    assert!(!r.plugin.editor_open());
}

#[test]
fn a_tile_stops_saying_its_stream_is_gone_once_a_picture_comes() {
    let mut r = open();
    let of_a = r.plugin.shared.hub().main_frame.take();
    r.ui("shown", json!([]));
    assert_eq!(r.props()["tiles"][0]["missing"], true, "its own picture hasn't been through yet");
    r.plugin.editor_timer(&mut r.host);
    r.plugin.shared.hub().main_frame = of_a;
    let before = r.host.calls.len();
    r.plugin.editor_timer(&mut r.host);
    assert!(r.host.calls[before..].iter().any(|c| c.starts_with("set_ui_props editor") && c.contains(r#""missing":false,"name":"Phone A""#)), "{:?}", &r.host.calls[before..]);
}

#[test]
fn the_card_only_opens_the_place_where_the_picture_is_made() {
    let mut r = rig();
    r.plugin.on_ui(&mut r.host, &UiEvent { ui: "card".into(), callback: "edit-clicked".into(), args: vec![] });
    assert!(r.host.calls.iter().any(|c| c == "open_picture"));
    assert!(!r.plugin.editor_open(), "the window says when it's up");
}

/// Two saved layouts, "One" on Telescope, with the editor open.
fn with_two() -> Rig {
    let mut r = open();
    r.picture(vec![Tile::boxed("a", "", 0.0, 0.0, 1.0, 1.0), Tile::boxed("b", "", 0.6, 0.6, 0.3, 0.3)]);
    r.plugin.save_layout(&mut r.host, "Two");
    r.picture(vec![Tile::boxed("a", "", 0.0, 0.0, 0.5, 1.0), Tile::boxed("b", "", 0.5, 0.0, 0.5, 1.0)]);
    r.plugin.save_layout(&mut r.host, "One");
    r.plugin.move_layout(&mut r.host, 1, 0);
    r
}

fn rows(r: &Rig) -> Vec<(String, bool, bool)> {
    r.props()["layouts"].as_array().unwrap().iter().map(|l| (l["name"].as_str().unwrap().into(), l["picked"] == true, l["on-now"] == true)).collect()
}

fn unseen(r: &Rig) -> bool {
    r.host.picture.as_ref().unwrap().unseen
}

#[test]
fn a_layout_clicked_in_the_editor_only_opens_until_it_is_put_on() {
    let mut r = with_two();
    assert!(!unseen(&r));
    r.ui("layout-clicked", json!([1]));
    assert_eq!(rows(&r), [("One".into(), false, true), ("Two".into(), true, false)]);
    assert!(unseen(&r) && r.plugin.layout().name == "One");
    // Changes to it stay in here too, and are kept when the editor is shut
    r.plugin.select(1);
    r.ui("radius-moved", json!([30.0]));
    assert_eq!((r.tile(1).radius, r.plugin.layout().tiles[1].radius), (30, 0));
    r.ui("closed", json!([]));
    let saved = r.plugin.get_config();
    assert_eq!(saved["draft"]["tiles"][1]["radius"], 30);
    let mut later = rig();
    later.plugin.set_config(&saved).unwrap();
    assert_eq!((later.plugin.edited().tiles[1].radius, later.plugin.layout().name.as_str()), (30, "One"));
    r.ui("shown", json!([]));
    r.ui("put-on", json!([]));
    assert_eq!((r.plugin.layout().name.as_str(), r.plugin.layout().tiles[1].radius), ("Two", 30));
    assert!(!unseen(&r) && r.plugin.get_config().get("draft").is_none());
}

#[test]
fn the_layout_that_goes_out_is_edited_as_it_is() {
    let mut r = with_two();
    r.plugin.select(1);
    r.ui("radius-moved", json!([30.0]));
    assert_eq!(r.plugin.layout().tiles[1].radius, 30, "people see it at once");
    r.ui("layout-clicked", json!([1]));
    r.ui("layout-clicked", json!([0]));
    assert!(!unseen(&r) && r.tile(1).radius == 30, "back on it as it was left");
    assert_eq!(r.props()["layouts"][0]["changed"], true);
    r.ui("layout-clicked", json!([0]));
    assert_eq!((r.tile(1).radius, r.props()["changed"].clone()), (0, json!(false)), "clicked again it's the saved one");
}

#[test]
fn a_clicked_layout_goes_out_right_away_when_the_setting_says_so() {
    let mut r = with_two();
    r.ui("pick-shows-toggled", json!([true]));
    r.ui("layout-clicked", json!([1]));
    assert_eq!((r.plugin.layout().name.as_str(), unseen(&r)), ("Two", false));
    assert_eq!(r.plugin.get_config()["pick_shows"], true);
    assert!(r.plugin.preset_config().get("pick_shows").is_none(), "a preset leaves it alone");
}

#[test]
fn shortcuts_and_the_main_window_switch_right_away_and_leave_the_editor_alone() {
    let mut r = with_two();
    r.ui("start-from", json!([2]));
    let draft = r.plugin.edited().clone();
    r.plugin.run_action(&mut r.host, "composite.layout", &json!({"op": "set", "option": "Two"}));
    assert_eq!(r.plugin.layout().name, "Two");
    r.ui("layout-picked", json!(["One"]));
    assert_eq!(r.plugin.layout().name, "One");
    assert_eq!(*r.plugin.edited(), draft);
}

#[test]
fn while_the_picture_is_off_nobody_sees_any_of_it() {
    let mut r = with_two();
    r.ui("take-off", json!([]));
    assert!(unseen(&r) && !r.host.picture.as_ref().unwrap().on);
    r.ui("layout-clicked", json!([1]));
    assert_eq!(rows(&r), [("One".into(), false, false), ("Two".into(), true, false)]);
    r.ui("put-on", json!([]));
    assert!(r.host.picture.as_ref().unwrap().on && r.plugin.layout().name == "Two");
}

#[test]
fn a_deleted_layout_comes_back_where_it_was() {
    let mut r = with_two();
    r.ui("delete-clicked", json!([]));
    assert_eq!((r.plugin.names(), r.props()["lost-name"].clone(), r.props()["lost-at"].clone()), (vec!["Two".to_string()], json!("One"), json!(0)));
    r.ui("undo-clicked", json!([]));
    assert_eq!((r.plugin.names(), r.props()["lost-shown"].clone()), (vec!["One".to_string(), "Two".to_string()], json!(false)));
    // Its name taken again meanwhile, there's nothing to bring back
    r.ui("delete-clicked", json!([]));
    r.plugin.save_layout(&mut r.host, "One");
    assert_eq!(r.props()["lost-shown"], false);
}

#[test]
fn a_copy_goes_under_its_original_and_is_the_one_edited() {
    let mut r = with_two();
    r.ui("copy-clicked", json!([]));
    assert_eq!(r.plugin.names(), ["One", "One 2", "Two"]);
    assert_eq!(r.plugin.edited().name, "One 2");
    r.ui("layout-moved", json!([1, 2]));
    assert_eq!(r.plugin.names(), ["One", "Two", "One 2"]);
}

fn camera(id: &str, place: &str, used: bool) -> CameraInfo {
    CameraInfo { placed: !place.is_empty(), id: id.into(), name: format!("Camera {id}"), look: telescope_core::joined::SourceLook { icon: "phone".into(), system: "android".into(), ..Default::default() }, place: place.into(), used, running: used, there: true, needed: false }
}

#[test]
fn a_camera_is_added_taken_out_and_started_for_the_layout_that_needs_it() {
    let mut r = with_two();
    r.host.all_cameras = vec![camera("a", "", true), camera("b", "Telescope #2", true), camera("c", "", false)];
    r.plugin.on_event(&mut r.host, &Event::Custom { name: CAMERAS_CHANGED.into(), data: Value::Null });
    let props = r.props();
    let words: Vec<&str> = props["streams"].as_array().unwrap().iter().map(|s| s["word"].as_str().unwrap()).collect();
    assert_eq!(words, ["Telescope #2", "Only here"]);
    assert_eq!(props["add-items"], json!(["Camera c", "Add a source"]));
    r.ui("add-camera", json!([0]));
    assert!(r.host.calls.iter().any(|c| c == "use_in_picture c true"));
    assert_eq!(r.sources(), ["a", "b", "c"]);
    r.ui("add-camera", json!([1]));
    assert!(r.host.calls.iter().any(|c| c == "use_in_picture a new source true"));
    // The eye off, a camera that is only here can leave
    r.ui("stream-toggled", json!([2, false]));
    r.ui("take-out", json!([2]));
    assert!(r.host.calls.iter().any(|c| c == "use_in_picture a false"), "{:?}", r.host.calls);
    // A layout with a camera nobody uses starts it when it's put on
    r.host.calls.clear();
    r.ui("put-on", json!([]));
    assert!(r.host.calls.iter().any(|c| c == "use_in_picture c true"));
}

#[test]
fn the_first_time_it_starts_from_the_camera_on_telescope() {
    let mut r = rig();
    r.two_streams(0.0);
    r.plugin.set_layout(&mut r.host, Layout::default());
    r.ui("take-off", json!([]));
    r.ui("shown", json!([]));
    r.ui("picked", json!([]));
    assert_eq!(r.sources(), ["a"]);
    let now = r.host.picture.clone().unwrap();
    assert!(!now.on && !now.can_show, "one camera isn't a picture of several");
}

#[test]
fn dragging_a_stream_moves_it_and_snaps_to_the_middle() {
    let mut r = open();
    r.picture(vec![Tile::boxed("a", "", 0.0, 0.0, 1.0, 1.0), Tile::boxed("b", "", 0.1, 0.1, 0.3, 0.3)]);
    r.pointer("down", (0.2, 0.2), false, NO_KEYS);
    assert_eq!(r.props()["selected"], json!(1));
    r.pointer("move", (0.448, 0.2), false, NO_KEYS); // its centre ends up just short of the middle
    assert_eq!(r.props()["guide-xs"], json!([0.5]));
    r.pointer("up", (0.448, 0.2), false, NO_KEYS);
    let tile = r.tile(1);
    assert!(near(tile.x + tile.w / 2.0, 0.5, 1e-9));
    assert_eq!(r.props()["guide-xs"], json!([]));
}

#[test]
fn a_layout_picked_with_a_key_in_the_middle_of_a_drag_stays_whole() {
    let mut r = open();
    r.picture(vec![Tile::boxed("b", "", 0.0, 0.0, 0.5, 1.0), Tile::boxed("a", "", 0.5, 0.0, 0.5, 1.0)]);
    r.plugin.save_layout(&mut r.host, "Other");
    r.picture(vec![Tile::boxed("a", "", 0.0, 0.0, 1.0, 1.0), Tile::boxed("b", "", 0.1, 0.1, 0.3, 0.3)]);
    r.pointer("down", (0.2, 0.2), false, NO_KEYS);
    r.pointer("move", (0.3, 0.3), false, CTRL);
    assert!(r.plugin.pick(&mut r.host, "Other"));
    r.pointer("move", (0.4, 0.4), false, CTRL);
    r.pointer("up", (0.4, 0.4), false, NO_KEYS);
    assert_eq!(r.sources(), ["b", "a"], "no stream twice, none gone");
    assert_eq!((r.tile(0).x, r.tile(1).x), (0.0, 0.5));
}

#[test]
fn a_camera_renamed_after_it_was_put_in_shows_its_new_name() {
    let mut r = open();
    r.picture(vec![Tile::boxed("a", "Old name", 0.0, 0.0, 1.0, 1.0), Tile::boxed("gone", "Kitchen", 0.1, 0.1, 0.3, 0.3)]);
    let now = r.store.frames.lock().unwrap().iter().find(|f| f.source_id == "a").unwrap().name.clone();
    assert_ne!(now, "Old name");
    let props = r.props();
    assert_eq!((&props["tiles"][0]["name"], &props["tiles"][1]["name"]), (&json!(now), &json!("Kitchen")), "one that isn't running keeps the name it had");
}

#[test]
fn an_empty_tile_cuts_a_long_name_with_an_ellipsis() {
    let long = "Phone on the kitchen shelf next to the window and lamp";
    let mut r = open();
    r.picture(vec![Tile::boxed("gone", long, 0.0, 0.0, 1.0, 1.0)]);
    let tile = &r.props()["tiles"][0];
    assert_eq!((&tile["name"], &tile["cut"]), (&json!(long), &json!(true)));
    assert_eq!(tile["gone"], json!("Phone on the kitchen shelf next to the… isn't streaming"));
}

#[test]
fn dragging_a_corner_keeps_the_shape() {
    let mut r = open();
    r.picture(vec![Tile::boxed("b", "", 0.1, 0.1, 0.4, 0.2)]);
    r.plugin.select(0);
    r.drag((0.5, 0.3), (0.7, 0.32), NO_KEYS);
    let tile = r.tile(0);
    assert!(near(tile.w, 0.6, 0.01) && near(tile.w / tile.h, 2.0, 1e-9) && !tile.stretch);
}

#[test]
fn shift_stretches_and_alt_crops_from_the_editor() {
    let mut r = open();
    r.picture(vec![Tile::boxed("b", "", 0.1, 0.1, 0.4, 0.4)]);
    r.plugin.select(0);
    r.drag((0.5, 0.3), (0.7, 0.3), SHIFT);
    let tile = r.tile(0);
    assert!(tile.stretch && near(tile.w, 0.6, 0.01) && near(tile.h, 0.4, 1e-9));
    r.picture(vec![Tile::boxed("b", "", 0.1, 0.1, 0.4, 0.4)]);
    r.drag((0.1, 0.3), (0.2, 0.3), ALT);
    let tile = r.tile(0);
    assert!(near(tile.crop_l, 0.25, 0.02) && near(tile.x, 0.2, 0.01) && !tile.stretch);
}

#[test]
fn ctrl_stops_snapping() {
    let mut r = open();
    r.picture(vec![Tile::boxed("a", "", 0.0, 0.0, 1.0, 1.0), Tile::boxed("b", "", 0.1, 0.1, 0.3, 0.3)]);
    r.drag((0.2, 0.2), (0.448, 0.2), CTRL);
    let tile = r.tile(1);
    assert!(near(tile.x + tile.w / 2.0, 0.498, 0.003) && !near(tile.x + tile.w / 2.0, 0.5, 1e-6));
    r.plugin.select(1);
    let edge = tile.x + tile.w;
    r.drag((edge, 0.4), (0.745, 0.4), CTRL); // the right edge, near 0.75
    let tile = r.tile(1);
    assert!(!near(tile.x + tile.w, 0.75, 1e-4));
}

#[test]
fn scrolling_over_a_stream_zooms_into_it() {
    let mut r = open();
    r.picture(vec![Tile::boxed("b", "", 0.1, 0.1, 0.4, 0.4)]);
    r.ui("wheel", json!([0.3 * AREA.0, 0.3 * AREA.1, AREA.0, AREA.1, 240.0]));
    assert!(near(r.tile(0).zoom, 1.21, 1e-9));
    assert_eq!(r.props()["zoom"], json!(121.0));
    for _ in 0..30 {
        r.ui("wheel", json!([0.3 * AREA.0, 0.3 * AREA.1, AREA.0, AREA.1, 240.0]));
    }
    assert_eq!(r.tile(0).zoom, DEFAULT_MAX_ZOOM);
}

#[test]
fn scrolling_zooms_as_far_as_the_max_zoom_setting() {
    let mut r = open();
    r.picture(vec![Tile::boxed("b", "", 0.1, 0.1, 0.4, 0.4)]);
    r.plugin.on_event(&mut r.host, &Event::MaxZoomChanged { max_zoom: 25 });
    for _ in 0..60 {
        r.ui("wheel", json!([0.3 * AREA.0, 0.3 * AREA.1, AREA.0, AREA.1, 240.0]));
    }
    assert_eq!(r.tile(0).zoom, 25.0);
    assert_eq!(r.props()["zoom-max"], json!(2500.0));
    // a lower limit shows it at the limit and keeps the zoom it was given, in the editor and on the camera
    r.plugin.on_event(&mut r.host, &Event::MaxZoomChanged { max_zoom: 6 });
    assert_eq!(r.props()["zoom"], json!(600.0));
    assert_eq!(r.tile(0).zoom, 25.0);
    assert_eq!(r.plugin.shown_layout().tiles[0].zoom, 6.0);
    // scrolling up at the limit changes nothing, and neither does moving the tile
    r.ui("wheel", json!([0.3 * AREA.0, 0.3 * AREA.1, AREA.0, AREA.1, 240.0]));
    r.ui("zoom-moved", json!([600.0]));
    assert_eq!(r.tile(0).zoom, 25.0);
    // moving it by the pointer, and resizing it with a Shift in the middle of the drag, leave the saved zoom alone
    r.plugin.select(0);
    r.drag((0.3, 0.3), (0.4, 0.4), NO_KEYS);
    assert!(r.tile(0).x > 0.1);
    r.pointer("down", (0.5, 0.5), false, NO_KEYS);
    r.pointer("move", (0.55, 0.55), false, (false, true, false));
    r.pointer("move", (0.6, 0.6), false, NO_KEYS);
    r.pointer("up", (0.6, 0.6), false, NO_KEYS);
    assert_eq!(r.tile(0).zoom, 25.0);
    assert_eq!(r.plugin.shown_layout().tiles[0].zoom, 6.0);
    r.ui("zoom-moved", json!([600.0]));
    assert_eq!(r.tile(0).zoom, 25.0);
    // scrolling down works from what is shown
    r.ui("wheel", json!([0.3 * AREA.0, 0.3 * AREA.1, AREA.0, AREA.1, -240.0]));
    assert!(near(r.tile(0).zoom, 6.0 / 1.21, 1e-9));
    // and a limit raised again brings back a zoom nobody changed
    r.plugin.on_event(&mut r.host, &Event::MaxZoomChanged { max_zoom: 30 });
    let (back, rest) = (Tile { zoom: 25.0, ..r.tile(0) }, r.plugin.layout().clone());
    r.plugin.set_layout(&mut r.host, Layout { tiles: vec![back], ..rest });
    r.plugin.on_event(&mut r.host, &Event::MaxZoomChanged { max_zoom: 6 });
    r.plugin.on_event(&mut r.host, &Event::MaxZoomChanged { max_zoom: 30 });
    assert_eq!(r.props()["zoom"], json!(2500.0));
    assert_eq!(r.plugin.shown_layout().tiles[0].zoom, 25.0);
}

#[test]
fn the_streams_list_puts_streams_in_and_takes_them_out() {
    let mut r = open();
    let tiles = vec![Tile::boxed("a", "", 0.0, 0.0, 1.0, 1.0), Tile::boxed("gone", "Old phone", 0.0, 0.0, 1.0, 1.0)];
    r.picture(tiles.clone());
    r.picture(tiles); // twice: the list is made afresh, not added to
    let texts: Vec<String> = r.props()["streams"].as_array().unwrap().iter().map(|s| s["text"].as_str().unwrap().to_string()).collect();
    // the layout's tiles come first with the front one on top, then the running streams that aren't in it
    assert_eq!(texts, ["Old phone", "Phone A", "Phone B"]);
    let flags: Vec<bool> = r.props()["streams"].as_array().unwrap().iter().map(|s| s["streaming"].as_bool().unwrap()).collect();
    assert_eq!(flags, [false, true, true], "the icon, not the name, tells who is streaming");
    r.ui("stream-toggled", json!([2, true]));
    assert_eq!(r.sources(), ["a", "gone", "b"]);
    assert_eq!(r.props()["selected"], json!(2));
    // now the list reads b, gone, a from the top
    r.ui("stream-toggled", json!([2, false]));
    assert_eq!(r.sources(), ["gone", "b"]);
}

#[test]
fn the_eye_takes_a_stream_out_and_brings_it_back_as_it_was() {
    let mut r = open();
    let mut a = Tile::boxed("a", "", 0.0, 0.0, 0.5, 0.5);
    a.zoom = 3.0;
    a.crop_l = 0.1;
    r.picture(vec![a.clone(), Tile::boxed("b", "", 0.6, 0.6, 0.3, 0.3)]);
    // rows: b (front), a. The eye on a's row takes it out
    r.ui("stream-toggled", json!([1, false]));
    assert_eq!(r.sources(), ["b"]);
    r.ui("stream-toggled", json!([1, true]));
    assert_eq!(r.sources(), ["a", "b"], "back on its old layer");
    assert_eq!(r.tile(0), a, "with its box, zoom and crop");
}

#[test]
fn a_hidden_stream_is_not_brought_back_into_another_layout() {
    let mut r = open();
    let mut a = Tile::boxed("a", "", 0.0, 0.0, 0.5, 0.5);
    a.locked = true;
    r.picture(vec![a, Tile::boxed("b", "", 0.6, 0.6, 0.3, 0.3)]);
    r.ui("stream-toggled", json!([1, false]));
    r.ui("start-from", json!([0]));
    let sources = r.sources();
    r.ui("stream-toggled", json!([0, true]));
    let back = r.tile(0);
    assert!(!back.locked, "the old layout's lock is gone");
    assert_eq!(sources.len(), 2, "side by side holds both streams");
}

#[test]
fn a_locked_stream_takes_no_change_and_the_list_picks_and_drags_layers() {
    let mut r = open();
    r.picture(vec![Tile::boxed("a", "", 0.0, 0.0, 1.0, 1.0), Tile::boxed("b", "", 0.6, 0.6, 0.3, 0.3)]);
    // rows: b (front) then a
    let rows = r.props()["streams"].clone();
    assert_eq!((rows[0]["on"].clone(), rows[0]["locked"].clone(), rows[1]["on"].clone()), (json!(true), json!(false), json!(true)));
    r.ui("stream-picked", json!([0]));
    assert_eq!(r.props()["selected"], json!(1));
    // dragging row 0 (b) to row 1 puts it behind a
    r.ui("stream-moved", json!([0, 1]));
    assert_eq!(r.sources(), ["b", "a"]);
    assert_eq!(r.props()["selected"], json!(0), "the picked stream stays picked");
    r.ui("stream-moved", json!([1, 0]));
    assert_eq!(r.sources(), ["a", "b"]);
    // locked: a click on the picture goes through to what is behind, and boxes, nudges, swaps and sliders do nothing
    r.ui("stream-locked", json!([0, true]));
    r.ui("stream-picked", json!([0]));
    let before = r.tile(1);
    r.pointer("down", (0.7, 0.7), false, NO_KEYS);
    r.pointer("move", (0.5, 0.5), false, NO_KEYS);
    r.pointer("up", (0.5, 0.5), false, NO_KEYS);
    assert_eq!(r.props()["selected"], json!(0), "the click went to the stream behind");
    r.ui("stream-picked", json!([0]));
    r.ui("box-committed", json!(["x", "10"]));
    r.ui("key", json!(["left", false]));
    r.ui("swap-picked", json!([0]));
    r.ui("zoom-moved", json!([300.0]));
    assert_eq!(r.tile(1), Tile { locked: true, ..before.clone() });
    assert_eq!(r.props()["tile-locked"], json!(true));
    r.ui("stream-locked", json!([0, false]));
    r.ui("box-committed", json!(["x", "10"]));
    assert_ne!(r.tile(1).x, before.x);
}

#[test]
fn locked_and_cut_out_are_saved_only_when_set() {
    let plain = crate::composite::tile_dict(&Tile::boxed("a", "A", 0.0, 0.0, 1.0, 1.0));
    assert!(plain.get("locked").is_none() && plain.get("cut_out").is_none());
    let set = Tile { locked: true, cut_out: true, ..Tile::boxed("a", "A", 0.0, 0.0, 1.0, 1.0) };
    let back = crate::composite::clean_tile(&crate::composite::tile_dict(&set)).unwrap();
    assert!(back.locked && back.cut_out);
}

#[test]
fn big_and_small_makes_the_stream_that_started_first_the_big_one() {
    let mut r = rig();
    let now = monotonic_ns();
    *r.store.frames.lock().unwrap() = vec![
        stream("z-camera", "Z", numbered(solid([0, 0, 0], (90, 160)), 1, now)),
        stream("a-camera", "A", numbered(solid([0, 255, 0], (90, 160)), 2, now)),
    ];
    r.ui("shown", json!([]));
    assert_eq!(r.plugin.streams().iter().map(|s| s.0.as_str()).collect::<Vec<_>>(), ["z-camera", "a-camera"]);
    r.ui("start-from", json!([1]));
    assert_eq!(r.sources()[0], "z-camera");
    assert_eq!(r.tile(0).w, 1.0);
}

#[test]
fn starting_from_a_layout_and_saving_it() {
    let mut r = open();
    r.ui("start-from", json!([0])); // side by side
    let middles: Vec<f64> = r.plugin.edited().tiles.iter().map(|t| ((t.y + t.h / 2.0) * 1000.0).round() / 1000.0).collect();
    assert_eq!(middles, [0.5, 0.5]);
    r.name("save-clicked", "Talk");
    assert_eq!(r.plugin.names(), ["Talk"]);
    assert_eq!((r.props()["layouts"][0]["picked"].clone(), r.props()["saved"].clone(), r.props()["changed"].clone()), (json!(true), json!(true), json!(false)));
}

#[test]
fn renaming_onto_another_layouts_name_asks_first() {
    let mut r = open();
    r.plugin.save_layout(&mut r.host, "One");
    r.plugin.set_layout(&mut r.host, Layout::of(vec![Tile::new("a")]));
    r.plugin.save_layout(&mut r.host, "Two");
    r.name("rename-clicked", "One");
    assert_eq!(r.props()["confirming"], json!(true));
    r.ui("replace-answered", json!([false]));
    assert_eq!(r.plugin.names(), ["One", "Two"]);
    assert_eq!(r.plugin.layout().name, "Two");
    r.name("rename-clicked", "One");
    r.ui("replace-answered", json!([true]));
    assert_eq!(r.plugin.names(), ["One"]);
    assert_eq!(r.plugin.layout().tiles.len(), 1);
}

#[test]
fn a_name_that_only_matches_once_tidied_up_still_asks_first() {
    let mut r = open();
    let long = "A".repeat(MAX_NAME);
    r.plugin.save_layout(&mut r.host, &long);
    r.plugin.set_layout(&mut r.host, Layout::of(vec![Tile::new("a")]));
    r.plugin.save_layout(&mut r.host, "Two");
    for (typed, button) in [(format!("{long} too"), "save-clicked"), (format!("<{long}>"), "rename-clicked")] {
        r.name(button, &typed);
        assert_eq!(r.props()["confirming"], json!(true), "{typed}");
        r.ui("replace-answered", json!([false]));
        assert_eq!(r.plugin.names(), [long.clone(), "Two".to_string()]);
    }
}

#[test]
fn the_picked_streams_border_corners_and_order_change_from_the_side() {
    let mut r = open();
    r.picture(vec![Tile::boxed("a", "", 0.0, 0.0, 1.0, 1.0), Tile::boxed("b", "", 0.6, 0.6, 0.3, 0.3)]);
    r.plugin.select(1);
    r.ui("border-moved", json!([6.0]));
    r.ui("radius-moved", json!([30.0]));
    let tile = r.tile(1);
    assert_eq!((tile.border, tile.radius), (6, 30));
    assert_eq!(r.props()["border-text"], json!("6 px"));
    r.ui("restack", json!([-1]));
    assert_eq!(r.sources(), ["b", "a"]);
    assert_eq!(r.props()["selected"], json!(0));
    assert_eq!((r.props()["back-enabled"].clone(), r.props()["front-enabled"].clone()), (json!(false), json!(true)));
}

#[test]
fn the_colours_change_with_the_sliders_under_their_swatch() {
    let mut r = open();
    r.ui("colour-clicked", json!(["background"]));
    r.ui("channel-moved", json!([0, 255.0]));
    assert_eq!(r.plugin.layout().background, format!("#ff{}", &DEFAULT_BACKGROUND[3..]));
    r.plugin.select(0);
    r.ui("colour-clicked", json!(["border"]));
    r.ui("channel-moved", json!([2, 0.0]));
    assert_eq!(r.tile(0).border_colour, "#ffff00");
}

#[test]
fn the_preview_draws_while_the_window_is_open() {
    let mut r = open();
    r.plugin.on_event(&mut r.host, &Event::TimerFired { owner: NAME.into(), token: CompositePlugin::EDITOR_TIMER.into() });
    assert!(r.host.images.contains_key(&("editor".to_string(), "picture".to_string())));
    r.ui("closed", json!([]));
    r.plugin.on_event(&mut r.host, &Event::TimerFired { owner: NAME.into(), token: CompositePlugin::EDITOR_TIMER.into() });
    assert!(r.host.scheduled.is_empty(), "no more after it closes");
}

#[test]
fn the_preview_stands_still_while_telescope_is_in_the_tray() {
    let mut r = open();
    let timer = Event::TimerFired { owner: NAME.into(), token: CompositePlugin::EDITOR_TIMER.into() };
    r.plugin.on_event(&mut r.host, &Event::WindowShown { shown: false });
    r.host.scheduled.clear();
    r.plugin.on_event(&mut r.host, &timer);
    assert!(r.host.images.is_empty() && !r.host.is_scheduled(CompositePlugin::EDITOR_TIMER));
    r.plugin.on_event(&mut r.host, &Event::WindowShown { shown: true });
    assert!(r.host.is_scheduled(CompositePlugin::EDITOR_TIMER));
    r.plugin.on_event(&mut r.host, &timer);
    assert!(!r.host.images.is_empty());
}

#[test]
fn the_position_and_size_boxes_set_the_box_in_canvas_pixels_and_keep_it_on_the_picture() {
    let mut r = open();
    r.picture(vec![Tile::boxed("a", "", 0.0, 0.0, 0.5, 0.5), Tile::boxed("b", "", 0.1, 0.1, 0.4, 0.4)]);
    r.plugin.select(1);
    assert_eq!((r.props()["pos-x-text"].clone(), r.props()["size-w-text"].clone()), (json!("32"), json!("128")));
    r.ui("box-committed", json!(["x", "64 px"]));
    assert!(near(r.tile(1).x, 0.2, 1e-9), "{}", r.tile(1).x);
    r.ui("box-committed", json!(["w", "5000"]));
    assert!(near(r.tile(1).x + r.tile(1).w, 1.0, 1e-9), "kept on the picture");
    r.ui("box-committed", json!(["x", "nonsense"]));
    assert!(near(r.tile(1).x, 0.2, 1e-9), "text that isn't a number changes nothing");
    r.ui("box-step", json!(["y", 9]));
    assert!(near(r.tile(1).y, 0.1 + 9.0 / 180.0, 1e-9));
    r.ui("box-committed", json!(["h", "1"]));
    assert!(near(r.tile(1).h, crate::composite::MIN_SIZE, 1e-9), "never smaller than the least size");
}

#[test]
fn the_crop_boxes_cut_a_side_in_percent_and_the_rest_stays_where_it_is() {
    let mut r = open();
    r.picture(vec![Tile::boxed("a", "", 0.0, 0.0, 0.5, 0.5), Tile::boxed("b", "", 0.2, 0.2, 0.4, 0.4)]);
    r.plugin.select(1);
    assert_eq!(r.props()["crop-any"], json!(false));
    r.ui("crop-committed", json!(["l", "25 %"]));
    let t = r.tile(1);
    assert!(near(t.crop_l, 0.25, 1e-9) && near(t.x, 0.3, 1e-9) && near(t.x + t.w, 0.6, 1e-9), "{t:?}");
    assert_eq!(r.props()["crop-l-text"], json!("25 %"));
    r.ui("crop-step", json!(["t", 10]));
    assert!(near(r.tile(1).crop_t, 0.1, 1e-9) && near(r.tile(1).y + r.tile(1).h, 0.6, 1e-9));
    r.ui("crop-committed", json!(["r", "99"]));
    assert!(near(r.tile(1).crop_r, 0.7, 1e-9), "some of the stream always shows: {}", r.tile(1).crop_r);
    r.ui("crop-committed", json!(["t", "12,5 %"]));
    assert!(near(r.tile(1).crop_t, 0.125, 1e-9), "a decimal comma is fine");
    r.ui("crop-committed", json!(["b", "nonsense"]));
    assert!(near(r.tile(1).crop_b, 0.0, 1e-9));
    r.ui("crop-reset", json!([]));
    let t = r.tile(1);
    assert!([t.crop_l, t.crop_t, t.crop_r, t.crop_b].iter().all(|c| near(*c, 0.0, 1e-9)));
    assert_eq!(r.props()["crop-any"], json!(false));
}

#[test]
fn a_stream_can_swap_places_with_another_and_takes_its_layer_and_its_shape_of_box() {
    let mut r = open();
    // Screen is big at the back and Face small in front of it
    r.picture(vec![Tile::boxed("a", "Screen", 0.0, 0.0, 0.8, 0.8), Tile::boxed("b", "Face", 0.6, 0.5, 0.3, 0.45), Tile::boxed("c", "Corner", 0.0, 0.85, 0.15, 0.15)]);
    r.plugin.select(0);
    // the picked one isn't in the choice
    assert_eq!((r.props()["swap-items"].clone(), r.props()["swap-enabled"].clone()), (json!(["Phone B", "Corner"]), json!(true)));
    r.ui("swap-picked", json!([0]));
    // Screen is now the small one in front, Face the big one behind it
    assert_eq!(r.sources(), ["b", "a", "c"]);
    assert_eq!(r.props()["selected"], json!(1), "the picked stream stays picked");
    assert!((r.tile(0).w - 0.8).abs() < 1e-9 && r.tile(0).x == 0.0, "Face has the big box: {:?}", r.tile(0));
    // Screen's new box was tall for a wide stream: it is cut to the stream's shape (a 16:9 stream on a 16:9 picture: as tall as it is wide in fractions)
    assert!((r.tile(1).w - r.tile(1).h).abs() < 1e-9 && r.tile(1).w <= 0.3 + 1e-9, "Screen is not squeezed: {:?}", r.tile(1));
    r.plugin.select(-1);
    assert_eq!(r.props()["swap-enabled"], json!(false));
}

#[test]
fn typing_a_size_follows_the_shape_lock_that_dragging_follows() {
    let mut r = open();
    // 0.4 x 0.4 of a 320 x 180 picture is 128 x 72 pixels: 16:9
    r.picture(vec![Tile::boxed("a", "", 0.0, 0.0, 0.2, 0.2), Tile::boxed("b", "", 0.1, 0.1, 0.4, 0.4)]);
    r.plugin.select(1);
    r.ui("box-committed", json!(["w", "160"]));
    assert!((r.tile(1).w - 0.5).abs() < 1e-9 && (r.tile(1).h - 0.5).abs() < 1e-9, "the height follows: {:?}", r.tile(1));
    r.ui("box-committed", json!(["h", "45"]));
    assert!((r.tile(1).h - 0.25).abs() < 1e-9 && (r.tile(1).w - 0.25).abs() < 1e-9, "and the width follows the height: {:?}", r.tile(1));
    // a stream that was stretched takes any shape
    let stretched = Tile { stretch: true, ..r.tile(1) };
    r.picture(vec![r.tile(0), stretched]);
    r.plugin.select(1);
    r.ui("box-committed", json!(["w", "64"]));
    assert!((r.tile(1).w - 0.2).abs() < 1e-9 && (r.tile(1).h - 0.25).abs() < 1e-9, "{:?}", r.tile(1));
}

#[test]
fn the_list_shows_the_pick_made_on_the_preview() {
    let mut r = open();
    r.picture(vec![Tile::boxed("a", "", 0.0, 0.0, 1.0, 1.0), Tile::boxed("b", "", 0.6, 0.6, 0.3, 0.3)]);
    // rows: b (front) then a
    r.ui("stream-picked", json!([0]));
    assert_eq!(r.props()["streams"][0]["picked"], json!(true));
    // a click on the picture picks the stream under it and the list shows that
    r.pointer("down", (0.1, 0.1), false, NO_KEYS);
    r.pointer("up", (0.1, 0.1), false, NO_KEYS);
    assert_eq!((r.props()["selected"].clone(), r.props()["streams"][1]["picked"].clone(), r.props()["streams"][0]["picked"].clone()), (json!(0), json!(true), json!(false)));
}

#[test]
fn the_cut_out_switch_sets_the_picked_tile_and_the_card_shows_it() {
    let mut r = open();
    r.ui("stream-picked", json!([0]));
    assert_eq!(r.props()["tile-cut-out"], json!(false));
    r.ui("cut-out-toggled", json!([true]));
    assert!(r.tile(1).cut_out && !r.tile(0).cut_out);
    assert_eq!(r.props()["tile-cut-out"], json!(true));
    // it goes into the saved layout and the plugin tells the stream
    assert_eq!(r.plugin.get_config()["layout"]["tiles"][1]["cut_out"], json!(true));
    assert!(r.host.events.iter().any(|e| matches!(e, Event::CutOutWanted { source_id, on: true } if source_id == "b")));
    r.ui("cut-out-toggled", json!([false]));
    assert!(!r.tile(1).cut_out);
    assert_eq!(r.props()["tile-cut-out"], json!(false));
    assert!(r.host.events.iter().any(|e| matches!(e, Event::CutOutWanted { source_id, on: false } if source_id == "b")));
    // a locked tile keeps its cut-out as it is
    r.ui("stream-locked", json!([0, true]));
    r.ui("cut-out-toggled", json!([true]));
    assert!(!r.tile(1).cut_out);
}

#[test]
fn a_background_picture_that_cant_be_opened_is_said_in_the_editor() {
    let mut r = open();
    let mut look = |picture: &str| {
        let layout = Layout { picture: picture.into(), ..r.plugin.layout().clone() };
        r.plugin.set_layout(&mut r.host, layout);
        r.plugin.editor_timer(&mut r.host);
        r.props()["picture-problem"].as_str().unwrap().to_string()
    };
    assert_eq!(look("/media/usb/beach.jpg"), "Can't open that picture");
    assert_eq!(look(""), "");
}

#[test]
fn saving_one_layout_too_many_keeps_the_prompt_open_and_says_why() {
    let mut r = open();
    for i in 0..MAX_LAYOUTS {
        r.plugin.save_layout(&mut r.host, &format!("Layout {i}"));
    }
    r.name("save-clicked", "Interview");
    let props = r.props();
    assert!(props["asking-name"] == true && props["ask-problem"].as_str().unwrap().contains(&MAX_LAYOUTS.to_string()), "{props}");
    r.ui("name-cancelled", json!([]));
    // One of them can still be saved over, and the next prompt starts clean
    r.name("save-clicked", &format!("Layout {}", MAX_LAYOUTS - 1));
    assert_eq!((r.props()["asking-name"].clone(), r.props()["ask-problem"].clone()), (json!(false), json!("")));
}

/// What Undo in the list is for: (it's there, for a deleted layout, whose, in which row).
fn lost(r: &Rig) -> (bool, bool, String, i64) {
    let p = r.props();
    (p["lost-shown"] == true, p["lost-deleted"] == true, p["lost-name"].as_str().unwrap().into(), p["lost-at"].as_i64().unwrap())
}

#[test]
fn a_layout_is_on_now_only_while_something_streams_to_the_camera() {
    let mut r = with_two();
    assert_eq!(rows(&r)[0], ("One".into(), true, true));
    r.host.cameras.clear();
    r.plugin.on_event(&mut r.host, &Event::StreamsChanged { count: 0 });
    assert_eq!(rows(&r)[0], ("One".into(), true, false));
}

#[test]
fn changes_left_behind_for_another_layout_come_back() {
    let mut r = with_two();
    r.ui("layout-clicked", json!([1]));
    assert!(!lost(&r).0, "there was nothing to lose");
    r.plugin.select(1);
    r.ui("radius-moved", json!([30.0]));
    r.ui("layout-clicked", json!([0]));
    assert_eq!(lost(&r), (true, false, "Two".into(), 2), "under the one they were made in");
    r.ui("undo-clicked", json!([]));
    assert_eq!((r.plugin.edited().name.as_str(), r.plugin.edited().tiles[1].radius, lost(&r).0), ("Two", 30, false));
    assert!(unseen(&r) && r.plugin.layout().name == "One", "and nobody sees them yet");
    // Clicked once more it's the saved one
    r.ui("layout-clicked", json!([1]));
    assert_eq!((r.plugin.edited().tiles[1].radius, lost(&r).0), (0, true));
    // A deleted one is another Undo, before that one
    r.ui("delete-clicked", json!([]));
    assert_eq!(lost(&r), (true, true, "Two".into(), 1));
    r.ui("undo-clicked", json!([]));
    r.ui("undo-clicked", json!([]));
    assert_eq!((r.plugin.names().len(), r.plugin.edited().tiles[1].radius, lost(&r).0), (2, 30, false));
    r.ui("layout-clicked", json!([1]));
    r.ui("closed", json!([]));
    r.ui("shown", json!([]));
    assert!(!lost(&r).0);
}

#[test]
fn changes_to_the_layout_people_see_come_back_there() {
    let mut r = with_two();
    r.plugin.select(1);
    r.ui("radius-moved", json!([30.0]));
    r.ui("layout-clicked", json!([1]));
    assert!(!lost(&r).0, "it goes out as it is");
    r.ui("layout-clicked", json!([0]));
    r.ui("layout-clicked", json!([0]));
    assert_eq!(lost(&r), (true, false, "One".into(), 1));
    r.ui("undo-clicked", json!([]));
    assert_eq!((r.plugin.layout().tiles[1].radius, unseen(&r)), (30, false));
    // With a click showing a layout right away they're lost to that too
    r.ui("pick-shows-toggled", json!([true]));
    r.ui("layout-clicked", json!([1]));
    assert_eq!(lost(&r).2, "One");
    r.ui("undo-clicked", json!([]));
    assert_eq!((r.plugin.layout().name.as_str(), r.plugin.layout().tiles[1].radius), ("One", 30));
}

/// What was asked of the window for the picture's cameras since the last time.
fn asked(r: &mut Rig) -> Vec<String> {
    std::mem::take(&mut r.host.calls).into_iter().filter(|c| c.starts_with("use_in_picture")).collect()
}

#[test]
fn a_preset_a_shortcut_and_a_picked_layout_bring_their_cameras_and_an_undo_gives_them_back() {
    let mut r = with_two();
    r.host.all_cameras = vec![camera("a", "", true), camera("b", "", false), camera("c", "", false)];
    let on = r.plugin.preset_config();
    assert!(on["on"] == true && on.get("layouts").is_none());
    r.plugin.run_action(&mut r.host, "composite.on", &json!({"op": "off"}));
    let off = r.plugin.get_config();
    assert!(asked(&mut r).is_empty());
    // Twice before the window got to it, the first undo leaves the first preset's cameras alone
    r.plugin.apply_preset(&mut r.host, &on).unwrap();
    let once = r.plugin.get_config();
    r.plugin.apply_preset(&mut r.host, &on).unwrap();
    assert!(asked(&mut r).iter().all(|c| c == "use_in_picture b true"));
    r.plugin.put_back(&mut r.host, &once).unwrap();
    assert!(asked(&mut r).is_empty());
    r.plugin.put_back(&mut r.host, &off).unwrap();
    assert_eq!(asked(&mut r), ["use_in_picture b false"]);
    r.plugin.put_back(&mut r.host, &off).unwrap();
    assert!(asked(&mut r).is_empty(), "given back once");
    // One without a layout, or that has the picture off, brings none
    let mut bare = on.clone();
    bare.as_object_mut().unwrap().shift_remove("layout");
    r.plugin.apply_preset(&mut r.host, &bare).unwrap();
    r.plugin.apply_preset(&mut r.host, &off).unwrap();
    assert!(asked(&mut r).is_empty());
    // The shortcut, also held down for a moment
    r.plugin.run_action(&mut r.host, "composite.on", &json!({"op": "on"}));
    assert_eq!(asked(&mut r), ["use_in_picture b true"]);
    // A tool that changes how long a switch takes hands back everything else with it
    let mut slower = r.plugin.get_config();
    slower["transition"]["ms"] = json!(900);
    r.plugin.apply_preset(&mut r.host, &slower).unwrap();
    assert!(asked(&mut r).is_empty());
    r.plugin.pick(&mut r.host, "Two");
    assert!(asked(&mut r).iter().all(|c| c.ends_with("true")));
}

#[test]
fn a_background_picked_for_one_layout_never_lands_on_the_next() {
    let mut r = open();
    r.name("save-clicked", "Talk");
    let answer = |r: &mut Rig, request| r.plugin.on_event(&mut r.host, &Event::RequestDone { request, ok: true, message: String::new(), data: json!({"path": "/p/sea.png"}) });
    let asked = |r: &Rig| r.plugin.editor.as_ref().unwrap().picture_asked.as_ref().unwrap().0;
    r.ui("picture-clicked", json!([]));
    let request = asked(&r);
    r.plugin.set_layout(&mut r.host, Layout::named("Desk", Vec::new())); // a shortcut or a scene
    answer(&mut r, request);
    assert_eq!(r.plugin.edited().picture, "");
    r.ui("picture-clicked", json!([]));
    let request = asked(&r);
    answer(&mut r, request);
    assert_eq!(r.plugin.edited().picture, "/p/sea.png");
}

#[test]
fn taking_the_crop_off_a_zoomed_stream_keeps_it_on_the_picture() {
    let mut r = open();
    for (what, args) in [("crop-reset", json!([])), ("crop-committed", json!(["l", "0"]))] {
        r.picture(vec![Tile { zoom: 5.0, ..Tile::boxed("b", "", 0.2, 0.2, 0.6, 0.6) }]);
        r.plugin.select(0);
        r.ui(what, args);
        let t = r.tile(0);
        assert!(t.x >= 0.0 && t.y >= 0.0 && t.x + t.w <= 1.0 + 1e-9 && t.y + t.h <= 1.0 + 1e-9, "{what}: {t:?}");
        assert!(near(t.crop_l, 0.0, 1e-9), "{what}: {t:?}");
    }
}
