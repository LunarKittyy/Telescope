//! STYLE.md's rules, checked: every kit widget says its kind, and cards outside the kit don't draw controls of their own.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

fn kit() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn crates() -> PathBuf {
    kit().join("..")
}

/// The kinds STYLE.md lists in its table: the backticked name that starts each row.
fn listed_kinds() -> Vec<String> {
    let guide = std::fs::read_to_string(kit().join("STYLE.md")).expect("STYLE.md");
    let table = guide.split("## Control kinds").nth(1).expect("a Control kinds section");
    let table = table.split("\n## ").next().unwrap();
    table.lines().filter_map(|l| l.strip_prefix("| `")).filter_map(|l| l.split('`').next()).map(str::to_string).collect()
}

fn slint_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for e in entries.flatten() {
        let p = e.path();
        if p.is_dir() {
            let name = p.file_name().unwrap().to_string_lossy().to_string();
            if name != "target" && name != "ui-kit" {
                slint_files(&p, out);
            }
        } else if p.extension().is_some_and(|x| x == "slint") {
            out.push(p);
        }
    }
}

#[test]
fn every_exported_widget_says_its_kind() {
    let kinds = listed_kinds();
    assert!(kinds.len() > 10, "STYLE.md lists its kinds: {kinds:?}");
    let mut missing = Vec::new();
    let mut used = std::collections::BTreeSet::new();
    let mut files: Vec<_> = std::fs::read_dir(kit().join("ui/widgets")).unwrap().flatten().map(|e| e.path()).collect();
    files.sort();
    let texts: Vec<String> = files.iter().map(|f| std::fs::read_to_string(f).unwrap()).collect();
    let exported: Vec<&str> = texts.iter().flat_map(|t| t.lines()).filter_map(|l| l.strip_prefix("export component ")?.split(|c: char| !c.is_alphanumeric()).next()).collect();
    for (file, text) in files.iter().zip(&texts) {
        // Split at every top-level declaration; an exported component's block runs to the next one
        let mut blocks: Vec<(String, String)> = Vec::new();
        for line in text.lines() {
            let starts = line.starts_with("export ") || line.starts_with("component ") || line.starts_with("global ") || line.starts_with("struct ");
            if starts {
                blocks.push((line.to_string(), String::new()));
            }
            if let Some(b) = blocks.last_mut() {
                b.1.push_str(line);
                b.1.push('\n');
            }
        }
        for (head, body) in blocks {
            let Some(rest) = head.strip_prefix("export component ") else { continue };
            let name = rest.split(|c: char| !c.is_alphanumeric()).next().unwrap();
            match body.split("control-kind: \"").nth(1).and_then(|k| k.split('"').next()) {
                Some(kind) if kinds.iter().any(|k| k == kind) => {
                    used.insert(kind.to_string());
                }
                Some(kind) => missing.push(format!("{}: {name} says kind \"{kind}\", which STYLE.md doesn't list", file.display())),
                // Built on another of the kit's widgets, it has that one's
                None if exported.iter().any(|kit| rest.starts_with(&format!("{name} inherits {kit} "))) => {}
                None => missing.push(format!("{}: {name} has no control-kind", file.display())),
            }
        }
    }
    assert!(missing.is_empty(), "{}", missing.join("\n"));
    let unused: Vec<_> = kinds.iter().filter(|k| !used.contains(*k)).collect();
    assert!(unused.is_empty(), "STYLE.md lists kinds no widget says: {unused:?}");
}

/// Where a card still draws its own control (a bordered Rectangle or a TouchArea), by file: (borders, touch areas). These
/// are what's left to move into the kit, one card at a time; the numbers may only go down. A new file isn't on the list.
const OWN_CONTROLS: &[(&str, usize, usize)] = &[
    ("audio/ui/microphone.slint", 0, 1),
    ("effects/ui/composite_editor.slint", 7, 4),
    ("effects/ui/parts.slint", 1, 1),
    ("link/ui/connection.slint", 1, 1),
    ("shell/ui/ask.slint", 0, 1),
    ("shell/ui/cards/onboarding.slint", 1, 0),
    ("shell/ui/cards/preview.slint", 1, 1),
    ("shell/ui/frame.slint", 1, 1),
    ("shell/ui/preview.slint", 2, 1),
    ("shell/ui/settings.slint", 1, 4),
    ("system/ui/mcp.slint", 1, 1),
    ("system/ui/shortcuts.slint", 1, 2),
    ("system/ui/updates.slint", 0, 1),
];

/// (lines that give a Rectangle a border, TouchArea elements) in a card's .slint file.
fn own_controls(text: &str) -> (usize, usize) {
    let borders = text.lines().filter(|l| l.split_once("border-width:").is_some_and(|(_, v)| !v.trim_start().starts_with('0'))).count();
    let touches = text.matches("TouchArea {").count();
    (borders, touches)
}

#[test]
fn cards_outside_the_kit_draw_no_controls_of_their_own() {
    let mut files = Vec::new();
    slint_files(&crates(), &mut files);
    assert!(files.len() > 20, "found the cards' files");
    let allowed: BTreeMap<&str, (usize, usize)> = OWN_CONTROLS.iter().map(|(f, b, t)| (*f, (*b, *t))).collect();
    let mut problems = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for file in files {
        let rel = file.strip_prefix(crates()).unwrap().to_string_lossy().replace('\\', "/");
        let (borders, touches) = own_controls(&std::fs::read_to_string(&file).unwrap());
        seen.insert(rel.clone());
        let (b, t) = allowed.get(rel.as_str()).copied().unwrap_or((0, 0));
        if borders > b || touches > t {
            problems.push(format!("{rel} draws {borders} bordered boxes and {touches} touch areas of its own (allowed {b} and {t}): use a kit widget or add a kind to the kit"));
        }
        if borders < b || touches < t {
            problems.push(format!("{rel} is down to {borders} and {touches}: lower its numbers in OWN_CONTROLS (was {b} and {t})"));
        }
    }
    for f in allowed.keys() {
        assert!(seen.contains(*f), "OWN_CONTROLS names {f}, which doesn't exist");
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

/// The fills STYLE.md lists under Sliders: the backticked names before the colon of each bullet.
fn listed_fills() -> Vec<String> {
    let guide = std::fs::read_to_string(kit().join("STYLE.md")).expect("STYLE.md");
    let section = guide.split("## Sliders").nth(1).expect("a Sliders section");
    let section = section.split("\n## ").next().unwrap();
    let mut out = Vec::new();
    for line in section.lines().filter(|l| l.starts_with("- `")) {
        let head = line.split(':').next().unwrap();
        out.extend(head.split('`').skip(1).step_by(2).filter(|n| n.chars().all(|c| c.is_ascii_lowercase())).map(str::to_string));
    }
    out
}

#[test]
fn cards_name_a_listed_fill_and_every_listed_fill_has_a_look() {
    let fills = listed_fills();
    assert!(fills.len() >= 11, "STYLE.md lists the fills: {fills:?}");
    let ramps = std::fs::read_to_string(kit().join("ui/widgets/fills.slint")).unwrap();
    for f in &fills {
        // plain is the card's colour, gradient and vibrance have their own stops, contrast its own component, the rest are greys
        let known = matches!(f.as_str(), "plain" | "gradient" | "vibrance" | "contrast") || ramps.contains(&format!("kind == \"{f}\""));
        assert!(known, "STYLE.md lists the fill {f}, which fills.slint doesn't draw");
    }
    let mut files = Vec::new();
    slint_files(&crates(), &mut files);
    for file in files {
        let text = std::fs::read_to_string(&file).unwrap();
        for part in text.split("fill:").skip(1) {
            // The strings in the value, as in `fill: i == 0 ? "gradient" : "plain";`
            let value = part.split(';').next().unwrap();
            for name in value.split('"').skip(1).step_by(2) {
                assert!(fills.iter().any(|f| f == name), "{} asks for the fill {name}, which STYLE.md doesn't list", file.display());
            }
        }
    }
}

#[test]
fn the_bundled_fonts_are_there_with_their_licence() {
    let theme = std::fs::read_to_string(kit().join("ui/theme.slint")).unwrap();
    let imports: Vec<&str> = theme.lines().filter_map(|l| l.strip_prefix("import \"fonts/")).filter_map(|l| l.split('"').next()).collect();
    assert_eq!(imports.len(), 4, "regular, medium, semibold and bold: {imports:?}");
    for f in imports {
        assert!(kit().join("ui/fonts").join(f).metadata().is_ok_and(|m| m.len() > 100_000), "{f} is bundled");
    }
    assert!(std::fs::read_to_string(kit().join("ui/fonts/OFL.txt")).unwrap().contains("SIL OPEN FONT LICENSE Version 1.1"));
}

/// The text between the braces that open at `open` (the index of a `{`) and close with it.
fn braced(text: &str, open: usize) -> &str {
    let mut depth = 0;
    for (i, c) in text[open..].char_indices() {
        match c {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return &text[open..open + i + 1];
                }
            }
            _ => {}
        }
    }
    &text[open..]
}

#[test]
fn a_lone_switch_in_a_rail_row_is_a_switch_row_that_carries_its_label() {
    let mut files = Vec::new();
    slint_files(&crates(), &mut files);
    let mut problems = Vec::new();
    for file in files {
        let text = std::fs::read_to_string(&file).unwrap();
        for (at, _) in text.match_indices("RailRow {") {
            let body = braced(&text, at + "RailRow ".len());
            let grouped = body.contains("HorizontalLayout") || body.contains("GridLayout") || body.contains("VerticalLayout");
            if body.matches("Switch {").count() == 1 && !grouped {
                problems.push(format!("{}: a RailRow holds one Switch on its own: use a SwitchRow, which carries the name beside the icon", file.display()));
            }
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

#[test]
fn a_lone_on_off_setting_is_a_switch_row_not_a_toggle_tile() {
    let mut files = Vec::new();
    slint_files(&crates(), &mut files);
    let mut problems = Vec::new();
    for file in files {
        let text = std::fs::read_to_string(&file).unwrap();
        for (at, _) in text.match_indices("RailRow {") {
            let body = braced(&text, at + "RailRow ".len());
            let tiles = body.matches("ToggleTile {").count();
            let grouped = body.contains("HorizontalLayout") || body.contains("GridLayout") || body.contains("VerticalLayout") || body.contains("Tiles {");
            if tiles == 1 && !grouped {
                problems.push(format!("{}: a RailRow holds one ToggleTile on its own: use a Switch in the row (ToggleTiles are for groups)", file.display()));
            }
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

/// Files outside the kit that may use the filled violet (`Theme.fill`): a step's done mark, which is a status and not a selection.
const FILLED: &[&str] = &["shell/ui/cards/onboarding.slint"];

#[test]
fn no_card_marks_a_selection_with_a_fill() {
    // A picked option is the thick outline in the card's colour over a muted inside (the kit's Segmented, ToggleTile and the rest), never
    // the filled violet that joined button pairs and the settings' tabs used to wear. Only the one filled button, in the kit, has it.
    let mut files = Vec::new();
    slint_files(&crates(), &mut files);
    let mut problems = Vec::new();
    for file in files {
        let rel = file.strip_prefix(crates()).unwrap().to_string_lossy().replace('\\', "/");
        let text = std::fs::read_to_string(&file).unwrap();
        if (text.contains("Theme.fill") || text.contains("Theme.surface-selected")) && !FILLED.contains(&rel.as_str()) {
            problems.push(format!("{rel} fills something with Theme.fill: mark a picked option with the kit's outline instead"));
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

fn source_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for e in entries.flatten() {
        let p = e.path();
        let name = p.file_name().unwrap().to_string_lossy().to_string();
        if p.is_dir() {
            if name != "target" && name != ".git" && name != "node_modules" {
                source_files(&p, out);
            }
        } else if p.extension().is_some_and(|x| ["slint", "rs", "py", "ps1", "toml"].iter().any(|k| x == *k)) {
            out.push(p);
        }
    }
}

#[test]
fn every_icon_file_is_used_and_no_two_are_the_same_drawing() {
    let icons = kit().join("ui/icons");
    let mut files: Vec<PathBuf> = std::fs::read_dir(&icons).unwrap().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "svg")).collect();
    files.sort();
    assert!(files.len() > 50, "{} icons", files.len());
    let mut sources = Vec::new();
    source_files(&crates().join(".."), &mut sources);
    let texts: Vec<String> = sources.iter().filter_map(|p| std::fs::read_to_string(p).ok()).collect();
    let mut orphans = Vec::new();
    let mut same: BTreeMap<Vec<u8>, Vec<String>> = BTreeMap::new();
    for file in &files {
        let stem = file.file_stem().unwrap().to_string_lossy().to_string();
        // An icon is used by its path (icons/name.svg in icons.slint) or by its name as a string (a plugin's icon, "v_stream")
        let (path, quoted) = (format!("icons/{stem}.svg"), format!("\"{stem}\""));
        if !texts.iter().any(|t| t.contains(&path) || t.contains(&quoted)) {
            orphans.push(stem.clone());
        }
        same.entry(std::fs::read(file).unwrap()).or_default().push(stem);
    }
    assert!(orphans.is_empty(), "icons nothing refers to, delete them or use them: {orphans:?}");
    let twins: Vec<_> = same.values().filter(|names| names.len() > 1).collect();
    assert!(twins.is_empty(), "byte-identical icons, keep one file per drawing: {twins:?}");
    // And icons.slint only names files that exist
    let table = std::fs::read_to_string(kit().join("ui/icons.slint")).unwrap();
    for part in table.split("icons/").skip(1) {
        let name = part.split('"').next().unwrap();
        assert!(icons.join(name).is_file(), "icons.slint names icons/{name}, which isn't there");
    }
}

/// Every .slint file of the kit and of the cards, with its path.
fn all_slint() -> Vec<(String, String)> {
    let mut files = Vec::new();
    slint_files(&crates(), &mut files);
    let mut kit_files = Vec::new();
    slint_files(&kit().join("ui"), &mut kit_files);
    files.extend(kit_files);
    files.sort();
    files.dedup();
    files.into_iter().map(|f| (f.display().to_string(), std::fs::read_to_string(&f).unwrap())).collect()
}

/// A motion is a spring that keeps its place and speed when it is given a new target (see STYLE.md, Motion). Nothing may build one that
/// doesn't chain: no `delay` (a retarget freezes the value for the delay, then it jumps on with its old speed), no curve on a number that
/// moves (`cubic-bezier`, `ease-*` restart from rest at every retarget), and no `snap` that a key sets (a key during a move cut it dead).
#[test]
fn no_animation_has_a_delay_a_restarting_curve_or_a_snap_from_a_key() {
    let mut problems = Vec::new();
    for (path, text) in all_slint() {
        for (n, line) in text.lines().enumerate() {
            let code = line.split("//").next().unwrap();
            let at = || format!("{path}:{}: {}", n + 1, line.trim());
            if code.contains("delay:") && !code.contains("property") {
                problems.push(format!("a delay: {}", at()));
            }
            if code.contains("cubic-bezier") || code.contains("easing: ease") || code.contains("easing: linear") {
                problems.push(format!("a curve that restarts at every retarget (use a spring): {}", at()));
            }
            if code.contains("snap:") && code.contains("quick") {
                // `quick` is what a key sets; the colours may follow it at once (Tone), places and sizes may not
                if !code.contains("Tone {") {
                    problems.push(format!("a snap that a key sets: {}", at()));
                }
            }
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

/// A stroked Path is fitted by Slint into its box less one stroke, offset by half of it, so a path whose viewbox is as big as its box is
/// drawn smaller than its numbers and off the pixel grid. In the kit, every Path that has a stroke and a viewbox says which way it is
/// fitted: its viewbox is the box less a stroke (written with `stroke`), or it widens its box by the stroke, or it says `fit: fill`.
#[test]
fn a_stroked_path_in_the_kit_is_fitted_on_purpose() {
    let mut problems = Vec::new();
    for (path, text) in all_slint() {
        if !path.contains("/ui-kit/ui/") {
            continue;
        }
        for (n, block) in text.split("Path {").enumerate().skip(1) {
            let body = block.split("\n    }\n").next().unwrap_or(block);
            let body = body.split("\n}\n").next().unwrap_or(body);
            if body.contains("stroke-width:") && body.contains("viewbox-width:") {
                let on_purpose = body.contains("Theme.stroke /") || body.contains("- Theme.stroke") || body.contains("ImageFit.fill") || body.contains("fitted:");
                if !on_purpose {
                    problems.push(format!("{path}: Path number {n} has a stroke and a viewbox of its own size; subtract the stroke from the viewbox (see widgets/stepper.slint) or say `fit: ImageFit.fill`, or write a `fitted:` comment in the Path saying why any scale will do"));
                }
            }
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

/// An icon that is part of a row or a control never carries a tooltip of its own: the row or control says it (a `Tip` inside an `Icon` would name the picture
/// instead of the thing). A bare icon that is the whole label gets its tip from the row, drawn beside the `Icon`, not inside it; a help mark (`Icons.help`) is its own control and may carry one.
#[test]
fn an_icon_takes_no_tooltip_of_its_own() {
    let mut files = Vec::new();
    slint_files(&crates(), &mut files);
    slint_files(&kit().join("ui"), &mut files);
    let mut problems = Vec::new();
    for file in files {
        let text = std::fs::read_to_string(&file).unwrap();
        let mut from = 0;
        while let Some(i) = text[from..].find("Icon {") {
            let at = from + i;
            from = at + 6;
            let before = text[..at].chars().next_back();
            if before.is_some_and(|c| c.is_alphanumeric() || c == '-') {
                continue;
            }
            let block = braced(&text, at + 5);
            // A help mark ("?") is the whole of what it is: its tip is its job
            if block.contains("Tip {") && !block.contains("Icons.help") {
                problems.push(file.display().to_string());
            }
        }
    }
    assert!(problems.is_empty(), "an Icon with a Tip inside: {problems:?}");
}

/// The .slint files with a pointer that moves with a button down that are not setting a value from it, and why; everything else dragged goes through the kit's `FineAxis` (Shift is a tenth as far).
const DRAGS_THAT_ARE_NOT_VALUES: &[(&str, &str)] = &[
    ("ui-kit/ui/widgets/button-slot.slint", "a pin is carried along the bar by the pointer in Edit buttons, it sets no number"),
    ("ui-kit/ui/widgets/menu.slint", "the pointer only hovers a row"),
    ("ui-kit/ui/widgets/pins.slint", "a pin is carried along the bar by the pointer, it sets no number"),
    ("ui-kit/ui/widgets/reorder.slint", "a row or a tile is carried to another place by the pointer, it sets no number"),
    ("ui-kit/ui/widgets/wheel.slint", "it reports Shift and the owner takes the pace from the same tenth (WHEEL_FINE in effects/src/editors.rs)"),
    ("ui-kit/ui/widgets/whats-on.slint", "the pointer only hovers a row"),
    ("effects/ui/composite_editor.slint", "Shift there already means stretch, and Alt crop"),
];

/// Whether a .slint file handles a pointer moving with a button down: a TouchArea's `moved` callback or a move pointer-event.
fn handles_drags(text: &str) -> bool {
    let moved = text.match_indices("moved =>").any(|(i, _)| !text[..i].chars().next_back().is_some_and(|c| c.is_alphanumeric() || c == '-'));
    moved || text.contains("PointerEventKind.move")
}

#[test]
fn everything_that_is_dragged_goes_through_the_kits_fine_handling() {
    let mut files = Vec::new();
    // The kit's own widgets too: slint_files leaves the kit out for the cards' checks
    slint_files(&crates(), &mut files);
    if let Ok(entries) = std::fs::read_dir(kit().join("ui/widgets")) {
        files.extend(entries.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "slint")));
    }
    // And the window's own pop-out, which is a Slint source inside a Rust file
    files.push(crates().join("shell/src/window.rs"));
    let skip: BTreeMap<&str, &str> = DRAGS_THAT_ARE_NOT_VALUES.iter().copied().collect();
    let mut problems = Vec::new();
    let mut dragged = 0;
    for file in files {
        let rel = file.canonicalize().unwrap().strip_prefix(crates().canonicalize().unwrap()).unwrap().to_string_lossy().replace('\\', "/");
        let text = std::fs::read_to_string(&file).unwrap();
        if !handles_drags(&text) {
            continue;
        }
        dragged += 1;
        if skip.contains_key(rel.as_str()) {
            continue;
        }
        if !text.contains("FineAxis") {
            problems.push(format!("{rel} handles a drag without FineAxis: Shift must make it a tenth as far (add one, or list it in DRAGS_THAT_ARE_NOT_VALUES with the reason)"));
        }
    }
    for f in skip.keys() {
        let text = std::fs::read_to_string(crates().join(f)).unwrap_or_else(|_| panic!("DRAGS_THAT_ARE_NOT_VALUES names {f}, which doesn't exist"));
        assert!(handles_drags(&text), "{f} no longer handles a drag: take it off DRAGS_THAT_ARE_NOT_VALUES");
    }
    assert!(dragged >= 10, "found the dragged controls: {dragged}");
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

#[test]
fn there_is_one_fine_factor_and_it_is_the_colour_wheels() {
    let fine = std::fs::read_to_string(kit().join("ui/widgets/fine.slint")).unwrap();
    assert!(fine.contains("out property <float> factor: 0.1;"), "Fine.factor is a tenth");
    let editors = std::fs::read_to_string(crates().join("effects/src/editors.rs")).unwrap();
    assert!(editors.contains("const WHEEL_FINE: f64 = 0.1;"));
    // No widget names a factor of its own: everything goes through Fine
    let mut files: Vec<_> = std::fs::read_dir(kit().join("ui/widgets")).unwrap().flatten().map(|e| e.path()).collect();
    files.sort();
    for file in files {
        if file.file_name().is_some_and(|n| n == "fine.slint") {
            continue;
        }
        let text = std::fs::read_to_string(&file).unwrap();
        for (i, line) in text.lines().enumerate() {
            let low = line.to_lowercase();
            assert!(!(low.contains("fine") && low.contains("0.1") && low.contains('*')), "{}:{}: a factor of its own: {line}", file.display(), i + 1);
        }
    }
}

/// The square tile behind an icon means a kind of source (see STYLE.md, One source and a kind of source): only Add a source's rows draw it.
#[test]
fn only_a_kind_of_source_has_a_tile_behind_its_icon() {
    let drawn: Vec<String> = all_slint().iter().flat_map(|(path, text)| {
        let mut part = "";
        text.lines().filter_map(move |line| {
            if let Some(name) = line.trim_start_matches("export ").strip_prefix("component ") {
                part = name.split_whitespace().next().unwrap_or(name);
            }
            (line.contains("Theme.system-tile(")).then(|| format!("{} {part}", path.replace('\\', "/").rsplit('/').next().unwrap()))
        }).collect::<Vec<_>>()
    }).collect();
    assert_eq!(drawn, ["connection.slint KindRow"], "one source is its coloured icon alone (SourceIcon)");
}

/// DialogFrame dims the window behind it (see STYLE.md, What floats over the window), and a second dimming on top of that would be twice as dark.
#[test]
fn only_the_dialog_and_edit_buttons_dim_what_is_behind_them() {
    let dims: Vec<String> = all_slint().into_iter().filter(|(_, text)| text.contains("Theme.scrim")).map(|(path, _)| path.replace('\\', "/").rsplit('/').next().unwrap().to_string()).collect();
    // Edit buttons lies over the cards and leaves the bars and the preview as they are
    assert_eq!(dims, ["edit-buttons.slint", "dialog.slint"]);
}

/// Every icon name v5.0.5 exported, so a user's Lua plugin card written against it still compiles
#[test]
fn icons_exported_in_v5_0_5_still_resolve() {
    const V5_0_5: &[&str] = &["battery", "battery-charging", "bell", "bolt", "bookmark", "camera", "check", "chevron", "chip", "colour", "copy", "crop", "download", "eye", "eyedropper", "eye-off", "focus", "framing", "heavy", "help", "image", "keyboard", "layout", "lock", "mic", "mirror", "monitor", "moon", "notes", "pencil", "phone", "photo", "plug", "plus", "pop-out", "qr", "reset", "search", "skeleton", "sliders", "snapshot", "sparkle", "stabilize", "stop", "sun", "thermometer", "torch", "trash", "upside-down", "usb", "v-alert", "v-battery", "v-battery-charging", "v-bell", "v-camera", "v-camera-off", "v-check", "v-close", "v-connection", "v-devices", "v-expand", "v-gear", "v-help", "video", "v-lenses", "v-mic", "v-mic-off", "v-play", "v-plus", "v-preset", "v-qr", "v-reset", "v-status", "v-stop", "v-stream", "v-thermometer", "v-transforms", "v-update", "v-usb", "v-wifi", "wifi", "x"];
    let table = std::fs::read_to_string(kit().join("ui/icons.slint")).unwrap();
    let missing: Vec<_> = V5_0_5.iter().filter(|n| !table.contains(&format!("out property <image> {n}:"))).collect();
    assert!(missing.is_empty(), "icons a v5.0.5 plugin could use are gone, alias them: {missing:?}");
}

/// Files whose rows are never hovered by a person: the specimen sheet draws rows only to be photographed for the design review.
const TIPLESS_FILES: &[&str] = &["shell/ui/specimen.slint"];

/// Rows that show a label and have no `tip:` of their own, as (file, label, why): each has a tooltip some other way.
const TIPLESS_ROWS: &[(&str, &str, &str)] =
    &[("shell/ui/settings.slint", "tile.title", "a plugin's row sits inside a Tip over the whole row, which carries its description, byline, badges and note")];

/// `text` with the comments blanked (strings are kept, so a URL's `//` stays).
fn without_comments(text: &str) -> String {
    let (mut out, mut in_string, mut chars) = (String::new(), false, text.chars().peekable());
    while let Some(c) = chars.next() {
        if in_string {
            out.push(c);
            if c == '\\' {
                out.extend(chars.next());
            } else if c == '"' {
                in_string = false;
            }
        } else if c == '"' {
            in_string = true;
            out.push(c);
        } else if c == '/' && chars.peek() == Some(&'/') {
            while chars.peek().is_some_and(|&n| n != '\n') {
                chars.next();
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// The properties an element sets itself (not what its children set), as (name, value), from the `{` at `open`.
fn own_properties(text: &str, open: usize) -> Vec<(String, String)> {
    let (mut depth, mut in_string, mut buf, mut out) = (0, false, String::new(), Vec::new());
    let mut chars = text[open..].chars();
    while let Some(c) = chars.next() {
        if in_string {
            buf.push(c);
            if c == '\\' {
                buf.extend(chars.next());
            } else if c == '"' {
                in_string = false;
            }
            continue;
        }
        match c {
            '"' => {
                in_string = true;
                buf.push(c);
            }
            '{' => {
                depth += 1;
                buf.clear();
            }
            '}' => {
                depth -= 1;
                buf.clear();
                if depth == 0 {
                    break;
                }
            }
            ';' if depth == 1 => {
                if let Some((name, value)) = buf.split_once(':') {
                    let name = name.trim();
                    if !name.is_empty() && name.chars().all(|c| c.is_ascii_lowercase() || c == '-') {
                        out.push((name.to_string(), value.trim().to_string()));
                    }
                }
                buf.clear();
            }
            _ if depth == 1 => buf.push(c),
            _ => {}
        }
    }
    out
}

/// A row that shows its label as text (a named RailRow, a SwitchRow, a component that inherits one) has a tooltip with a `tip:` line. A
/// `tip-detail:` alone never shows, so it doesn't count: a row without a tooltip next to rows that have one looks broken.
#[test]
fn every_row_that_shows_a_label_has_a_tooltip() {
    let mut files = Vec::new();
    slint_files(&crates(), &mut files);
    files.sort();
    let texts: Vec<(String, String)> = files
        .iter()
        .map(|f| (f.strip_prefix(crates()).unwrap().to_string_lossy().replace('\\', "/"), without_comments(&std::fs::read_to_string(f).unwrap())))
        .filter(|(rel, _)| !TIPLESS_FILES.contains(&rel.as_str()))
        .collect();
    // Components built on a row: name -> whether the component itself makes the row show its label
    let mut derived: BTreeMap<String, bool> = BTreeMap::new();
    for (_, text) in &texts {
        for (at, _) in text.match_indices(" inherits ") {
            let rest = &text[at + " inherits ".len()..];
            let base = rest.split(|c: char| !c.is_alphanumeric()).next().unwrap();
            if base == "RailRow" || base == "SwitchRow" || derived.contains_key(base) {
                let name = text[..at].rsplit(|c: char| !c.is_alphanumeric()).next().unwrap().to_string();
                let open = at + " inherits ".len() + base.len();
                let props = own_properties(text, open + text[open..].find('{').unwrap());
                let named = base != "RailRow" || props.iter().any(|(n, v)| n == "named" && v == "true") || derived.get(base) == Some(&true);
                derived.insert(name, named);
            }
        }
    }
    assert!(derived.contains_key("UrlRow"), "the scan sees components built on a row: {derived:?}");
    let (mut rows, mut problems) = (0, Vec::new());
    for (rel, text) in &texts {
        let mut names: Vec<&str> = vec!["RailRow", "SwitchRow"];
        names.extend(derived.keys().map(String::as_str));
        for name in names {
            let key = format!("{name} {{");
            for (at, _) in text.match_indices(&key) {
                if text[..at].chars().next_back().is_some_and(|c| c.is_alphanumeric() || c == '-') || text[..at].ends_with("inherits ") {
                    continue;
                }
                let props = own_properties(text, at + name.len() + 1);
                let get = |p: &str| props.iter().find(|(n, _)| n == p).map(|(_, v)| v.as_str());
                // A SwitchRow always names itself; a RailRow only when `named` (an icon alone shows its label as its tip already)
                let shows_label = match name {
                    "RailRow" => get("named") == Some("true"),
                    "SwitchRow" => true,
                    _ => derived[name] || get("named") == Some("true"),
                };
                if !shows_label || get("label").is_none_or(|l| l.is_empty() || l == "\"\"") {
                    continue;
                }
                rows += 1;
                if TIPLESS_ROWS.iter().any(|(f, l, _)| f == rel && Some(*l) == get("label")) {
                    continue;
                }
                if get("tip").is_none_or(|t| t.is_empty() || t == "\"\"") {
                    let line = text[..at].matches('\n').count() + 1;
                    problems.push(format!("{rel}:{line}: {name} {} has no tip", get("label").unwrap()));
                }
            }
        }
    }
    assert!(rows > 40, "the scan finds the rows ({rows})");
    assert!(problems.is_empty(), "rows that show a label need a `tip:` line (tip-detail alone never shows):\n{}", problems.join("\n"));
}
