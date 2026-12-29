//! Writes the main window as one .slint document at startup: the frame from ui/frame.slint with every plugin's card
//! and header widget placed in it, then compiles it with the interpreter (decided in rust/ARCHITECTURE.md).
//!
//! Cards sit in one clipped body and each card works out its own place from the window's mode, so a card never moves
//! to another parent when the window crosses 1300 or 900 px. Each column scrolls on its own like Qt's three scroll
//! areas. Every property and callback a card declares is aliased on the window as p<n>-<name>, which is how
//! set_ui_props and UiEvents reach it by name.

use telescope_core::i18n::Fields;
use crate::layout::{Mode, Panels, Region, WIDTH_THREE_COL, WIDTH_TWO_COL};
use crate::slint_source::{quote, Interface};

/// Spacing between cards in a column and between columns.
const GAP: f32 = 14.0;
/// Between columns: the same as the window's margins, so every gap across the window is one width.
const COLUMN_GAP: f32 = MARGIN_RIGHT;
/// The scrollbar's width. A side rail with a column after it keeps a gutter for its bar at its right, always, so the bar appearing
/// moves and narrows nothing: cards, EDGE, bar, EDGE, then the next column. The last column's bar sits in the window's right margin
/// with EDGE each side, and the stage's, which has a rail after it, in the gap before that rail. The bar's hit area is the whole
/// gutter it sits in, so no pixel beside the handle is dead.
const BAR: f32 = 11.0;
/// How far a bar's handle is from what it sits between: close, the same on both sides.
const EDGE: f32 = 3.0;
/// The window's left margin: the same as the right one, so the cards sit as far from either edge.
const MARGIN: f32 = MARGIN_RIGHT;
/// The window's right margin, where the last column's bar sits: the handle with EDGE each side (the left margin is the same).
const MARGIN_RIGHT: f32 = BAR + 2.0 * EDGE;

/// One plugin's piece of UI as the window holds it.
#[derive(Clone, Debug)]
pub struct Piece {
    /// The element id in the document: p0, p1… for cards, h0… for header widgets.
    pub id: String,
    /// The file the generated document imports it from (a path the file loader knows).
    pub file: String,
    pub component: String,
    pub iface: Interface,
}

#[derive(Clone, Debug)]
pub struct CardPlace {
    pub piece: Piece,
    pub region: Region,
    /// "<plugin>/<title in English>".
    pub fold_key: String,
    /// The plugin group, for its colour.
    pub category: String,
    /// What it does to every camera (PluginInfo::all_cameras), in English: the window's source is the same in every language.
    pub all_cameras: String,
}

#[derive(Clone, Debug)]
pub struct HeaderPlace {
    /// The plugin and what it's called, in English: the part's id and name in Edit buttons.
    pub name: String,
    pub title: String,
    pub piece: Piece,
    pub right: bool,
    /// It puts its parts in ButtonSlots itself, because it has several.
    pub own_slots: bool,
}

/// The window's document. cards are in registration order; panels says where each one shows. editor is the joined picture's, which the Cameras window shows.
pub fn window(cards: &[CardPlace], panels: &Panels, headers: &[HeaderPlace], editor: Option<&Piece>) -> String {
    let mut out = String::new();
    out.push_str("import { Theme, Icons, Folds, Reveal, Shortcuts, TextCap, WindowBox, ColumnScrollbar, CommandWords, KeyFocus, Answers, Touched, Tips, TipLayer, PeekLayer, Motion, BarPin, OnEntry, CardOrder, TopBar, Announce, Spoken, Voice, StartArt, ButtonEdit, ButtonSlot, EditRoom, EditPart, PictureArt } from \"@ui-kit/ui-kit.slint\";\n");
    out.push_str("import { Footer, BannerArea, StreamTiles, HeaderIconButton, StartButton, BannerData, TileData } from \"shell/frame.slint\";\n");
    out.push_str("import { CardOrderDialog, OrderRow } from \"shell/card-order.slint\";\n");
    out.push_str("import { EditButtons } from \"shell/edit-buttons.slint\";\n");
    out.push_str("import { CamerasDialog, CameraPlace, CameraChoice } from \"shell/cameras.slint\";\n");
    out.push_str("import { AskOver } from \"shell/ask.slint\";\n");
    let mut imported = Vec::new();
    for piece in cards.iter().map(|c| &c.piece).chain(headers.iter().map(|h| &h.piece)) {
        let line = format!("import {{ {} as {}C }} from {};\n", piece.component, piece.id, quote(&piece.file));
        if !imported.contains(&line) {
            imported.push(line.clone());
            out.push_str(&line);
        }
    }
    let (editor_import, editor_props, editor_element) = editor.map(handed_on).unwrap_or_default();
    out.push_str(&editor_import);
    out.push_str("export { Folds, Theme, Reveal, Shortcuts, TextCap, CommandWords, WindowBox, KeyFocus, Answers, Touched, Tips, Motion, CardOrder, StartArt, ButtonEdit, Spoken, PictureArt }\n");
    out.push_str(&FRAME_TOP.field("three", WIDTH_THREE_COL).field("two", WIDTH_TWO_COL).field("margin_sum", MARGIN + MARGIN_RIGHT));

    // Column geometry for each mode, relative to the body's left edge
    let cols = [Mode::Three, Mode::Two, Mode::One].map(|m| panels.columns(m));
    for c in 0..3 {
        let x = mode_expr(|m| col_x(&cols[m], c));
        let w = mode_expr(|m| col_w(&cols[m], c));
        out.push_str(&format!("    out property <length> c{c}x: {x};\n    out property <length> c{c}w: {w};\n"));
        let gutter = mode_expr(|m| format!("{}px", gutter_of(&cols[m], c)));
        out.push_str(&format!("    out property <length> card{c}w: c{c}w - {gutter};\n"));
        let bar_x = mode_expr(|m| bar_x(&cols[m], c));
        out.push_str(&format!("    out property <length> bar{c}x: {bar_x};\n"));
        let before = mode_expr(|m| format!("{}px", bar_room(&cols[m], c).0));
        let after = mode_expr(|m| format!("{}px", bar_room(&cols[m], c).1));
        out.push_str(&format!("    out property <length> bar{c}-before: {before};\n    out property <length> bar{c}-after: {after};\n"));
    }
    // Preferred content height and stretch room of each column in the current mode
    #[allow(clippy::needless_range_loop)] // c names the column in the generated text as well
    for c in 0..3 {
        let pref = mode_expr(|m| sum_heights(cards, &cols[m][c].0));
        let centers = mode_expr(|m| {
            let n: Vec<String> = cols[m][c].0.iter().filter(|&&i| cards[i].region == Region::Center)
                .map(|&i| format!("({}.visible ? 1 : 0)", cards[i].piece.id)).collect();
            if n.is_empty() { "0".into() } else { n.join(" + ") }
        });
        let hint = mode_expr(|m| sum_hints(cards, &cols[m][c].0));
        out.push_str(&format!("    property <length> col{c}-pref: {pref};\n"));
        out.push_str(&format!("    property <int> col{c}-centers: {centers};\n"));
        out.push_str(&format!(
            "    property <length> col{c}-full: col{c}-centers > 0 ? max(col{c}-pref, {hint}) : col{c}-pref;\n"));
        out.push_str(&format!(
            "    property <length> extra{c}: col{c}-centers > 0 ? max(0px, max(view-h, col{c}-full) - col{c}-pref) / col{c}-centers : 0px;\n"));
        out.push_str(&format!("    property <length> s{c}: clamp(scroll{c}, 0px, max(0px, col{c}-full - view-h));\n"));
        out.push_str(&format!("    changed col{c}-full => {{ check-bars(); }}\n"));
        // How far the column has given way so what is under the pointer stays (steady.rs), and whether it is on its way back
        out.push_str(&format!("    in-out property <bool> glides{c};\n    in-out property <length> hold{c};\n    animate hold{c} {{ duration: glides{c} ? Motion.reflow-close : 0ms; easing: ease-in-out; }}\n"));
    }
    out.push_str("    changed view-h => { check-bars(); }\n    property <bool> bars-checked;\n    Timer { interval: 1ms; running: !root.bars-checked; triggered => { root.check-bars(); root.bars-checked = true; } }\n");
    // The person scrolls: how far a column has given way becomes part of its scroll, so its top can be reached
    out.push_str("    public function take-holds() {\n");
    for c in 0..3 {
        out.push_str(&format!("        if (hold{c} != 0px) {{ scroll{c} = clamp(s{c} - hold{c}, 0px, max(0px, col{c}-full - view-h)); glides{c} = false; hold{c} = 0px; }}\n"));
    }
    out.push_str("    }\n");
    out.push_str("    public function check-bars() {\n");
    for c in 0..3 {
        out.push_str(&format!("        bar{c} = col{c}-full > view-h;\n"));
    }
    out.push_str("    }\n");

    // Aliases the shell reaches each piece by
    for piece in cards.iter().map(|c| &c.piece).chain(headers.iter().map(|h| &h.piece)) {
        out.push_str(&aliases(piece));
    }
    out.push_str(&editor_props);
    // What a card calls itself, for the Card order dialog
    for card in cards.iter().filter(|c| c.piece.iface.card) {
        let id = &card.piece.id;
        out.push_str(&format!("    out property <string> {id}-card-title: {id}.title;\n    out property <image> {id}-card-icon: {id}.icon;\n"));
    }
    // Scrolls a card's column so the card starts at the top, unless all of it is in view already
    for (i, card) in cards.iter().enumerate() {
        let id = &card.piece.id;
        let column = |m: usize| cols[m].iter().position(|(list, _)| list.contains(&i)).unwrap_or(0);
        let modes: String = (0..3).map(|m| format!("        if (root.mode == {m}) {{ root.scroll{c} = clamp({id}.y + root.s{c} - root.hold{c}, 0px, max(0px, root.col{c}-full - root.view-h)); }}\n", c = column(m))).collect();
        out.push_str(&format!("    public function show-{id}() {{\n        if ({id}.y >= 0px && {id}.y + {id}.height <= root.view-h) {{ return; }}\n{modes}    }}\n"));
    }

    // What the header bar's pieces can give up, for deciding when its buttons drop to their icons
    let room = |name: &str| -> String {
        let parts = headers.iter().filter(|h| h.piece.iface.outs.iter().any(|o| o == name)).map(|h| {
            let counts = if h.own_slots { String::new() } else { format!("{}-slot.counts * ", h.piece.id) };
            format!(" + {counts}{}.{name}", h.piece.id)
        });
        format!("0px{}", parts.collect::<String>())
    };
    out.push_str(&format!("    property <length> bar-collapse: {};\n", room("bar-collapse")));
    out.push_str(&format!("    property <length> bar-saving: start-button.bar-saving + {};\n", room("bar-saving")));
    out.push_str(&format!("    property <length> bar-give: start-button.bar-give + {};\n", room("bar-give")));
    out.push_str(&format!("    property <length> bar-label: start-button.bar-label + {};\n", room("bar-label")));
    out.push_str(&format!("    property <length> bar-words: settings-button.word-room + plugins-slot.counts * plugins-button.word-room + cameras-slot.counts * cameras-button.word-room + {};\n", room("bar-words")));

    // What closing up the bar's gaps gains, what closing them further gains once every button is its icon, and the least room of what is hidden
    for name in ["bar-squeeze", "bar-tighten", "bar-hidden"] {
        let slots = headers.iter().filter(|h| !h.own_slots).map(|h| h.piece.id.as_str()).chain(["settings", "plugins", "cameras", "start"]).map(|id| format!(" + {id}-slot.{name}")).collect::<String>();
        out.push_str(&format!("    property <length> {name}: {}{slots};\n", room(name)));
    }
    // The Plugins button is 18 units and a gap of 4, so 11 gaps have to close by 2 each: one for each part and the picker's own, or the picker gives the rest
    out.push_str(&format!("    property <int> bar-missing: {};\n", 11usize.saturating_sub(headers.len() + 5)));

    // The header
    let header = |right: bool| -> String {
        headers.iter().filter(|h| h.right == right)
            .map(|h| {
                let id = &h.piece.id;
                if h.own_slots {
                    return format!("                {id} := {id}C {{ }}\n");
                }
                let says = |out: &str| h.piece.iface.outs.iter().any(|o| o == out);
                let comes = if says("part-comes-up") { format!("comes-up: {id}.part-comes-up; ") } else { String::new() };
                let speaks = if says("part-speaks") { format!("speaks: {id}.part-speaks; ") } else { String::new() };
                let returns = if says("part-returns") { format!("returns: {id}.part-returns; ") } else { String::new() };
                let worded = if says("bar-collapse") { "worded: !TopBar.icons; " } else { "" };
                // What it can still give up in a narrow bar
                let folds: Vec<String> = [("bar-collapse", "icons"), ("bar-words", "bare")].iter().filter(|(out, _)| says(out)).map(|(out, stage)| format!("(TopBar.{stage} ? 0px : {id}.{out})")).collect();
                let folds = if folds.is_empty() { String::new() } else { format!("folds: {}; ", folds.join(" + ")) };
                let gap = if right { "before: Theme.u(4);" } else { "after: Theme.u(7);" };
                format!("                {id}-slot := ButtonSlot {{ part: {}; name: {}; gone: !{id}.visible; {comes}{speaks}{returns}{worded}{folds}{gap} {id} := {id}C {{ }} }}\n", quote(&h.name), telescope_core::controls::text(&h.title))
            })
            .collect()
    };
    let glow = cards.iter().find(|c| c.fold_key.starts_with("onboarding/")).map_or("false".into(), |c| format!("root.{}-start-next", c.piece.id));
    out.push_str(&HEADER.field("margin_left", MARGIN).field("glow", glow).field("left", header(false)).field("right", header(true)));

    // The body: cards placed by their column in the current mode
    out.push_str(&BODY_TOP.field("margin_left", MARGIN).field("margin_right", MARGIN_RIGHT));
    // In the three-column order, which is the order Tab takes (Qt goes by layout order, column by column)
    let mut order: Vec<usize> = cols[0].iter().flat_map(|(list, _)| list.iter().copied()).collect();
    let rest: Vec<usize> = (0..cards.len()).filter(|i| !order.contains(i)).collect();
    order.extend(rest);
    for i in order {
        out.push_str(&card_element(i, &cards[i], cards, &cols));
    }
    if let Some(preview) = cards.iter().find(|c| c.fold_key.starts_with("preview/")) {
        out.push_str(&PICTURE_BANNERS.field("preview", &preview.piece.id));
    }
    let clear = cards.iter().find(|c| c.fold_key.starts_with("preview/")).map_or(String::new(), |c| {
        let p = &c.piece.id;
        format!("        clear-x: {MARGIN}px + {p}.x;\n        clear-y: root.view-top + {p}.y;\n        clear-w: {p}.width;\n        clear-h: {p}.height;\n")
    });
    out.push_str(&BODY_BOTTOM.replace("{editor}", &editor_element).replace("{clear}", &clear));
    out
}

/// A value that differs per mode, as one expression: [three, two, one].
fn mode_expr(f: impl Fn(usize) -> String) -> String {
    let (a, b, c) = (f(0), f(1), f(2));
    if a == b && b == c { a } else { format!("(root.mode == 0 ? {a} : root.mode == 1 ? {b} : {c})") }
}

/// Which columns show and their widths in a mode: Some(px) fixed, None takes the rest.
fn shown(cols: &[(Vec<usize>, Option<f32>); 3]) -> Vec<(usize, Option<f32>)> {
    (0..3).filter(|&c| !cols[c].0.is_empty()).map(|c| (c, cols[c].1)).collect()
}

/// The gap after the column at `at` in `shown`: a rail whose bar sits between it and the next column leaves just the bar's edges.
fn gap_after(shown: &[(usize, Option<f32>)], at: usize) -> f32 {
    if at + 1 < shown.len() && shown[at].1.is_some() { EDGE } else { COLUMN_GAP }
}

fn width_of(w: Option<f32>, shown: &[(usize, Option<f32>)]) -> String {
    match w {
        Some(px) => format!("{px}px"),
        None => {
            let fixed: f32 = shown.iter().filter_map(|(_, w)| *w).sum();
            let gaps: f32 = (0..shown.len().saturating_sub(1)).map(|at| gap_after(shown, at)).sum();
            let stretchy = shown.iter().filter(|(_, w)| w.is_none()).count().max(1) as f32;
            format!("max(0px, (body-w - {}px) / {stretchy})", fixed + gaps)
        }
    }
}

fn col_x(cols: &[(Vec<usize>, Option<f32>); 3], c: usize) -> String {
    let shown = shown(cols);
    let mut parts = vec!["0px".to_string()];
    for (at, (sc, w)) in shown.iter().enumerate() {
        if *sc == c {
            return parts.join(" + ");
        }
        parts.push(format!("{} + {}px", width_of(*w, &shown), gap_after(&shown, at)));
    }
    "0px".into()
}

/// What a column keeps at its right for its bar: only a fixed-width rail with another column after it.
fn gutter_of(cols: &[(Vec<usize>, Option<f32>); 3], c: usize) -> f32 {
    let shown = shown(cols);
    match shown.iter().position(|(sc, _)| *sc == c) {
        Some(at) if at + 1 < shown.len() && shown[at].1.is_some() => EDGE + BAR,
        _ => 0.0,
    }
}

/// Where a column's bar handle goes, from the body's left edge: in the rail's own gutter, in the margin after the last column, or in the
/// gap between the stage and the rail after it.
fn bar_x(cols: &[(Vec<usize>, Option<f32>); 3], c: usize) -> String {
    let shown = shown(cols);
    let Some(at) = shown.iter().position(|(sc, _)| *sc == c) else { return "0px".into() };
    let end = format!("root.c{c}x + root.c{c}w");
    if at + 1 == shown.len() {
        format!("{end} + {}px", ((MARGIN_RIGHT - BAR) / 2.0).floor())
    } else if shown[at].1.is_some() {
        format!("{end} - {BAR}px")
    } else {
        format!("{end} + {}px", ((COLUMN_GAP - BAR) / 2.0).floor())
    }
}

/// The room a bar's hit area takes before and after its handle, so it covers the whole gutter from the cards to what comes next.
fn bar_room(cols: &[(Vec<usize>, Option<f32>); 3], c: usize) -> (f32, f32) {
    let shown = shown(cols);
    let Some(at) = shown.iter().position(|(sc, _)| *sc == c) else { return (0.0, 0.0) };
    if at + 1 == shown.len() {
        let before = ((MARGIN_RIGHT - BAR) / 2.0).floor();
        (before, MARGIN_RIGHT - BAR - before)
    } else if shown[at].1.is_some() {
        (EDGE, EDGE)
    } else {
        let before = ((COLUMN_GAP - BAR) / 2.0).floor();
        (before, COLUMN_GAP - BAR - before)
    }
}

fn col_w(cols: &[(Vec<usize>, Option<f32>); 3], c: usize) -> String {
    let shown = shown(cols);
    shown.iter().find(|(sc, _)| *sc == c).map_or("0px".into(), |(_, w)| width_of(*w, &shown))
}

fn sum_heights(cards: &[CardPlace], list: &[usize]) -> String {
    if list.is_empty() {
        return "0px".into();
    }
    let parts: Vec<String> = list.iter().map(|&i| format!("({p}.visible ? {p}.preferred-height + {GAP}px : 0px)", p = cards[i].piece.id)).collect();
    format!("max(0px, {} - {GAP}px)", parts.join(" + "))
}

/// A column's height from its cards' size hints: a QVBoxLayout column adds them up, then the stage card (the only one that
/// stretches) takes what that leaves over. A card's hint is its height plus its out property hint-extra, if it has one.
fn sum_hints(cards: &[CardPlace], list: &[usize]) -> String {
    if list.is_empty() {
        return "0px".into();
    }
    let parts: Vec<String> = list.iter().map(|&i| {
        let p = &cards[i].piece;
        let more = if p.iface.outs.iter().any(|o| o == "hint-extra") { format!(" + {}.hint-extra", p.id) } else { String::new() };
        format!("({id}.visible ? {id}.preferred-height{more} + {GAP}px : 0px)", id = p.id)
    }).collect();
    format!("max(0px, {} - {GAP}px)", parts.join(" + "))
}

/// What a card inherits from Card that a plugin may set through its props.
const CARD_PROPS: &[&str] = &["enabled", "blocked", "idle", "tag", "tag-detail"];

fn aliases(piece: &Piece) -> String {
    let mut out = format!("    in-out property {id}-visible <=> {id}.visible;\n", id = piece.id);
    // A card also takes the properties it inherits from Card, so a plugin can switch its card off or show a tag
    let inherited = if piece.iface.card { CARD_PROPS } else { &[] };
    for p in piece.iface.props.iter().map(String::as_str).chain(inherited.iter().copied().filter(|p| !piece.iface.props.iter().any(|d| d == p))) {
        out.push_str(&format!("    in-out property {}-{p} <=> {}.{p};\n", piece.id, piece.id));
    }
    for p in &piece.iface.outs {
        out.push_str(&format!("    out property {}-{p} <=> {}.{p};\n", piece.id, piece.id));
    }
    for c in &piece.iface.callbacks {
        out.push_str(&format!("    callback {}-{c} <=> {}.{c};\n", piece.id, piece.id));
    }
    out
}

/// A piece that is only made when it's shown, in the Cameras window's pop-up, where nothing can alias it: its import, its properties
/// and callbacks on the window (by the same names an alias has) and the element that hands them on.
fn handed_on(piece: &Piece) -> (String, String, String) {
    let id = &piece.id;
    // Slint's own types are in lower case, so a capital is one of the plugin's structs, which goes by a name of the piece's here
    let mut structs = std::collections::BTreeSet::new();
    let mut typed = |text: &str| -> String {
        let mut out = String::new();
        for word in text.split_inclusive(|c: char| !c.is_alphanumeric()) {
            if word.starts_with(char::is_uppercase) {
                structs.insert(word.trim_end_matches(|c: char| !c.is_alphanumeric()).to_string());
                out.push_str(id);
            }
            out.push_str(word);
        }
        out
    };
    let (mut props, mut element) = (String::new(), format!("        if root.cameras-editing: {id}C {{\n"));
    for p in &piece.iface.props {
        let Some(kind) = piece.iface.types.get(p) else { continue };
        props.push_str(&format!("    in property <{}> {id}-{p};\n", typed(kind)));
        element.push_str(&format!("            {p}: root.{id}-{p};\n"));
    }
    for c in &piece.iface.callbacks {
        let args = piece.iface.args.get(c).map_or("", String::as_str);
        let names: Vec<String> = (0..args.split(',').filter(|a| !a.trim().is_empty()).count()).map(|i| format!("a{i}")).collect();
        let names = names.join(", ");
        props.push_str(&format!("    callback {id}-{c}({});\n", typed(args)));
        element.push_str(&format!("            {c}({names}) => {{ root.{id}-{c}({names}); }}\n"));
    }
    element.push_str("        }\n");
    let structs: String = structs.iter().map(|s| format!(", {s} as {id}{s}")).collect();
    (format!("import {{ {} as {id}C{structs} }} from {};\n", piece.component, quote(&piece.file)), props, element)
}

/// Whether a card is drawn once into a layer of its own and reused until something in it changes. Every card but the preview's: its
/// picture changes with every frame, and everything in a layer with it would be drawn again each time.
fn caches(card: &CardPlace) -> bool {
    !card.fold_key.starts_with("preview/")
}

/// Where card i sits in each mode: its column and the card above it there.
fn card_element(i: usize, card: &CardPlace, cards: &[CardPlace], cols: &[[(Vec<usize>, Option<f32>); 3]; 3]) -> String {
    let id = &card.piece.id;
    let place = |m: usize| -> (usize, Option<usize>) {
        for (c, (list, _)) in cols[m].iter().enumerate() {
            if let Some(at) = list.iter().position(|&k| k == i) {
                return (c, at.checked_sub(1).map(|a| list[a]));
            }
        }
        (0, None)
    };
    let x = mode_expr(|m| format!("root.c{}x", place(m).0));
    let w = mode_expr(|m| format!("root.card{}w", place(m).0));
    let y = mode_expr(|m| match place(m) {
        (c, None) => format!("(root.hold{c} - root.s{c})"),
        (_, Some(prev)) => {
            let p = &cards[prev].piece.id;
            format!("({p}.y + ({p}.visible ? {p}.height + {GAP}px : 0px))")
        }
    });
    let everywhere = if card.all_cameras.is_empty() || !card.piece.iface.card { String::new() } else { format!("                all-cameras: root.several-cameras ? {} : \"\";\n", telescope_core::controls::text(&card.all_cameras)) };
    let extra = if card.region == Region::Center { mode_expr(|m| format!("root.extra{}", place(m).0)) } else { "0px".into() };
    let cache = if caches(card) { "                cache-rendering-hint: true;\n" } else { "" };
    // The stage's card isn't one of the cards the Card order dialog lists
    let reorderable = if card.region == Region::Center || !card.piece.iface.card { "" } else { "                reorderable: true;\n" };
    format!(
        "            {id} := {id}C {{\n                x: {x};\n                y: {y};\n                width: {w};\n                height: self.preferred-height + {extra};\n                fold-key: root.card-folds ? {key} : \"\";\n                hue: Theme.plugin-hue({cat});\n{reorderable}{everywhere}{cache}            }}\n",
        key = quote(&card.fold_key),
        cat = quote(&card.category),
    )
}

const FRAME_TOP: &str = r#"
export component TelescopeWindow inherits Window {
    in property <string> window-title: "Telescope";
    in property <string> start-text;
    // Translators' short form of the start button, for a narrow window
    in property <string> start-short;
    // What the start button's tooltip says while it stops more than one stream
    in property <string> start-tip;
    in property <string> start-tip-detail;
    in property <bool> streaming;
    in property <bool> start-enabled: true;
    in property <[BannerData]> banners;
    // Those that came while the pointer was on the tiles or the top of the cards, where a strip more would move or cover it: they stand under the cards
    in property <[BannerData]> late-banners;
    out property <length> tiles-top: tiles-row.y;
    // The ones that lie over the preview (PICTURE_BANNERS)
    in property <[BannerData]> picture-banners;
    in property <[TileData]> tiles;
    in property <[image]> tile-thumbs;
    // The last status in full, for a screen reader: the status bar shows a running stream by its camera alone
    in property <string> spoken-status;
    in property <string> status;
    in property <string> status-kind: "status_dim";
    // Why a key did nothing, for a few seconds in the status's place
    in property <string> said;
    // Set from `status` when it is the streaming sentence: the camera and the size it names
    in property <string> status-camera;
    in property <string> status-size;
    // What the shown stream reports, which the window turns into the bar's own pins (bar.rs): the frame rate and throughput as text and a tone
    in property <string> fps: "-";
    in property <string> fps-tone;
    in property <string> fps-tip;
    in property <string> net: "-";
    in property <string> net-tone;
    // The status bar's pins as bar.rs placed them, and what folded
    in property <[BarPin]> bar-pins;
    in property <int> bar-left-folded;
    in property <length> bar-left-chip-x;
    in property <int> bar-right-folded;
    in property <length> bar-right-chip-x;
    in property <length> bar-status-x: Theme.u(8);
    in property <length> bar-status-room;
    in property <bool> bar-status-shown: true;
    // What is on (whats_on.rs), and whether several cameras stream
    in property <[OnEntry]> on-chips;
    in property <[OnEntry]> on-rows;
    in property <string> on-count;
    in property <string> on-camera;
    in property <int> on-split;
    in property <bool> several-cameras;
    callback on-opening;
    public function open-whats-on() { footer.open-whats-on(); }
    callback on-switched(string, bool);
    callback on-picked(string);
    callback on-hidden;
    // What bar.rs needs to lay the pins out: the bar's width, the room at its edges and between pins, and the chip's width
    out property <length> bar-width: root.width;
    out property <length> bar-pad: Theme.u(8);
    out property <length> bar-gap: Theme.u(8);
    out property <length> bar-chip: Theme.u(14);
    out property <length> bar-free: footer.least;
    out property <bool> bar-word-cut: footer.word-cut;
    changed bar-free => { root.bar-resized(); }
    callback bar-resized;
    callback bar-pin-measured(string, length, length);
    callback bar-drag-started(string);
    callback bar-drag-moved(string, length);
    callback bar-drag-ended(string);
    callback bar-nudged(string, bool);
    callback bar-unpin(string);
    // The Card order dialog (card-order.slint): its rows, how many each rail has, whether a restart is waiting and what the bar says, and what
    // the person does in it
    in property <[OrderRow]> order-rows;
    in property <int> order-left-count;
    in property <int> order-right-count;
    in property <bool> order-pending;
    in property <string> order-note;
    in property <bool> order-confirming;
    callback order-moved(string, int, int);
    callback order-reset;
    callback order-revert;
    callback order-restart;
    out property <float> order-bar-room: card-order.bar-room;
    public function open-card-order() { card-order.open(); }
    // Edit buttons (edit-buttons.slint): the parts of the bars that are on screen, and what the person does with them
    in property <[EditPart]> edit-parts;
    in property <int> edit-hidden-count;
    in property <string> edit-hidden-text;
    callback edit-toggled(string);
    callback edit-dragged(string, string, length);
    callback edit-nudged(string, bool);
    callback edit-show-all;
    callback edit-done;
    public function open-edit-buttons() { edit-buttons.open(); }
    public function leave-edit-buttons() { edit-buttons.leave(); }
    callback start-clicked;
    callback settings-clicked;
    callback plugins-clicked;
    // The Cameras window (cameras.slint): its places, the one whose list is open and what it lists, and what the person does in it
    in property <[CameraPlace]> camera-places;
    in property <int> camera-columns: 2;
    in property <int> camera-picking: -1;
    in property <[CameraChoice]> camera-choices;
    // The joined picture's editor is up in place of the grid: its title, what goes out meanwhile, and whether the button puts it on
    in property <bool> cameras-editing;
    in property <string> picture-title;
    in property <string> picture-status;
    in property <bool> picture-unseen;
    in property <bool> picture-changed;
    in property <string> picture-show-text;
    in property <bool> picture-can-show;
    // How big a place's picture is drawn
    out property <length> camera-picture-width: cameras.picture-width;
    out property <length> camera-picture-height: cameras.picture-height;
    callback cameras-clicked;
    callback cameras-closed;
    callback camera-pick(int);
    callback camera-picked(int, string);
    callback camera-add(int);
    callback camera-start(int);
    callback camera-set-up(int);
    callback camera-remove(int);
    callback camera-swap(int, int);
    in property <bool> cameras-can-add;
    callback cameras-more;
    callback camera-send(int);
    callback camera-join(int);
    callback picture-edit;
    callback picture-back;
    callback picture-show;
    public function open-cameras() { cameras.open(); }
    public function close-cameras() { cameras.close(); }
    // The question about more virtual cameras, over whatever is up
    in property <string> slots-text;
    callback slots-answered(bool);
    public function ask-slots() { slots-ask.open(); }
    // Closing without a tray while something would be lost
    in property <string> quit-text;
    callback quit-answered(bool);
    public function ask-quit() { quit-ask.open(); }
    callback banner-action(string, int);
    callback banner-dismissed(string);
    callback banner-closed(string);
    callback tile-focus(string);
    callback tile-stop(string);
    callback tile-layout(int);
    // A key pressed (or let go) anywhere in the window, before the focused control: true takes it (Plugin::on_key)
    callback key(KeyEvent, bool, bool) -> bool;
    // Host::copy_text, through a hidden TextInput's copy()
    public function copy-text(text: string) {
        clipboard.text = text;
        clipboard.select-all();
        clipboard.copy();
    }
    // Host::clipboard_text: what the hidden box pastes from the clipboard
    public function paste-text() -> string {
        clipboard.text = "";
        clipboard.paste();
        return clipboard.text;
    }
    out property <int> mode: root.width >= {three}px ? 0 : root.width >= {two}px ? 1 : 2;
    in-out property <length> scroll0;
    in-out property <length> scroll1;
    in-out property <length> scroll2;
    in-out property <bool> bar0;
    in-out property <bool> bar1;
    in-out property <bool> bar2;
    property <length> body-top: 60px + banner-area.preferred-height + tiles-row.preferred-height;
    property <length> view-h: max(0px, root.height - 40px - body-top - 32px - late-banner-area.preferred-height);
    property <length> body-w: max(0px, root.width - {margin_sum}px);
    out property <length> content-height: max(col0-full, max(col1-full, col2-full));
    // False for a card shown on its own (the card scenes), which doesn't fold
    in property <bool> card-folds: true;
    out property <length> view-top: body-top + 16px;
    out property <length> view-height: view-h;
    out property <length> late-height: late-banner-area.preferred-height;

    init => {
        WindowBox.width = self.width;
        WindowBox.height = self.height;
        TopBar.missing = bar-missing;
        TopBar.bare = short-of-room;
        TopBar.short = short-of-labels;
        TopBar.icons = short-of-words;
    }
    changed width => { WindowBox.width = self.width; root.bar-resized(); }
    changed height => { WindowBox.height = self.height; }
    // Where the focus goes when a text box lets go of it: the scope all the window's keys pass through
    public function focus-home() { keys.focus(); }
    property <int> given-back: KeyFocus.given-back;
    changed given-back => { keys.focus(); }

    title: window-title;
    in property <image> app-icon;
    icon: app-icon;
    preferred-width: 1380px;
    preferred-height: 900px;
    in property <length> least-width: 560px;
    in property <length> least-height: 520px;
    // Never narrower than the header bar, or the start button at its end goes off the edge (header buttons and larger text widen it)
    out property <length> narrowest: max(least-width, bar-row.min-width + bar-hidden - (TopBar.short ? 0px : bar-squeeze) - (TopBar.icons ? 0px : bar-collapse + bar-tighten) - (TopBar.bare ? 0px : bar-words));
    // What the bar needs with everything but bar-words in full. It doesn't follow what is showing, so showing less can't undo itself
    property <length> in-full: bar-row.preferred-width + bar-saving - bar-give + (TopBar.short ? bar-squeeze : 0px) + (TopBar.icons ? bar-tighten : 0px) - (TopBar.bare ? 0px : bar-words);
    // The words on Sources, Settings, Plugins and Cameras go before anything else gives way (the half pixel keeps a rounded sum from flipping them back)
    property <bool> short-of-room: root.mode == 2 || root.width < in-full + bar-give + bar-words - (TopBar.bare ? 0px : 0.5px);
    // Then gaps close and long labels shorten first. Buttons lose their words only when that and a shorter source name aren't enough
    property <bool> short-of-labels: root.width < in-full;
    property <bool> short-of-words: root.width < in-full - bar-squeeze - bar-label;
    changed short-of-room => { TopBar.bare = self.short-of-room; }
    changed short-of-labels => { TopBar.short = self.short-of-labels; }
    changed short-of-words => { TopBar.icons = self.short-of-words; }
    min-width: narrowest;
    min-height: least-height;
    background: Theme.ground;
    default-font-family: Theme.font;
    default-font-size: Theme.body;
    clipboard := TextInput { visible: false; width: 0px; height: 0px; }
"#;

const HEADER: &str = r#"
    Announce { x: 0; y: 0; says: root.spoken-status; }
    keys := FocusScope {
        x: 0;
        y: 0;
        width: root.width;
        height: root.height;
        focus-on-click: false;
        focus-on-tab-navigation: false;
        init => { self.focus(); }
        capture-key-pressed(e) => { root.key(e, false, TextInputInterface.text-input-focused) ? accept : reject }
        capture-key-released(e) => { root.key(e, true, TextInputInterface.text-input-focused) ? accept : reject }
    Rectangle {
        x: 0;
        y: 0;
        width: root.width;
        height: Theme.u(30);
        // Like the cards: every picture of the preview draws the whole window again
        cache-rendering-hint: true;
        background: Theme.chrome;
        EditRoom { bar: "bar:header"; }
        // The parts bring the gaps between them
        bar-row := HorizontalLayout {
            padding-left: {margin_left}px;
            padding-right: Theme.pad;
            padding-top: Theme.u(4);
            padding-bottom: Theme.u(4);
            // Every control is centred on the bar's height by a layout of its own: a y in a layout is ignored
            VerticalLayout {
                alignment: center;
                HorizontalLayout {
                    // Header widgets keep their own width, like Qt's header row; the gap takes the rest
{left}                }
            }
            // Takes all the spare room, so nothing that can shrink grows
            Rectangle { horizontal-stretch: 100000; }
            VerticalLayout {
                alignment: center;
                HorizontalLayout {
{right}                }
            }
            VerticalLayout {
                alignment: center;
                settings-slot := ButtonSlot {
                    part: "settings";
                    name: @tr("Settings");
                    stays: @tr("The way back here when the other buttons are hidden.");
                    before: Theme.u(6);
                    settings-button := HeaderIconButton {
                        icon: Icons.v-gear;
                        text: @tr("Settings");
                        collapsed: TopBar.bare;
                        tip-detail: @tr("Pick the look and language and set up keyboard shortcuts.");
                        clicked => { root.settings-clicked(); }
                    }
                }
            }
            VerticalLayout {
                alignment: center;
                plugins-slot := ButtonSlot {
                    part: "plugins";
                    name: @tr("Plugins");
                    worded: !TopBar.bare;
                    before: Theme.u(6);
                    folds: TopBar.bare ? 0px : plugins-button.word-room;
                    plugins-button := HeaderIconButton {
                        icon: Icons.plug;
                        text: @tr("Plugins");
                        collapsed: TopBar.bare;
                        tip-detail: @tr("Add cards and features and switch off those you don't use.");
                        clicked => { root.plugins-clicked(); }
                    }
                }
            }
            VerticalLayout {
                alignment: center;
                cameras-slot := ButtonSlot {
                    part: "cameras";
                    name: @tr("Cameras");
                    worded: !TopBar.bare;
                    before: Theme.u(6);
                    folds: TopBar.bare ? 0px : cameras-button.word-room;
                    cameras-button := HeaderIconButton {
                        icon: Icons.grid;
                        text: @tr("Cameras");
                        collapsed: TopBar.bare;
                        tip-detail: @tr("Choose what goes to each virtual camera and stream several at the same time.");
                        clicked => { root.cameras-clicked(); }
                    }
                }
            }
            VerticalLayout {
                alignment: center;
                start-slot := ButtonSlot {
                    part: "start";
                    name: root.start-text;
                    stays: @tr("It's how you stop and how you see that you're live.");
                    shortcut: "streaming.start_stop";
                    before: Theme.u(6);
                    horizontal-stretch: 10000000;
                    start-button := StartButton {
                        text: start-text;
                        short-text: start-short;
                        narrow: root.mode == 2;
                        tip: start-tip;
                        tip-detail: start-tip-detail;
                        streaming: root.streaming;
                        shortcut: "streaming.start_stop";
                        enabled: start-enabled;
                        glow: {glow};
                        clicked => { root.start-clicked(); }
                    }
                }
            }
        }
    }
    banner-area := BannerArea {
        margin-left: {margin_left}px;
        x: 0;
        y: 60px;
        width: root.width;
        height: self.preferred-height;
        // Between the bars, with some of the cards still in sight
        cap: max(120px, root.height - 100px - 120px);
        banners: root.banners;
        action(key, i) => { root.banner-action(key, i); }
        dismissed(key) => { root.banner-dismissed(key); }
        closed(key) => { root.banner-closed(key); }
    }
    tiles-row := StreamTiles {
        margin-left: {margin_left}px;
        x: 0;
        y: 60px + banner-area.preferred-height;
        width: root.width;
        height: self.preferred-height;
        tiles: root.tiles;
        thumbs: root.tile-thumbs;
        focus-requested(id) => { root.tile-focus(id); }
        stop-requested(id) => { root.tile-stop(id); }
        layout-picked(i) => { root.tile-layout(i); }
    }
    late-banner-area := BannerArea {
        margin-left: {margin_left}px;
        x: 0;
        y: root.height - 40px - 16px - self.height;
        width: root.width;
        height: self.preferred-height;
        cap: banner-area.cap;
        banners: root.late-banners;
        action(key, i) => { root.banner-action(key, i); }
        dismissed(key) => { root.banner-dismissed(key); }
        closed(key) => { root.banner-closed(key); }
    }
"#;

// A Flickable and not a clipping Rectangle: Slint's Tab skips whatever a plain clip hides, so the cycle would be only the
// controls in view and change with the scroll. A Flickable's clip still lets the focus in (it is told to scroll the
// column through Reveal). It never moves itself: the viewport is as big as the view and the columns scroll by `scroll{c}`.
const BODY_TOP: &str = r#"
    Flickable {
        x: {margin_left}px;
        y: body-top + 16px;
        // The window's right margin too, where the last column's scrollbar sits
        width: body-w + {margin_right}px;
        height: view-h;
        interactive: false;
        viewport-width: self.width;
        viewport-height: self.height;
        TouchArea {
            scroll-event(e) => {
                if (self.mouse-x >= root.c2x && root.c2w > 0) {
                    root.scroll2 = clamp(root.s2 - e.delta-y, 0px, max(0px, root.col2-full - root.view-h));
                } else if (self.mouse-x >= root.c1x && root.c1w > 0) {
                    root.scroll1 = clamp(root.s1 - e.delta-y, 0px, max(0px, root.col1-full - root.view-h));
                } else {
                    root.scroll0 = clamp(root.s0 - e.delta-y, 0px, max(0px, root.col0-full - root.view-h));
                }
                accept
            }
"#;

/// Over the top edge of the preview's card and after every card, so opening one moves nothing under the mouse.
const PICTURE_BANNERS: &str = r#"            picture-banner-area := BannerArea {
                margin-left: Theme.u(4);
                margin-right: Theme.u(4);
                x: {preview}.x;
                y: {preview}.y;
                width: {preview}.width;
                height: self.preferred-height;
                visible: {preview}.visible;
                banners: root.picture-banners;
                action(key, i) => { root.banner-action(key, i); }
                dismissed(key) => { root.banner-dismissed(key); }
                closed(key) => { root.banner-closed(key); }
            }
"#;

const BODY_BOTTOM: &str = r#"        }
        ColumnScrollbar { x: root.bar0x - root.bar0-before; before: root.bar0-before; after: root.bar0-after; height: root.view-h; visible: root.bar0 && root.c0w > 0; content: root.col0-full; viewport: root.view-h; offset <=> root.scroll0; }
        ColumnScrollbar { x: root.bar1x - root.bar1-before; before: root.bar1-before; after: root.bar1-after; height: root.view-h; visible: root.bar1 && root.c1w > 0; content: root.col1-full; viewport: root.view-h; offset <=> root.scroll1; }
        ColumnScrollbar { x: root.bar2x - root.bar2-before; before: root.bar2-before; after: root.bar2-after; height: root.view-h; visible: root.bar2 && root.c2w > 0; content: root.col2-full; viewport: root.view-h; offset <=> root.scroll2; }
    }
    footer := Footer {
        cache-rendering-hint: true;
        x: 0;
        y: root.height - 40px;
        width: root.width;
        status: root.status;
        status-kind: root.status-kind;
        said: root.said;
        status-shown: root.bar-status-shown;
        status-x: root.bar-status-x;
        status-room: root.bar-status-room;
        pins: root.bar-pins;
        left-folded: root.bar-left-folded;
        left-chip-x: root.bar-left-chip-x;
        right-folded: root.bar-right-folded;
        right-chip-x: root.bar-right-chip-x;
        pin-measured(id, w, plain) => { root.bar-pin-measured(id, w, plain); }
        drag-started(id) => { root.bar-drag-started(id); }
        drag-moved(id, x) => { root.bar-drag-moved(id, x); }
        drag-ended(id) => { root.bar-drag-ended(id); }
        pin-nudged(id, right) => { root.bar-nudged(id, right); }
        unpin(id) => { root.bar-unpin(id); }
        on-chips: root.on-chips;
        on-rows: root.on-rows;
        on-count: root.on-count;
        on-camera: root.on-camera;
        on-split: root.on-split;
        on-opening => { root.on-opening(); }
        on-switched(id, on) => { root.on-switched(id, on); }
        on-picked(id) => { root.on-picked(id); }
        on-hidden => { root.on-hidden(); }
    }
    }
    card-order := CardOrderDialog {
        x: 0;
        y: 0;
        width: root.width;
        height: root.height;
        rows: root.order-rows;
        left-count: root.order-left-count;
        right-count: root.order-right-count;
        pending: root.order-pending;
        note: root.order-note;
        confirming: root.order-confirming;
        moved(name, side, at) => { root.order-moved(name, side, at); }
        reset => { root.order-reset(); }
        revert => { root.order-revert(); }
        restart => { root.order-restart(); }
    }
    cameras := CamerasDialog {
        x: 0;
        y: 0;
        width: root.width;
        height: root.height;
        places: root.camera-places;
        columns: root.camera-columns;
        picking: root.camera-picking;
        choices: root.camera-choices;
        editing: root.cameras-editing;
        picture-title: root.picture-title;
        picture-status: root.picture-status;
        picture-unseen: root.picture-unseen;
        picture-changed: root.picture-changed;
        picture-show-text: root.picture-show-text;
        picture-can-show: root.picture-can-show;
        pick(i) => { root.camera-pick(i); }
        picked(i, id) => { root.camera-picked(i, id); }
        add(i) => { root.camera-add(i); }
        start(i) => { root.camera-start(i); }
        set-up(i) => { root.camera-set-up(i); }
        remove(i) => { root.camera-remove(i); }
        swap(a, b) => { root.camera-swap(a, b); }
        can-add: root.cameras-can-add;
        more => { root.cameras-more(); }
        send(i) => { root.camera-send(i); }
        join(i) => { root.camera-join(i); }
        picture-edit => { root.picture-edit(); }
        picture-back => { root.picture-back(); }
        picture-show => { root.picture-show(); }
        closed => { root.cameras-closed(); }
{editor}    }
    slots-ask := AskOver {
        x: 0;
        y: 0;
        width: root.width;
        height: root.height;
        title: @tr("Set up more virtual cameras");
        text: root.slots-text;
        yes: @tr("OK");
        over: cameras.up;
        over-x: cameras.frame-x;
        over-y: cameras.frame-y;
        over-w: cameras.frame-w;
        over-h: cameras.frame-h;
        answered(yes) => { root.slots-answered(yes); }
    }
    quit-ask := AskOver {
        x: 0;
        y: 0;
        width: root.width;
        height: root.height;
        title: @tr("Quit Telescope?");
        text: root.quit-text;
        yes: @tr("Quit");
        over: cameras.up;
        over-x: cameras.frame-x;
        over-y: cameras.frame-y;
        over-w: cameras.frame-w;
        over-h: cameras.frame-h;
        answered(yes) => { root.quit-answered(yes); }
    }
    edit-buttons := EditButtons {
        x: 0;
        y: 0;
        width: root.width;
        height: root.height;
        parts: root.edit-parts;
        hidden-count: root.edit-hidden-count;
        hidden-text: root.edit-hidden-text;
        view-top: root.view-top;
        view-height: root.view-height;
{clear}        toggled(id) => { root.edit-toggled(id); }
        dragged(id, what, x) => { root.edit-dragged(id, what, x); }
        nudged(id, right) => { root.edit-nudged(id, right); }
        show-all => { root.edit-show-all(); }
        reorder => { root.open-card-order(); }
        done => { root.edit-done(); }
    }
    // Last, so a tooltip draws over everything
    TipLayer { }
    PeekLayer { }
    Voice { }
}
"#;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::slint_source::scan;
    use slint_interpreter::{ComponentHandle, Value};

    const STAGE: &str = r#"
import { Card } from "@ui-kit/ui-kit.slint";
export component Stage inherits Card {
    in property <string> words;
    callback poked(int);
    title: "Stage";
    Text { text: words; height: 50px; }
}
"#;

    const HINTED: &str = r#"
import { Card } from "@ui-kit/ui-kit.slint";
export component Hinted inherits Card {
    out property <length> hint-extra: 16px;
    title: "Hinted";
    Text { text: "x"; height: 50px; }
}
"#;

    #[test]
    fn a_plugins_own_words_never_become_part_of_the_document() {
        i_slint_backend_testing::init_no_event_loop();
        let info = telescope_core::plugin::PluginInfo { name: "one".into(), title: "One".into(), ..Default::default() };
        let mut wrong = Vec::new();
        for title in ["{ 1 + 1 }", "{ nonsense", "}", "a \\\\ b"] {
            let source = STAGE.replace("title: \"Stage\"", &format!("title: \"{title}\""));
            let ui = telescope_core::ui::UiSpec { source: telescope_core::ui::SlintSource::Text(source), component: "Stage".into(), props: serde_json::json!({}) };
            let (place, file) = crate::window::card_place(&info, &telescope_core::ui::CardSpec { ui, region: "right".into() }, "p0");
            let mut panels = Panels::default();
            panels.place(Region::Right, 0, false, "sound");
            let doc = window(&[place], &panels, &[], None);
            let built = crate::compile::compile("window.slint", &doc, vec![file], "TelescopeWindow").map(|_| ());
            if built.is_err() || !doc.contains(&format!("\"one/{title}\"")) {
                wrong.push(format!("title {title:?}: {built:?}"));
            }
        }
        for group in ["{ 1 + 1 }", "a\\{b", "\u{202e}", "\0"] {
            let (piece, file) = piece("s0", "plugins/one/settings-a.slint", "Stage", STAGE);
            let doc = settings(1, None, None, &[SectionPlace { piece, tab: 0, footer: None, hue: Some(group.into()) }]);
            if let Err(e) = crate::compile::compile("settings.slint", &doc, vec![file], "TelescopeSettings") {
                wrong.push(format!("section colour {group:?}: {e}"));
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    #[test]
    fn every_card_takes_its_plugins_group_colour() {
        let (piece, _) = piece("p0", "plugins/one/card.slint", "Stage", STAGE);
        let cards = vec![CardPlace { piece, region: Region::Right, fold_key: "one/Stage".into(), category: "sound".into(), all_cameras: String::new() }];
        let doc = window(&cards, &Panels::default(), &[], None);
        assert!(doc.contains("hue: Theme.plugin-hue(\"sound\");"), "{doc}");
    }

    #[test]
    fn every_card_but_the_previews_is_drawn_into_a_cached_layer() {
        i_slint_backend_testing::init_no_event_loop();
        let (other, f0) = piece("p0", "plugins/one/card.slint", "Stage", STAGE);
        let (preview, f1) = piece("p1", "plugins/preview/card.slint", "Stage", STAGE);
        let cards = vec![
            CardPlace { piece: other, region: Region::Right, fold_key: "one/Stage".into(), category: "sound".into(), all_cameras: String::new() },
            CardPlace { piece: preview, region: Region::Center, fold_key: "preview/Stage".into(), category: "preview".into(), all_cameras: String::new() },
        ];
        let mut panels = Panels::default();
        panels.place(Region::Right, 0, false, "sound");
        panels.place(Region::Center, 1, false, "preview");
        let doc = window(&cards, &panels, &[], None);
        let block = |id: &str| doc.split(&format!("{id} := {id}C {{")).nth(1).and_then(|r| r.split("            }").next()).unwrap_or_else(|| panic!("{id} in {doc}")).to_string();
        assert!(block("p0").contains("cache-rendering-hint: true;"), "{doc}");
        assert!(!block("p1").contains("cache-rendering-hint"), "{doc}");
        crate::compile::compile("window.slint", &doc, vec![f0, f1], "TelescopeWindow").unwrap_or_else(|e| panic!("{e}\n{doc}"));
    }

    #[test]
    fn a_stage_card_takes_what_its_size_hint_adds_and_a_rails_card_doesnt() {
        i_slint_backend_testing::init_no_event_loop();
        let height = |region: Region| {
            let (p0, f0) = piece("p0", "plugins/one/card.slint", "Hinted", HINTED);
            let cards = vec![CardPlace { piece: p0, region, fold_key: "one/Hinted".into(), category: "preview".into(), all_cameras: String::new() }];
            let mut panels = Panels::default();
            panels.place(region, 0, false, "preview");
            let text = window(&cards, &panels, &[], None);
            let def = crate::compile::compile("window.slint", &text, vec![f0], "TelescopeWindow").unwrap_or_else(|e| panic!("{e}\n{text}"));
            let win = def.create().unwrap();
            win.set_global_callback("Folds", "is-folded", |_| Value::Bool(false)).unwrap();
            win.window().set_size(slint::LogicalSize::new(1300.0, 40.0)); // shorter than the card: nothing to fill
            match win.get_property("content-height").unwrap() { Value::Number(n) => n, v => panic!("{v:?}") }
        };
        assert_eq!(height(Region::Center) - height(Region::Right), 16.0);
    }

    fn piece(id: &str, file: &str, component: &str, text: &str) -> (Piece, (String, String)) {
        (Piece { id: id.into(), file: file.into(), component: component.into(), iface: scan(text, component) }, (file.into(), text.into()))
    }

    #[test]
    fn the_window_changes_mode_at_the_widths_the_layout_names() {
        i_slint_backend_testing::init_no_event_loop();
        let text = window(&[], &Panels::default(), &[], None);
        let def = crate::compile::compile("window.slint", &text, vec![], "TelescopeWindow").unwrap_or_else(|e| panic!("{e}\n{text}"));
        let win = def.create().unwrap();
        win.set_global_callback("Folds", "is-folded", |_| Value::Bool(false)).unwrap();
        let mode = |width: f32| {
            win.window().set_size(slint::LogicalSize::new(width, 800.0));
            win.get_property("mode").unwrap()
        };
        let (three, two) = (WIDTH_THREE_COL, WIDTH_TWO_COL);
        assert_eq!((three, two), (1300.0, 900.0));
        for (width, want) in [(1400.0, 0.0), (three, 0.0), (three - 1.0, 1.0), (two, 1.0), (two - 1.0, 2.0), (600.0, 2.0)] {
            assert_eq!(mode(width), Value::Number(want), "at {width}");
        }
    }

    const WIDE_BUTTON: &str = r#"
export component Wide inherits Rectangle {
    width: 420px;
    height: 30px;
}
"#;

    #[test]
    fn the_window_never_gets_narrower_than_its_top_bar() {
        i_slint_backend_testing::init_no_event_loop();
        let (p0, f0) = piece("p0", "plugins/a/header.slint", "Wide", WIDE_BUTTON);
        let text = window(&[], &Panels::default(), &[HeaderPlace { name: "a".into(), title: "A".into(), piece: p0, right: true, own_slots: false }], None);
        let def = crate::compile::compile("window.slint", &text, vec![f0], "TelescopeWindow").unwrap_or_else(|e| panic!("{e}\n{text}"));
        let win = def.create().unwrap();
        win.set_global_callback("Folds", "is-folded", |_| Value::Bool(false)).unwrap();
        win.set_property("start-text", Value::String("Start streaming".into())).unwrap();
        win.set_property("start-short", Value::String("Start".into())).unwrap();
        let Value::Number(narrowest) = win.get_property("narrowest").unwrap() else { panic!("a length") };
        assert!(narrowest > 560.0, "the wide header widens it: {narrowest}");
        win.window().set_size(slint::LogicalSize::new(narrowest as f32, 800.0));
        i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(50)); // the gaps close up
        let start = i_slint_backend_testing::ElementHandle::find_by_element_id(&win, "TelescopeWindow::start-button").next().unwrap();
        let right = start.absolute_position().x + start.size().width;
        assert!(right <= narrowest as f32 + 0.5, "the start button ends at {right}, inside {narrowest}");
    }

    #[test]
    fn a_narrow_window_stacks_every_card_in_one_column_the_stage_first() {
        i_slint_backend_testing::init_no_event_loop();
        let (p0, f0) = piece("p0", "plugins/a/card.slint", "Stage", STAGE);
        let (p1, f1) = piece("p1", "plugins/b/card.slint", "Stage", STAGE);
        let (p2, f2) = piece("p2", "plugins/c/card.slint", "Stage", STAGE);
        let place = |piece, region, name: &str| CardPlace { piece, region, fold_key: format!("{name}/Stage"), category: "preview".into(), all_cameras: String::new() };
        let cards = vec![place(p0, Region::Left, "a"), place(p1, Region::Center, "b"), place(p2, Region::Right, "c")];
        let mut panels = Panels::default();
        panels.place(Region::Left, 0, false, "preview");
        panels.place(Region::Center, 1, false, "preview");
        panels.place(Region::Right, 2, false, "preview");
        let text = window(&cards, &panels, &[], None);
        let def = crate::compile::compile("window.slint", &text, vec![f0, f1, f2], "TelescopeWindow").unwrap_or_else(|e| panic!("{e}\n{text}"));
        let win = def.create().unwrap();
        win.set_global_callback("Folds", "is-folded", |_| Value::Bool(false)).unwrap();
        win.window().set_size(slint::LogicalSize::new(700.0, 800.0));
        assert_eq!(win.get_property("mode").unwrap(), Value::Number(2.0));
        assert_eq!(panels.columns(Mode::One).map(|c| c.0), [vec![1, 0, 2], vec![], vec![]]);
        let at = |id: &str| {
            let e = i_slint_backend_testing::ElementHandle::find_by_element_id(&win, &format!("TelescopeWindow::{id}")).next().unwrap();
            let p = e.absolute_position();
            (p.x, p.y)
        };
        let (b, a, c) = (at("p1"), at("p0"), at("p2"));
        assert!(b.0 == a.0 && a.0 == c.0, "one column: {a:?} {b:?} {c:?}");
        assert!(b.1 < a.1 && a.1 < c.1, "the stage, then left, then right: {a:?} {b:?} {c:?}");
    }

    #[test]
    fn the_gaps_around_the_scroll_bars_are_one_width_and_the_margins_are_equal() {
        i_slint_backend_testing::init_no_event_loop();
        let (p0, f0) = piece("p0", "plugins/a/card.slint", "Stage", STAGE);
        let (p1, f1) = piece("p1", "plugins/b/card.slint", "Stage", STAGE);
        let (p2, f2) = piece("p2", "plugins/c/card.slint", "Stage", STAGE);
        let place = |piece, region, name: &str| CardPlace { piece, region, fold_key: format!("{name}/Stage"), category: "preview".into(), all_cameras: String::new() };
        let cards = vec![place(p0, Region::Left, "a"), place(p1, Region::Center, "b"), place(p2, Region::Right, "c")];
        let mut panels = Panels::default();
        panels.place(Region::Left, 0, false, "preview");
        panels.place(Region::Center, 1, false, "preview");
        panels.place(Region::Right, 2, false, "preview");
        let text = window(&cards, &panels, &[], None);
        let def = crate::compile::compile("window.slint", &text, vec![f0, f1, f2], "TelescopeWindow").unwrap_or_else(|e| panic!("{e}\n{text}"));
        let win = def.create().unwrap();
        win.set_global_callback("Folds", "is-folded", |_| Value::Bool(false)).unwrap();
        let edges = |id: &str| {
            let e = i_slint_backend_testing::ElementHandle::find_by_element_id(&win, &format!("TelescopeWindow::{id}")).next().unwrap();
            (e.absolute_position().x, e.absolute_position().x + e.size().width)
        };
        let num = |name: &str| match win.get_property(name).unwrap() { Value::Number(n) => n as f32, v => panic!("{name}: {v:?}") };
        for width in [1300.0_f32, 1700.0] {
            win.window().set_size(slint::LogicalSize::new(width, 800.0));
            for bars in [false, true] {
                for c in 0..3 {
                    win.set_property(&format!("bar{c}"), Value::Bool(bars)).unwrap();
                }
                let (left, stage, right) = (edges("p0"), edges("p1"), edges("p2"));
                // The left bar sits in the column's gutter with the same small gap each side, to the cards and to the stage; the stage is a column gap from the right column
                let bar = num("bar0x") + 17.0;
                assert_eq!(bar - left.1, 3.0, "left cards to the left bar at {width}");
                assert_eq!(stage.0 - (bar + 11.0), 3.0, "left bar to the stage at {width}");
                assert_eq!(right.0 - stage.1, 17.0, "stage to the right cards at {width}");
                // Every gap across the window is 17: with the right bar's handle or without it, the handle has the same 2 px to the cards and to the window's edge
                assert_eq!(left.0, 17.0);
                assert_eq!(width - right.1, 17.0, "right margin at {width}, bars {bars}");
                let handle = num("bar2x") + 17.0;
                assert_eq!(handle - right.1, 3.0, "right cards to the right bar at {width}");
                assert_eq!(width - (handle + 11.0), 3.0, "right bar to the window's edge at {width}");
                // And the hit area is the whole gutter: from the cards to what comes next
                assert_eq!((num("bar0-before"), num("bar0-after")), (3.0, 3.0));
                assert_eq!((num("bar2-before"), num("bar2-after")), (3.0, 3.0));
            }
        }
    }

    #[test]
    fn cards_find_their_column_in_every_mode_and_reach_the_shell_by_name() {
        i_slint_backend_testing::init_no_event_loop();
        let camera = include_str!("../ui/cards/camera.slint");
        let (p0, f0) = piece("p0", "plugins/camera_control/card.slint", "CameraCard", camera);
        let (p1, f1) = piece("p1", "plugins/stage/card.slint", "Stage", STAGE);
        let cards = vec![
            CardPlace { piece: p0, region: Region::Right, fold_key: "camera_control/Camera".into(), category: "camera".into(), all_cameras: String::new() },
            CardPlace { piece: p1, region: Region::Center, fold_key: "stage/Stage".into(), category: "preview".into(), all_cameras: String::new() },
        ];
        let mut panels = Panels::default();
        panels.place(Region::Right, 0, false, "camera");
        panels.place(Region::Center, 1, false, "preview");
        let text = window(&cards, &panels, &[], None);
        let def = crate::compile::compile("window.slint", &text, vec![f0, f1], "TelescopeWindow").unwrap_or_else(|e| panic!("{e}\n{text}"));
        let win = def.create().unwrap();
        win.set_global_callback("Folds", "is-folded", |_| Value::Bool(false)).unwrap();
        win.window().set_size(slint::LogicalSize::new(1300.0, 900.0));
        let num = |name: &str| match win.get_property(name).unwrap() { Value::Number(n) => n, v => panic!("{name}: {v:?}") };
        assert_eq!(num("mode"), 0.0);
        // Three columns: the stage takes what the right column leaves, narrower than the Qt render since the margins and column gap are 17 now
        assert_eq!(num("c1x"), 0.0);
        assert_eq!(num("c1w"), 837.0);
        assert_eq!(num("c2x"), 854.0);
        win.set_property("p1-words", Value::String("hello".into())).unwrap();
        let got = std::rc::Rc::new(std::cell::RefCell::new(0.0));
        let g = got.clone();
        win.set_callback("p1-poked", move |a| { if let Value::Number(n) = a[0] { *g.borrow_mut() = n; } Value::Void }).unwrap();
        win.invoke("p1-poked", &[Value::Number(3.0)]).unwrap();
        assert_eq!(*got.borrow(), 3.0);
        win.window().set_size(slint::LogicalSize::new(560.0, 900.0));
        assert_eq!(num("mode"), 2.0);
        assert_eq!(num("c0w"), 526.0);
        // The scrollbar's room is always kept: the cards are the same width whether or not the bar is up
        let narrow = num("card0w");
        win.set_property("bar0", Value::Bool(true)).unwrap();
        assert_eq!(num("card0w"), narrow, "a bar appearing doesn't narrow the column");
        win.set_property("bar0", Value::Bool(false)).unwrap();
        assert_eq!(num("card0w"), narrow);
        assert_eq!(narrow, 526.0, "the last column's bar is in the margin, so its cards take the column");
    }
}

/// A settings section as the settings window places it.
#[derive(Clone, Debug)]
pub struct SectionPlace {
    pub piece: Piece,
    /// Index into the tabs.
    pub tab: usize,
    pub footer: Option<Piece>,
    /// The plugin's category, for sections that are cards: their icon takes its hue like the main window's cards.
    pub hue: Option<String>,
}

/// The settings window's document: tabs in order (plugins_tab is the index of the Plugins tab, if shown) and every
/// plugin's sections on them. The General tab (general_tab) ends with the Reset card, which is the shell's own.
pub fn settings(tabs: usize, plugins_tab: Option<usize>, general_tab: Option<usize>, sections: &[SectionPlace]) -> String {
    let mut out = String::from("import { Theme, Icons, Folds, Reveal, TextField, CommandWords, WindowBox, KeyFocus, Answers, TipLayer, Voice, Tips, Motion, Unfold, StartArt, PictureArt } from \"@ui-kit/ui-kit.slint\";\n");
    out.push_str("import { Ask } from \"shell/ask.slint\";\n");
    out.push_str("import { SettingsNav, ScrollPage, SettingsLayout, ResultsList, PluginsPanel, DownloadBanner, NavTab, Result, GroupView, UpdateRowView, ResetSettings } from \"shell/settings.slint\";\n");
    out.push_str("import { RestartBar } from \"shell/restart-bar.slint\";\n");
    let mut imported = Vec::new();
    for piece in sections.iter().flat_map(|s| std::iter::once(&s.piece).chain(s.footer.as_ref())) {
        let line = format!("import {{ {} as {}C }} from {};\n", piece.component, piece.id, quote(&piece.file));
        if !imported.contains(&line) {
            imported.push(line.clone());
            out.push_str(&line);
        }
    }
    out.push_str("export { Folds, Theme, Reveal, CommandWords, WindowBox, KeyFocus, Answers, Tips, Motion, StartArt, PictureArt }\n");
    out.push_str(SETTINGS_TOP);
    for t in 0..tabs {
        out.push_str(&format!("    in-out property page{t}-offset <=> page{t}.offset;\n    out property page{t}-height <=> page{t}.height;\n    out property page{t}-range <=> page{t}.range;\n"));
    }
    for s in sections {
        out.push_str(&format!("    out property <length> {id}-top: {id}.y;\n    out property <length> {id}-tall: {id}.height;\n", id = s.piece.id));
    }
    for piece in sections.iter().flat_map(|s| std::iter::once(&s.piece).chain(s.footer.as_ref())) {
        out.push_str(&aliases(piece));
    }
    out.push_str(SETTINGS_KEYS);
    out.push_str(SETTINGS_RAIL);
    for t in 0..tabs {
        let footers: Vec<&Piece> = sections.iter().filter(|s| s.tab == t).filter_map(|s| s.footer.as_ref()).collect();
        let footer_h = if Some(t) == plugins_tab {
            "((root.bar-tall + 10px) * footer-fold.lands) + (64px * download-fold.lands)".to_string()
        } else {
            footers.iter().map(|f| format!("({}.preferred-height + 10px)", f.id)).chain(std::iter::once("0px".to_string())).collect::<Vec<_>>().join(" + ")
        };
        out.push_str(&format!(
            "    page{t} := ScrollPage {{\n        x: 260px;\n        y: 53px;\n        width: root.width - 276px;\n        height: root.height - 69px - {footer_h};\n        visible: !root.searching && root.current == {t};\n        index: {t};\n"));
        for s in sections.iter().filter(|s| s.tab == t) {
            let hue = s.hue.as_ref().map(|c| format!("hue: Theme.plugin-hue({}); ", quote(c))).unwrap_or_default();
            out.push_str(&format!("        {} := {}C {{ {hue}}}\n", s.piece.id, s.piece.id));
        }
        if Some(t) == plugins_tab {
            out.push_str(PLUGINS_PANEL);
        }
        if Some(t) == general_tab {
            out.push_str("        ResetSettings {\n            hue: Theme.accent;\n            reset-all => { root.reset-all(); }\n        }\n");
        }
        out.push_str("    }\n");
        if Some(t) == plugins_tab {
            out.push_str(&format!(
                "    if footer-fold.lands > 0 && !root.searching && root.current == {t}: RestartBar {{\n        x: 260px;\n        y: root.height - (16px + self.height) * footer-fold.lands;\n        width: min(root.width - 284px, SettingsLayout.content-max);\n        amount: footer-fold.lands;\n        init => {{ root.bar-tall = self.height; }}\n        changed height => {{ root.bar-tall = self.height; }}\n        open: root.footer-shown;\n        note: root.footer-note;\n        restart => {{ root.restart(); }}\n        revert => {{ root.revert(); }}\n    }}\n"));
            out.push_str(&format!(
                "    if download-fold.lands > 0 && !root.searching && root.current == {t}: DownloadBanner {{\n        x: 260px;\n        y: root.height - 16px - (root.bar-tall + 10px) * footer-fold.lands - self.height;\n        width: min(root.width - 284px, SettingsLayout.content-max);\n        amount: download-fold.lands;\n        title: root.download-title;\n        percent: root.download-percent;\n        error: root.download-error;\n        detail: root.download-detail;\n    }}\n"));
        }
        let mut below = String::from("root.height - 16px");
        for f in footers.iter().rev() {
            out.push_str(&format!(
                "    {id} := {id}C {{\n        x: 260px;\n        y: {below} - self.preferred-height;\n        width: min(root.width - 284px, SettingsLayout.content-max);\n        visible: !root.searching && root.current == {t};\n    }}\n", id = f.id));
            below = format!("{}.y - 10px", f.id);
        }
    }
    out.push_str(SETTINGS_BOTTOM.trim_end().strip_suffix('}').unwrap_or(SETTINGS_BOTTOM));
    out.push_str("    }\n    TipLayer { }\n    Voice { }\n}\n");
    out
}

const SETTINGS_TOP: &str = r#"
export component TelescopeSettings inherits Window {
    in property <[NavTab]> tabs;
    in-out property <int> current;
    in property <string> page-title;
    in-out property <string> query;
    in property <bool> searching;
    in property <[Result]> results;
    in-out property <int> result;
    init => {
        WindowBox.width = self.width;
        WindowBox.height = self.height;
    }
    changed width => { WindowBox.width = self.width; }
    changed height => { WindowBox.height = self.height; }
    // A page that goes out of sight with the pointer still over a control must take that control's tooltip with it
    changed current => { Tips.dismiss(); }
    changed searching => { Tips.dismiss(); }
    // Where the focus goes when a text box lets go of it: the scope all the window's keys pass through
    public function focus-home() { keys.focus(); }
    property <int> given-back: KeyFocus.given-back;
    changed given-back => { keys.focus(); }
    in property <string> results-note;
    in property <string> results-empty;
    callback key(KeyEvent, bool, bool) -> bool;
    callback query-changed(string);
    callback step(int);
    callback open-result(int);
    callback open-current;
    callback leave;
    callback tab-picked(int);
    in property <[GroupView]> groups;
    in property <bool> all-on-enabled;
    in property <string> empty-note;
    in property <bool> narrowed;
    in-out property <string> plugin-query;
    in-out property <int> plugin-filter;
    in property <bool> footer-shown;
    in property <string> footer-note;
    // How tall the restart bar is, which grows with a long note
    property <length> bar-tall: Theme.u(27);
    // A pack download's banner (the vision pack's): its name, how far it is (-1: not known) and what went wrong
    in property <bool> download-shown;
    in property <string> download-title;
    in property <int> download-percent: -1;
    in property <string> download-error;
    in property <string> download-detail;
    download-fold := Unfold { open: root.download-shown; open-for: Motion.reflow-open; close-for: Motion.reflow-close; }
    // The restart bar opening and shutting, and the plugins page giving up its room as it goes
    footer-fold := Unfold { open: root.footer-shown; open-for: Motion.reflow-open; close-for: Motion.reflow-close; }
    in property <bool> has-added;
    in property <[UpdateRowView]> update-rows;
    callback plugin-switched(string, bool);
    callback plugin-removed(string);
    callback plugin-reviewed(string);
    callback remove-pack;
    callback update-switched(string, bool);
    callback open-url(string);
    callback all-on;
    callback show-all;
    callback plugins-filter-changed;
    callback install;
    callback open-folder;
    callback open-docs;
    callback restart;
    callback revert;
    callback reset-all;
    in property <bool> asking;
    in property <string> ask-title;
    in property <string> ask-text;
    in property <string> ask-yes;
    in property <bool> ask-danger;
    in property <bool> ask-info;
    callback answered(bool);
    in property <bool> flashing;
    in property <length> flash-x;
    in property <length> flash-y;
    in property <length> flash-w;
    in property <length> flash-h;
    public function focus-search() { search.focus-all(); }

    title: @tr("Settings");
    in property <image> app-icon;
    icon: app-icon;
    preferred-width: 940px;
    preferred-height: 680px;
    in property <length> least-width: 720px;
    in property <length> least-height: 480px;
    min-width: least-width;
    min-height: least-height;
    background: Theme.ground;
    default-font-family: Theme.font;
    default-font-size: Theme.body;
"#;

/// Holds everything in the window, so plugins hear a key before the control with focus, as in the main window.
const SETTINGS_KEYS: &str = r#"    keys := FocusScope {
        x: 0;
        y: 0;
        width: root.width;
        height: root.height;
        focus-on-click: false;
        focus-on-tab-navigation: false;
        init => { self.focus(); }
        capture-key-pressed(e) => { root.key(e, false, TextInputInterface.text-input-focused) ? accept : reject }
        capture-key-released(e) => { root.key(e, true, TextInputInterface.text-input-focused) ? accept : reject }
        // An Escape nothing inside took (a dialog, a menu, a box being typed in); one held down from closing those isn't for the window
        key-pressed(e) => {
            if (e.text == Key.Escape && !e.repeat) { root.leave(); return accept; }
            reject
        }
"#;

const SETTINGS_RAIL: &str = r#"    Rectangle {
        x: 0;
        y: 0;
        width: 236px;
        height: root.height;
        background: Theme.chrome;
        search := TextField {
            x: 10px;
            y: 14px;
            width: 215px;
            text <=> root.query;
            placeholder: @tr("Search settings");
            label: @tr("Search settings");
            wraps: true;
            has-icon: true;
            icon: Icons.search;
            clearable: true;
            edited(t) => { root.query-changed(t); }
            step(d) => { root.step(d); }
            accepted => { root.open-current(); }
        }
        SettingsNav {
            x: 10px;
            y: 54px;
            width: 215px;
            height: root.height - 54px;
            tabs: root.tabs;
            current <=> root.current;
            picked(i) => { root.tab-picked(i); }
        }
    }
    Text {
        x: 260px;
        y: 18px;
        width: root.width - 276px;
        height: 23px;
        text: root.page-title;
        font-family: Theme.font;
        font-size: 19px; // 14pt, which Qt draws at 19
        font-weight: 600;
        color: Theme.ink;
        vertical-alignment: center;
        accessible-role: text;
    }
"#;

const PLUGINS_PANEL: &str = r#"        PluginsPanel {
            groups: root.groups;
            all-on-enabled: root.all-on-enabled;
            empty-note: root.empty-note;
            narrowed: root.narrowed;
            query <=> root.plugin-query;
            filter <=> root.plugin-filter;
            has-added: root.has-added;
            update-rows: root.update-rows;
            switched(name, on) => { root.plugin-switched(name, on); }
            removed(name) => { root.plugin-removed(name); }
            reviewed(name) => { root.plugin-reviewed(name); }
            remove-pack => { root.remove-pack(); }
            update-switched(id, on) => { root.update-switched(id, on); }
            open-url(u) => { root.open-url(u); }
            all-on => { root.all-on(); }
            show-all => { root.show-all(); }
            filter-changed => { root.plugins-filter-changed(); }
            install => { root.install(); }
            open-folder => { root.open-folder(); }
            open-docs => { root.open-docs(); }
        }
"#;

const SETTINGS_BOTTOM: &str = r#"    ResultsList {
        x: 260px;
        y: 53px;
        width: min(root.width - 276px, SettingsLayout.content-max);
        height: root.height - 69px;
        visible: root.searching;
        results: root.results;
        current <=> root.result;
        note: root.results-note;
        empty: root.results-empty;
        opened(i) => { root.open-result(i); }
    }
    if root.flashing: Rectangle {
        x: root.flash-x;
        y: root.flash-y;
        width: root.flash-w;
        height: root.flash-h;
        border-radius: 9px;
        border-width: 1px;
        border-color: Theme.accent;
    }
    if root.asking: Ask {
        width: root.width;
        height: root.height;
        title: root.ask-title;
        text: root.ask-text;
        yes: root.ask-yes;
        danger: root.ask-danger;
        info: root.ask-info;
        answered(yes) => { root.answered(yes); }
    }
}
"#;
