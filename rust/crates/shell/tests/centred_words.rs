//! Words in the kit's boxes have their capitals on the box's middle, measured on pixels at the scales screens have.
use i_slint_core::item_tree::ItemRc;
use i_slint_core::items::{BasicBorderRectangle, BorderRectangle, ComplexText, Rectangle, SimpleText, TextInput};
use i_slint_core::window::WindowInner;
use i_slint_core::Brush;
use slint::ComponentHandle;
use std::ops::ControlFlow;
use telescope_shell::{compile, offscreen};

const DOC: &str = r##"
import { Theme, Word, Well, Button, Tag, TextField, NumberField, ChoiceField, Segmented, Switch, ToggleTile, KeyCaps, Slider, Jog, PinChip } from "@ui-kit/ui-kit.slint";
export component Test inherits Window {
    width: 400px;
    height: 800px;
    background: #000;
    VerticalLayout {
        padding: 8px;
        spacing: 8px;
        alignment: start;
        Button { text: "Button"; }
        Button { text: "Start"; role: "go"; height: 36px; font-size: Theme.body * 1.08; }
        HorizontalLayout { alignment: start; Tag { text: "Tag"; } }
        TextField { text: "Field"; }
        TextField { placeholder: "Placeholder"; }
        NumberField { value: "12"; }
        ChoiceField { items: ["Choice"]; current: 0; compact: true; }
        Segmented { items: ["One", "Two"]; }
        Switch { label: "Switch"; }
        ToggleTile { text: "Tile"; }
        KeyCaps { keys: ["Ctrl", "K"]; }
        Slider { fill: "threshold"; readout: "20%"; value: 20; label: "Bar"; }
        Jog { near-text: "Near"; far-text: "Far"; }
        Well { height: 36px; Word { x: Theme.u(4); text: "Empty"; ink: Theme.ink2; } }
        for size in [Theme.tiny, Theme.small, Theme.body, Theme.card-title]: Rectangle {
            height: 23px;
            background: #333;
            Word { text: "Word"; font-size: size; }
        }
        Rectangle {
            height: 32px;
            background: #333;
            Text { text: "Plain"; height: parent.height; vertical-alignment: center; font-family: Theme.font; font-size: Theme.body; }
        }
    }
}
"##;

fn place(item: &ItemRc) -> [f32; 4] {
    let g = item.geometry();
    let at = item.map_to_window(g.origin);
    [at.x, at.y, at.x + g.size.width, at.y + g.size.height]
}

/// Whether it's a box that shows.
fn is_box(item: &ItemRc) -> bool {
    let shows = |b: Brush| b.color().alpha() > 0;
    item.downcast::<Rectangle>().is_some_and(|r| shows(r.as_pin_ref().background()))
        || item.downcast::<BasicBorderRectangle>().is_some_and(|r| shows(r.as_pin_ref().background()))
        || item.downcast::<BorderRectangle>().is_some_and(|r| shows(r.as_pin_ref().background()))
}

/// Every text with a box around it, and how many pixels the middle of its capitals is below the box's middle.
fn offsets(ui: &slint_interpreter::ComponentInstance, scale: f32) -> Vec<(String, f32)> {
    let (mut words, mut boxes) = (Vec::new(), Vec::new());
    ItemRc::new_root(WindowInner::from_pub(ui.window()).component()).visit_descendants(|item| {
        let at = place(item);
        let text = item.downcast::<SimpleText>().map(|t| t.as_pin_ref().text()).or(item.downcast::<ComplexText>().map(|t| t.as_pin_ref().text())).or(item.downcast::<TextInput>().map(|t| t.as_pin_ref().text()));
        if is_box(item) && at[3] - at[1] < 50.0 {
            boxes.push(at);
        } else if let Some(text) = text.filter(|text| item.is_visible() && at[2] - at[0] >= 1.0 && !text.is_empty()) {
            words.push((item.clone(), text.to_string()));
        }
        ControlFlow::<()>::Continue(())
    });
    // Every text becomes an H, whose top and bottom are flat, and then goes: what changes between the two is ink
    macro_rules! set {
        ($field:ident, $to:expr) => { set!($field, $to, SimpleText, ComplexText, TextInput) };
        ($field:ident, $to:expr, $($kind:ty),*) => { for (item, _) in &words { $(if let Some(t) = item.downcast::<$kind>() { t.as_pin_ref().$field.set($to); })* } };
    }
    set!(text, "H".into());
    let with = offscreen::repaint(ui.window(), true).unwrap();
    set!(color, Brush::default());
    let without = offscreen::repaint(ui.window(), true).unwrap();
    words.iter().filter_map(|(item, text)| {
        let [x0, y0, x1, y1] = place(item).map(|v| v * scale);
        let ink = |row: usize| (x0 as usize..(x1 as usize).min(with.width as usize)).map(|x| {
            let i = (row * with.width as usize + x) * 4;
            with.rgba[i].abs_diff(without.rgba[i])
        }).max().unwrap_or(0) as f32;
        let rows: Vec<(f32, f32)> = ((y0 as usize).saturating_sub(3)..(y1 as usize + 3).min(with.height as usize)).map(|r| (r as f32, ink(r))).collect();
        let most = rows.iter().map(|r| r.1).fold(0.0, f32::max);
        let inked: Vec<_> = rows.iter().filter(|r| r.1 > most * 0.06).collect();
        let (top, bottom) = (inked.first().filter(|_| most > 12.0)?, inked.last()?);
        let middle = (top.0 + 1.0 - top.1 / most + bottom.0 + bottom.1 / most) / 2.0;
        let around = boxes.iter().map(|b| b.map(|v| v * scale)).filter(|b| b[0] <= x0 + 1.0 && b[2] >= x0 + 6.0 && b[1] <= middle && b[3] >= middle).min_by(|a, b| (a[3] - a[1]).total_cmp(&(b[3] - b[1])))?;
        Some((text.clone(), middle - (around[1].round() + around[3].round()) / 2.0))
    }).collect()
}

#[test]
fn words_sit_on_the_middle_of_their_box_at_every_scale() {
    offscreen::install();
    let def = compile::compile("words.slint", DOC, Vec::new(), "Test").unwrap();
    let (mut off, mut plain) = (Vec::new(), 0.0_f32);
    for scale in [1.0, 1.25, 1.5, 2.0, 3.0] {
        let ui = def.create().unwrap();
        ui.show().unwrap();
        offscreen::draw(ui.window(), 400.0, 800.0, scale).unwrap();
        let found = offsets(&ui, scale);
        for said in ["Button", "Start", "Tag", "Field", "Placeholder", "12", "Choice", "One", "Tile", "Ctrl", "20%", "Near", "Far", "O", "Word", "Empty"] {
            assert!(found.iter().any(|(text, _)| text == said), "{said} wasn't measured at {scale}x: {found:?}");
        }
        for (text, low) in found {
            if text == "Plain" {
                plain = plain.max(low);
            } else if low.abs() > 0.8 {
                off.push(format!("{text} at {scale}x: {low:.1} pixels low"));
            }
        }
    }
    assert!(off.is_empty(), "{}", off.join("\n"));
    assert!(plain > 1.0, "a plain Text sits {plain} pixels low, so this measures nothing");
}

const WRAPPED: &str = r##"
import { Theme, Status, LinkText, MenuItem } from "@ui-kit/ui-kit.slint";
export component Test inherits Window {
    in property <string> said;
    width: 560px;
    height: 400px;
    background: #000;
    Status { x: 10px; y: 10px; width: 120px; wraps: true; text: said; }
    LinkText { x: 140px; y: 10px; width: 120px; wraps: true; text: said; }
    MenuItem { x: 270px; y: 10px; width: 140px; wrap-at: 124px; title: said; }
    // Letters taller than their line, as those of many Japanese and Arabic fonts are
    Text { x: 430px; y: 10px; width: 120px; height: self.preferred-height; text: said; font-family: Theme.font; font-size: Theme.body; color: Theme.ink; line-height-factor: 0.8; wrap: word-wrap; overflow: elide; vertical-alignment: center; }
}
"##;

#[test]
fn every_line_of_a_wrapped_text_shows_at_every_scale() {
    offscreen::install();
    let def = compile::compile("wrapped.slint", WRAPPED, Vec::new(), "Test").unwrap();
    let ui = def.create().unwrap();
    ui.show().unwrap();
    let mut cut = Vec::new();
    for words in [&["Extraordinary", " acknowledgement", " straightforward", " correspondence"][..], &["カメラの接続設定を", "確認してもう一度", "やり直してください。", "設定を開きます"]] {
        for scale in [1.0, 1.25, 1.5, 2.0, 3.0] {
            // How many lines a text takes depends on the computer's fonts, so it grows word by word
            for said in (1..=words.len()).map(|n| words[..n].concat()) {
                ui.set_property("said", slint::SharedString::from(&said).into()).unwrap();
                offscreen::draw(ui.window(), 560.0, 400.0, scale).unwrap();
                let mut texts = Vec::new();
                ItemRc::new_root(WindowInner::from_pub(ui.window()).component()).visit_descendants(|item| {
                    if item.is_visible() && item.downcast::<ComplexText>().is_some_and(|text| text.as_pin_ref().text() == said.as_str()) {
                        texts.push((item.clone(), place(item).map(|v| v * scale)));
                    }
                    ControlFlow::<()>::Continue(())
                });
                assert_eq!(texts.len(), 4, "{said}");
                let ink = || {
                    let shot = offscreen::repaint(ui.window(), true).unwrap();
                    let inked = |y: &usize, x0: f32, x1: f32| (x0 as usize..x1 as usize).any(|x| shot.rgba[(y * shot.width as usize + x) * 4] > 60);
                    texts.iter().map(|(_, [x0, _, x1, _])| {
                        let rows: Vec<usize> = (0..shot.height as usize).filter(|y| inked(y, *x0, *x1)).collect();
                        // Nothing at all without a font for the script
                        (rows.first().map_or(0.0, |y| *y as f32), rows.last().map_or(0.0, |y| *y as f32))
                    }).collect::<Vec<_>>()
                };
                let short = ink();
                // Without an ellipsis every line is drawn, so a dropped one makes the text taller
                let overflow = |to| texts.iter().for_each(|(item, _)| item.downcast::<ComplexText>().unwrap().as_pin_ref().overflow.set(to));
                overflow(i_slint_core::items::TextOverflow::Clip);
                let whole = ink();
                overflow(i_slint_core::items::TextOverflow::Elide);
                for (i, name) in ["Status", "LinkText", "MenuItem", "tall letters"].iter().enumerate() {
                    if (short[i].0 - whole[i].0).abs().max((short[i].1 - whole[i].1).abs()) > 4.0 * scale {
                        cut.push(format!("{name} at {scale}x: {said}"));
                    }
                }
                let lines = (whole[0].1 - whole[0].0) / (13.0 * scale);
                assert!(!said.is_ascii() || said.len() < words.concat().len() || lines > 2.0, "the longest text has to take three lines or more: {lines:.1}");
            }
        }
    }
    assert!(cut.is_empty(), "a line is missing:\n{}", cut.join("\n"));
}

const HINDI: &str = r##"
import { Theme } from "@ui-kit/ui-kit.slint";
export component Test inherits Window {
    in property <string> said;
    width: 700px;
    height: 120px;
    background: #000;
    fit := Text { x: 10px; y: 10px; width: self.preferred-width; text: said; font-family: Theme.font; font-size: Theme.body; color: Theme.ink; overflow: elide; }
    Text { x: 10px; y: 50px; width: 600px; text: said; font-family: Theme.font; font-size: Theme.body; color: Theme.ink; overflow: elide; horizontal-alignment: right; }
    Text { x: 10px; y: 90px; width: fit.preferred-width; text: said; font-family: Theme.font; font-size: Theme.body; color: Theme.ink; overflow: elide; horizontal-alignment: center; }
}
"##;

// Words whose last letters are one cluster of several characters, whose width parley gets short
#[test]
fn a_hindi_text_shows_whole_at_its_own_width() {
    offscreen::install();
    let def = compile::compile("hindi.slint", HINDI, Vec::new(), "Test").unwrap();
    let ui = def.create().unwrap();
    ui.show().unwrap();
    let mut cut = Vec::new();
    for said in ["हर दिशा में", "लागू करें और फिर से लोड करें", "Telescope के इस्तेमाल लायक कोई ग्राफ़िक्स कार्ड नहीं मिला"] {
        for scale in [1.0, 1.15, 1.2, 1.25, 1.4, 1.45, 2.0] {
            ui.set_property("said", slint::SharedString::from(said).into()).unwrap();
            offscreen::draw(ui.window(), 700.0, 120.0, scale).unwrap();
            let mut texts = Vec::new();
            ItemRc::new_root(WindowInner::from_pub(ui.window()).component()).visit_descendants(|item| {
                if item.downcast::<ComplexText>().is_some() {
                    texts.push((item.clone(), place(item).map(|v| v * scale)));
                }
                ControlFlow::<()>::Continue(())
            });
            assert_eq!(texts.len(), 3, "{said}");
            let shown = offscreen::repaint(ui.window(), true).unwrap();
            // Clipped instead of elided, a text that fits looks the same inside its box
            let overflow = |to| texts.iter().for_each(|(item, _)| item.downcast::<ComplexText>().unwrap().as_pin_ref().overflow.set(to));
            overflow(i_slint_core::items::TextOverflow::Clip);
            let whole = offscreen::repaint(ui.window(), true).unwrap();
            overflow(i_slint_core::items::TextOverflow::Elide);
            for (name, (_, [x0, y0, x1, y1])) in ["left", "right", "centre"].iter().zip(&texts) {
                // A pixel in from each edge: clipping also takes the ink a font lets stick out, which is no missing letter
                let columns = x0.ceil() as usize + 1..(x1.floor() as usize).saturating_sub(1);
                let rows = y0.ceil() as usize..y1.floor() as usize;
                let differ: Vec<usize> = rows.flat_map(|y| columns.clone().map(move |x| (x, y)))
                    .filter(|(x, y)| { let at = (y * shown.width as usize + x) * 4; shown.rgba[at..at + 4] != whole.rgba[at..at + 4] })
                    .map(|(x, _)| x).collect();
                if let (Some(first), Some(last)) = (differ.iter().min(), differ.iter().max()) {
                    cut.push(format!("{name} at {scale}x: {said}: {} pixels differ in columns {first} to {last} of a box from {x0:.2} to {x1:.2}", differ.len()));
                }
            }
        }
    }
    assert!(cut.is_empty(), "a text is cut:\n{}", cut.join("\n"));
}
