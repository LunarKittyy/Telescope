//! The Presets plugin: named snapshots of the settings of every plugin that is in_presets (the camera,
//! stream output, transforms and so on). They are per phone (lens ids and sizes differ between phones), so the host keeps
//! them with the other per-device settings. Applying one hands each section to its plugin's apply_preset(), which also
//! sends it to the phone while streaming. The Presets window's rows are the entries by age, so a row keeps its number while it moves.

use serde_json::{json, Map, Value};
use telescope_core::event::Event;
use telescope_core::host::{Host, PluginLook};
use telescope_core::i18n::{n_, tr, Fields};
use telescope_core::names::{clean_name, py_str};
use telescope_core::plugin::{ConfigRejected, Plugin, PluginInfo};
use telescope_core::ui::{ActionSpec, SlintSource, UiEvent, UiSpec};

pub const NAME: &str = "presets";
const UI: &str = concat!(include_str!("../../ui/cards/presets_window.slint"), "\n", include_str!("../../ui/cards/presets.slint"));

/// The keys the first three sections were saved under; any other plugin's section is under its name.
const KEYS: [(&str, &str); 3] = [("camera_control", "camera"), ("stream_output", "stream"), ("transforms", "transforms")];
const MAX_NAME: usize = 40;

/// One preset: its name first, then the section of each plugin it saved.
type Preset = Map<String, Value>;

fn key_of(section: &str) -> &str {
    KEYS.iter().find(|(plugin, _)| *plugin == section).map_or(section, |(_, key)| key)
}

/// A preset name as safe display text (no control characters or < >), capped at MAX_NAME.
pub fn clean(raw: &str) -> String {
    clean_name(raw).chars().take(MAX_NAME).collect::<String>().trim().to_string()
}

/// Keep well-formed entries with a unique non-empty name, in order.
pub fn clean_presets(raw: Option<&Value>) -> Vec<Preset> {
    let mut out: Vec<Preset> = Vec::new();
    for p in raw.and_then(Value::as_array).into_iter().flatten() {
        let Some(p) = p.as_object() else { continue };
        let name = clean(&p.get("name").map(py_str).unwrap_or_default());
        if name.is_empty() || out.iter().any(|e| e.get("name") == Some(&Value::String(name.clone()))) {
            continue;
        }
        let mut entry = Preset::new();
        entry.insert("name".into(), Value::String(name));
        for (key, section) in p {
            // A switched-off plugin's section stays for when it's back
            if key != "name" && section.is_object() {
                entry.insert(key.clone(), section.clone());
            }
        }
        out.push(entry);
    }
    out
}

/// A phone paired again under a new id is in everything these presets saved under that id. A list that has the new one already keeps its old entry, as a stream is in a picture once. How many places changed.
pub fn follow_source(saved: &mut Value, old: &str, new: &str) -> usize {
    match saved {
        Value::Array(items) => {
            let there = items.iter().any(|i| i["source_id"] == new);
            items.iter_mut().filter(|i| !there || i["source_id"] != old).map(|i| follow_source(i, old, new)).sum()
        }
        Value::Object(map) => map.iter_mut().map(|(key, value)| {
            if key == "source_id" && *value == old {
                *value = json!(new);
                return 1;
            }
            follow_source(value, old, new)
        }).sum(),
        _ => 0,
    }
}

/// What the header's question is about, while one is open.
#[derive(Clone, Debug, Default, PartialEq)]
enum Asking {
    #[default]
    Nothing,
    /// A name for a new preset.
    Name,
    /// The name is taken: replace that preset?
    Replace(String),
}

/// A preset, and what the window remembers of it until it closes.
#[derive(Clone)]
struct Entry {
    id: u32,
    preset: Preset,
    /// Deleted, and whether it was in use then.
    gone: Option<bool>,
    /// The sections that were switched off.
    aside: Preset,
    before: Option<Before>,
}

/// What Update in the window replaced: each section as it was, and which entry was in use with what its plugins took.
#[derive(Clone)]
struct Before {
    sections: Preset,
    used: Option<(u32, Map<String, Value>)>,
}

impl Entry {
    fn name(&self) -> &str {
        self.preset.get("name").and_then(Value::as_str).unwrap_or("")
    }
}

/// The preset in use: its name, and what the plugins made of the sections they couldn't take as they were (a size this phone doesn't have).
#[derive(Clone, Debug, Default, PartialEq)]
struct InUse {
    name: String,
    took: Map<String, Value>,
}

/// The Presets window while it's open.
#[derive(Clone)]
struct Editing {
    /// The picked entry.
    id: u32,
    renaming: bool,
    /// The name in the box so far.
    typed: String,
    problem: String,
    says: String,
}

#[derive(Clone, Default)]
pub struct PresetsPlugin {
    entries: Vec<Entry>,
    next_id: u32,
    in_use: Option<InUse>,
    /// Something in the preset in use was changed since.
    changed: bool,
    asking: Asking,
    editing: Option<Editing>,
    /// set_config has no host: the header and the actions hear the new presets with the next hook that has one.
    pending: bool,
}

impl PresetsPlugin {
    pub fn new() -> PresetsPlugin {
        PresetsPlugin::default()
    }

    // ── Data ──────────────────────────────────────────────────────────

    fn kept(&self) -> impl DoubleEndedIterator<Item = &Entry> {
        self.entries.iter().filter(|e| e.gone.is_none())
    }

    pub fn names(&self) -> Vec<String> {
        self.kept().map(|e| e.name().to_string()).collect()
    }

    fn index(&self, name: &str) -> Option<usize> {
        self.entries.iter().position(|e| e.gone.is_none() && e.name() == name)
    }

    pub fn find(&self, name: &str) -> Option<&Preset> {
        self.index(name).map(|i| &self.entries[i].preset)
    }

    fn entry(&mut self, preset: Preset) -> Entry {
        self.next_id += 1;
        Entry { id: self.next_id, preset, gone: None, aside: Preset::new(), before: None }
    }

    fn is_in_use(&self, name: &str) -> bool {
        self.in_use.as_ref().is_some_and(|u| u.name == name)
    }

    /// What a new preset has of a plugin: nothing where it's about every camera, or has nothing to say about this one.
    fn new_section(host: &dyn Host, look: &PluginLook) -> Option<Value> {
        let cfg = host.plugin_preset_config(&look.name).filter(|_| !look.presets_for_all)?;
        (!host.preset_words(&look.name, &cfg).is_empty()).then_some(cfg)
    }

    /// Snapshot the current settings under name, replacing a preset of the same name in place.
    pub fn save(&mut self, host: &mut dyn Host, name: &str) {
        let name = clean(name);
        if name.is_empty() {
            return;
        }
        let at = self.index(&name).unwrap_or_else(|| {
            let entry = self.entry(Preset::from_iter([("name".to_string(), Value::String(name.clone()))]));
            self.entries.push(entry);
            self.entries.len() - 1
        });
        for look in sections(host) {
            let key = key_of(&look.name);
            let cfg = match self.entries[at].preset.get(key) {
                Some(saved) => host.preset_update(&look.name, saved),
                None => Self::new_section(host, &look),
            };
            if let Some(cfg) = cfg {
                self.entries[at].preset.insert(key.to_string(), cfg);
            }
        }
        self.in_use = Some(InUse { name, ..Default::default() });
        self.presets_changed(host);
    }

    /// The current settings go in a preset, for the plugins it has.
    fn update(&mut self, host: &mut dyn Host, at: usize) {
        let used = self.in_use.as_ref().and_then(|u| Some((self.entries[self.index(&u.name)?].id, u.took.clone())));
        // Only the window can undo it, and the first Update's settings are the ones to go back to
        let mut before = self.editing.as_ref().map(|_| self.entries[at].before.take().unwrap_or(Before { sections: Preset::new(), used }));
        for section in host.preset_plugins() {
            let key = key_of(&section);
            if let Some(saved) = self.entries[at].preset.get_mut(key) {
                if let Some(cfg) = host.preset_update(&section, saved) {
                    let old = std::mem::replace(saved, cfg);
                    if let Some(before) = &mut before {
                        before.sections.entry(key).or_insert(old);
                    }
                }
            }
        }
        self.entries[at].before = before;
        self.in_use = Some(InUse { name: self.entries[at].name().into(), ..Default::default() });
        self.presets_changed(host);
    }

    /// Takes back the window's Updates of a preset. The one that was in use before is again, unless another has been picked since.
    fn undo_update(&mut self, host: &mut dyn Host, at: usize) {
        let Some(before) = self.entries[at].before.take() else { return };
        let entry = &mut self.entries[at];
        for (key, old) in before.sections {
            if let Some(section) = entry.preset.get_mut(&key).or(entry.aside.get_mut(&key)) {
                *section = old;
            }
        }
        if self.is_in_use(self.entries[at].name()) {
            self.in_use = before.used.and_then(|(id, took)| Some(InUse { name: self.kept().find(|e| e.id == id)?.name().into(), took }));
        }
        self.presets_changed(host);
    }

    pub fn apply(&mut self, host: &mut dyn Host, name: &str) {
        let Some(preset) = self.find(name).cloned() else { return };
        // In registration order: the lens switch goes out before stream output looks up its sizes. A section that
        // won't apply is logged by the host and leaves the others applied.
        let sections = host.preset_plugins();
        for section in &sections {
            if let Some(cfg) = preset.get(key_of(section)) {
                host.apply_preset(section, cfg);
            }
        }
        let took = sections.iter().filter(|s| preset.get(key_of(s)).is_some_and(|cfg| host.preset_changed(s, cfg)))
            .filter_map(|s| Some((key_of(s).to_string(), host.plugin_preset_config(s)?))).collect();
        self.in_use = Some(InUse { name: name.into(), took });
        host.schedule_save();
        self.look_again(host);
    }

    pub fn rename(&mut self, host: &mut dyn Host, old: &str, new: &str) {
        let new = clean(new);
        let Some(at) = self.index(old) else { return };
        if new.is_empty() || self.index(&new).is_some() {
            return;
        }
        self.entries[at].preset.insert("name".into(), Value::String(new.clone()));
        if let Some(used) = self.in_use.as_mut().filter(|u| u.name == old) {
            used.name = new.clone();
        }
        self.presets_changed(host);
        // Shortcuts for it hold its name, so they're told where it went
        host.emit(Event::Custom { name: telescope_core::event::PRESET_RENAMED.into(), data: json!({"old": old, "new": new}) });
    }

    /// Takes a preset out. Its row stays in the window, to bring it back.
    pub fn delete(&mut self, host: &mut dyn Host, name: &str) {
        let Some(at) = self.index(name) else { return };
        let used = self.is_in_use(name);
        self.entries[at].gone = Some(used);
        if used {
            self.in_use = None;
        }
        if self.editing.is_none() {
            self.entries.remove(at);
        }
        self.presets_changed(host);
    }

    fn undelete(&mut self, host: &mut dyn Host, at: usize) {
        let Some(used) = self.entries[at].gone else { return };
        // Another one may have taken its name since
        let name = self.unused(self.entries[at].name());
        self.entries[at].preset.insert("name".into(), json!(name));
        self.entries[at].gone = None;
        if used && self.in_use.is_none() {
            self.in_use = Some(InUse { name, ..Default::default() });
        }
        self.presets_changed(host);
    }

    fn copy(&mut self, host: &mut dyn Host, at: usize) {
        let mut preset = self.entries[at].preset.clone();
        preset.insert("name".into(), json!(self.unused(self.entries[at].name())));
        let entry = self.entry(preset);
        if let Some(e) = &mut self.editing {
            e.id = entry.id;
        }
        self.entries.insert(at + 1, entry);
        self.presets_changed(host);
    }

    /// Puts a card's part in a preset or leaves it out. What was left out comes back as it was until the window closes.
    fn toggle(&mut self, host: &mut dyn Host, at: usize, section: &str, on: bool) {
        let key = key_of(section);
        let entry = &mut self.entries[at];
        if on {
            let Some(cfg) = entry.aside.shift_remove(key).or_else(|| host.plugin_preset_config(section)) else { return };
            entry.preset.insert(key.into(), cfg);
        } else if let Some(cfg) = entry.preset.shift_remove(key) {
            entry.aside.insert(key.into(), cfg);
        }
        self.presets_changed(host);
    }

    /// The menu and the shortcuts' list follow the presets, and they're saved.
    fn presets_changed(&mut self, host: &mut dyn Host) {
        self.changed = self.is_changed(host);
        self.show(host);
        host.refresh_actions();
        host.schedule_save();
    }

    /// Whether the settings are still the ones of the preset in use.
    fn is_changed(&self, host: &dyn Host) -> bool {
        let Some(used) = &self.in_use else { return false };
        let Some(preset) = self.find(&used.name) else { return false };
        host.preset_plugins().iter().any(|section| {
            let key = key_of(section);
            preset.get(key).is_some_and(|cfg| host.preset_changed(section, cfg)) && used.took.get(key).is_none_or(|cfg| host.preset_changed(section, cfg))
        })
    }

    /// Settings may have changed: the button says so.
    fn look_again(&mut self, host: &mut dyn Host) {
        self.changed = self.is_changed(host);
        self.show(host);
    }

    /// A name no preset has: "Preset 3" while there are two.
    pub fn unused_name(&self) -> String {
        let mut n = self.kept().count() + 1;
        while self.index(&tr("Preset {n}").field("n", n.to_string())).is_some() {
            n += 1;
        }
        tr("Preset {n}").field("n", n.to_string())
    }

    /// `name`, or with the next free number after it when it's taken: "Talking 2".
    fn unused(&self, name: &str) -> String {
        if self.index(name).is_none() {
            return name.into();
        }
        let stem = name.trim_end_matches(|c: char| c.is_ascii_digit()).trim_end();
        let stem: String = if stem.is_empty() { name } else { stem }.chars().take(MAX_NAME - 5).collect();
        (2..).map(|n| format!("{} {n}", stem.trim_end())).find(|n| self.index(n).is_none()).unwrap_or_default()
    }

    // ── The header ────────────────────────────────────────────────────

    fn props(&self) -> Value {
        let names = self.names();
        let used = self.in_use.as_ref().map_or("", |u| u.name.as_str());
        json!({
            "current-at": names.iter().position(|n| n == used).map_or(-1, |i| i as i64),
            "current-name": used, "in-use-text": tr("Preset: {name}").field("name", used), "changed-since": self.changed, "update-text": tr("Update {name}").field("name", used),
            "longest": names.iter().max_by_key(|n| n.chars().count()).cloned().unwrap_or_default(),
            "names": names,
        })
    }

    fn show(&self, host: &mut dyn Host) {
        host.set_ui_props("header", &self.props());
        if self.editing.is_some() {
            let props = self.window_props(host);
            host.set_ui_props("header", &props);
        }
    }

    fn catch_up(&mut self, host: &mut dyn Host) {
        if std::mem::take(&mut self.pending) {
            self.asking = Asking::Nothing;
            self.editing = None;
            host.set_ui_props("header", &json!({"dialog": "", "window-open": false}));
            self.look_again(host);
            host.refresh_actions();
        }
    }

    fn ask_name(&mut self, host: &mut dyn Host) {
        self.asking = Asking::Name;
        // Shut first, so asking again (the same question twice) opens it again
        host.set_ui_props("header", &json!({"dialog": ""}));
        host.set_ui_props("header", &json!({"dialog-text": self.unused_name(), "dialog": "name"}));
    }

    fn close_dialog(&mut self, host: &mut dyn Host) {
        self.asking = Asking::Nothing;
        host.set_ui_props("header", &json!({"dialog": ""}));
    }

    /// The name was typed: do it, or ask whether to replace the preset that has it.
    fn name_given(&mut self, host: &mut dyn Host, text: &str) {
        if self.asking != Asking::Name {
            return;
        }
        let name = clean(text);
        if self.index(&name).is_some() {
            let ask = tr("There's already a preset called \"{name}\". Replace it?").field("name", &name);
            self.asking = Asking::Replace(name);
            host.set_ui_props("header", &json!({"dialog": ""}));
            host.set_ui_props("header", &json!({"confirm-text": ask, "dialog": "replace"}));
            return;
        }
        self.close_dialog(host);
        self.save(host, &name);
    }

    fn replace_answered(&mut self, host: &mut dyn Host, yes: bool) {
        let Asking::Replace(name) = std::mem::take(&mut self.asking) else { return };
        self.close_dialog(host);
        if yes {
            self.save(host, &name);
        }
    }

    // ── The window ────────────────────────────────────────────────────

    /// The entries by age, which is the order of the window's rows.
    fn by_age(&self) -> Vec<usize> {
        let mut rows: Vec<usize> = (0..self.entries.len()).collect();
        rows.sort_by_key(|i| self.entries[*i].id);
        rows
    }

    /// Where the picked entry is.
    fn picked(&self) -> Option<usize> {
        let id = self.editing.as_ref()?.id;
        self.entries.iter().position(|e| e.id == id)
    }

    fn window_props(&self, host: &dyn Host) -> Value {
        let Some(editing) = &self.editing else { return json!({"window-open": false}) };
        let (sections, off, rows) = (sections(host), tr("Off"), self.by_age());
        let row = |e: &Entry| {
            // What does something shows its icon
            let marks: Vec<Value> = sections.iter().filter(|s| e.preset.get(key_of(&s.name)).map(|cfg| host.preset_words(&s.name, cfg)).is_some_and(|w| !w.is_empty() && w != off))
                .map(|s| json!({"icon": s.icon, "group": s.group})).collect();
            let used = e.gone.is_none() && self.is_in_use(e.name());
            let (note, kind) = match (e.gone.is_some(), used, self.changed) {
                (true, ..) => (tr("Deleted"), ""),
                (_, true, true) => (tr("Changed"), "warn"),
                (_, true, false) => (tr("In use"), "ok"),
                _ => (String::new(), ""),
            };
            json!({"title": e.name(), "marks": marks, "note": note, "kind": kind, "gone": e.gone.is_some()})
        };
        let mut props = json!({
            "rows": rows.iter().map(|i| row(&self.entries[*i])).collect::<Vec<_>>(),
            "places": rows,
            "order": (0..rows.len()).map(|place| rows.iter().position(|i| *i == place)).collect::<Vec<_>>(),
            "renaming": editing.renaming, "rename-problem": editing.problem, "says": editing.says,
            "picked": -1, "parts": [], "for-all": 0,
        });
        if let Some(at) = self.picked() {
            let e = &self.entries[at];
            // A card nobody has anything to say about here (a webcam's, for a phone) isn't listed
            let part = |s: &PluginLook| {
                let saved = e.preset.get(key_of(&s.name));
                let words = saved.map(|cfg| host.preset_words(&s.name, cfg)).unwrap_or_default();
                let there = !words.is_empty() || host.plugin_preset_config(&s.name).is_some_and(|now| !host.preset_words(&s.name, &now).is_empty());
                there.then(|| json!({"plugin": s.name, "title": tr(&s.title), "icon": s.icon, "group": s.group, "words": sentence(&words), "on": !words.is_empty()}))
            };
            let list = |all: bool| sections.iter().filter(move |s| s.presets_for_all == all).filter_map(part).collect::<Vec<_>>();
            let (own, all) = (list(false), list(true));
            props["picked"] = json!(rows.iter().position(|i| *i == at));
            props["picked-name"] = json!(e.name());
            props["picked-gone"] = json!(e.gone.is_some());
            // Changed since the last Update, that button is Update again
            props["can-undo"] = json!(e.before.is_some() && !(self.changed && self.is_in_use(e.name())));
            props["can-update"] = json!(self.changed || !self.is_in_use(e.name()));
            props["for-all"] = json!(all.len());
            props["parts"] = json!(own.into_iter().chain(all).collect::<Vec<_>>());
        }
        props
    }

    fn open_window(&mut self, host: &mut dyn Host) {
        let Some(id) = self.kept().find(|e| self.is_in_use(e.name())).or_else(|| self.kept().next()).map(|e| e.id) else { return };
        self.editing = Some(Editing { id, renaming: false, typed: String::new(), problem: String::new(), says: String::new() });
        // Shut first: a window that was closed from its own side is still open here
        host.set_ui_props("header", &json!({"window-open": false}));
        let mut props = self.window_props(host);
        props["window-open"] = json!(true);
        host.set_ui_props("header", &props);
    }

    fn close_window(&mut self, host: &mut dyn Host) {
        self.keep_typed(host);
        self.editing = None;
        self.entries.retain(|e| e.gone.is_none());
        self.entries.iter_mut().for_each(|e| (e.aside, e.before) = (Preset::new(), None));
        host.set_ui_props("header", &json!({"window-open": false, "rows": [], "parts": []}));
    }

    /// Starts typing a name for the picked entry.
    fn start_renaming(&mut self) {
        let Some(name) = self.picked().filter(|at| self.entries[*at].gone.is_none()).map(|at| self.entries[at].name().to_string()) else { return };
        if let Some(editing) = &mut self.editing {
            (editing.renaming, editing.typed) = (true, name);
        }
    }

    /// Something else was done while a name was being typed: the preset gets it if it can.
    fn keep_typed(&mut self, host: &mut dyn Host) {
        let Some(at) = self.picked() else { return };
        let Some(editing) = self.editing.as_mut().filter(|e| e.renaming) else { return };
        editing.renaming = false;
        let (old, new) = (self.entries[at].name().to_string(), std::mem::take(&mut editing.typed));
        self.rename(host, &old, &new);
    }

    fn on_window(&mut self, host: &mut dyn Host, event: &UiEvent) {
        let number = |i: usize| event.args.get(i).and_then(Value::as_u64).map(|n| n as usize);
        let text = event.args.first().and_then(Value::as_str).unwrap_or("");
        let row = number(0).and_then(|row| self.by_age().get(row).copied());
        let picked = self.picked();
        if event.callback == "name-typed" {
            if let Some(editing) = self.editing.as_mut().filter(|e| e.renaming) {
                editing.typed = text.into();
            }
            return;
        }
        if !matches!(event.callback.as_str(), "renamed" | "rename-cancelled") {
            self.keep_typed(host);
        }
        let Some(editing) = &mut self.editing else { return };
        editing.says.clear();
        let was_renaming = std::mem::take(&mut editing.renaming);
        editing.problem.clear();
        match (event.callback.as_str(), picked) {
            ("picked-row", _) => {
                if let Some(at) = row {
                    editing.id = self.entries[at].id;
                }
            }
            ("moved-row", _) => {
                if let (Some(from), Some(to)) = (row, number(1).filter(|to| *to < self.entries.len())) {
                    let entry = self.entries.remove(from);
                    self.entries.insert(to, entry);
                    return self.presets_changed(host);
                }
            }
            ("remove-row", _) => {
                if let Some(name) = row.filter(|at| self.entries[*at].gone.is_none()).map(|at| self.entries[at].name().to_string()) {
                    editing.says = tr("Deleted");
                    return self.delete(host, &name);
                }
            }
            ("undo-clicked", Some(at)) => return self.undelete(host, at),
            ("copy-clicked", Some(at)) => return self.copy(host, at),
            ("update-picked", Some(at)) => return self.update(host, at),
            ("undo-update", Some(at)) => return self.undo_update(host, at),
            ("new-clicked", _) => {
                let name = self.unused_name();
                self.save(host, &name);
                if let (Some(editing), Some(entry)) = (&mut self.editing, self.entries.last()) {
                    editing.id = entry.id;
                }
                self.start_renaming();
            }
            ("rename-clicked", _) => self.start_renaming(),
            ("renamed", Some(at)) if was_renaming => {
                let (old, new) = (self.entries[at].name().to_string(), clean(text));
                let taken = new != old && self.index(&new).is_some();
                if new.is_empty() || taken {
                    if let Some(editing) = &mut self.editing {
                        editing.problem = if taken { tr("Another preset has this name") } else { tr("Type a name") };
                        (editing.renaming, editing.typed, editing.says) = (true, text.into(), editing.problem.clone());
                    }
                } else {
                    self.rename(host, &old, &new);
                }
            }
            ("part-toggled", Some(at)) => return self.toggle(host, at, text, event.args.get(1) == Some(&json!(true))),
            _ => {}
        }
        self.show(host);
    }

    // ── Shortcuts ─────────────────────────────────────────────────────

    fn cycle(&mut self, host: &mut dyn Host, op: &str) -> Option<String> {
        let names = self.names();
        if names.is_empty() {
            return None;
        }
        let next = op == "next";
        let at = match names.iter().position(|n| self.is_in_use(n)) {
            Some(i) => i as i64,
            None => if next { -1 } else { 0 },
        };
        let name = names[(at + if next { 1 } else { -1 }).rem_euclid(names.len() as i64) as usize].clone();
        self.apply(host, &name);
        Some(tr("Preset: {name}").field("name", &name))
    }
}

/// With a capital first letter, whichever word comes first.
fn sentence(words: &str) -> String {
    let mut chars = words.chars();
    chars.next().map(|c| c.to_uppercase().chain(chars).collect()).unwrap_or_default()
}

/// The plugins that go in presets with how people see them: the ones every preset has first, then in registration order.
fn sections(host: &dyn Host) -> Vec<PluginLook> {
    let looks = host.plugin_looks();
    let mut all: Vec<PluginLook> = host.preset_plugins().into_iter().map(|name| looks.iter().find(|l| l.name == name).cloned().unwrap_or(PluginLook { title: name.clone(), name, ..Default::default() })).collect();
    all.sort_by_key(|l| KEYS.iter().position(|(plugin, _)| *plugin == l.name).unwrap_or(KEYS.len()));
    all
}

impl Plugin for PresetsPlugin {
    fn info(&self) -> PluginInfo {
        PluginInfo {
            name: NAME.into(),
            title: n_("Presets").into(),
            about: n_("Save and load groups of settings with one click.").into(),
            when_off: n_("Your saved presets aren't deleted.").into(),
            category: "extras".into(),
            icon: "preset".into(),
            device_local: true,
            header_side: "left".into(),
            ..Default::default()
        }
    }

    fn copy(&self, _camera: &str) -> Option<Box<dyn Plugin>> {
        Some(Box::new(PresetsPlugin { asking: Asking::Nothing, editing: None, ..self.clone() }))
    }

    fn header_widget(&mut self) -> Option<UiSpec> {
        Some(UiSpec { source: SlintSource::Text(UI.into()), component: "PresetsHeader".into(), props: self.props() })
    }

    fn on_plugins_ready(&mut self, host: &mut dyn Host) {
        self.catch_up(host);
    }

    fn on_event(&mut self, host: &mut dyn Host, event: &Event) {
        self.catch_up(host);
        if matches!(event, Event::SettingsSaved) && self.in_use.is_some() {
            self.look_again(host);
        }
        if let Event::Custom { name, data } = event {
            if name != telescope_core::event::SOURCE_MOVED {
                return;
            }
            let (Some(old), Some(new)) = (data["old"].as_str(), data["new"].as_str()) else { return };
            let kept = self.entries.iter_mut().flat_map(|e| {
                let Entry { preset, aside, before, .. } = e;
                let (sections, took) = before.as_mut().map(|b| (b.sections.values_mut(), b.used.iter_mut().flat_map(|(_, took)| took.values_mut()))).unzip();
                preset.values_mut().chain(aside.values_mut()).chain(sections.into_iter().flatten()).chain(took.into_iter().flatten())
            });
            let took = self.in_use.iter_mut().flat_map(|u| u.took.values_mut());
            let changed: usize = kept.chain(took).map(|section| follow_source(section, old, new)).sum();
            if changed > 0 {
                host.schedule_save();
            }
        }
    }

    fn on_ui(&mut self, host: &mut dyn Host, event: &UiEvent) {
        if event.ui != "header" {
            return;
        }
        self.catch_up(host);
        let text = event.args.first().and_then(Value::as_str).unwrap_or("").to_string();
        match event.callback.as_str() {
            "apply" => self.apply(host, &text),
            "update-clicked" => {
                if let Some(at) = self.in_use.as_ref().and_then(|u| self.index(&u.name)) {
                    self.update(host, at);
                }
            }
            "save-clicked" => self.ask_name(host),
            "edit-clicked" => self.open_window(host),
            "name-accepted" => self.name_given(host, &text),
            "replace-answered" => self.replace_answered(host, event.args.first().and_then(Value::as_bool).unwrap_or(false)),
            "dialog-cancelled" => self.close_dialog(host),
            "window-closed" => self.close_window(host),
            _ => self.on_window(host, event),
        }
    }

    fn actions(&mut self) -> Vec<ActionSpec> {
        let group = tr("Presets");
        let names: Vec<Value> = self.names().into_iter().map(|n| json!([n, n])).collect();
        let ops = [("next", tr("Next")), ("previous", tr("Previous"))];
        let click = |id: &str, label: String, params: Vec<Value>| ActionSpec {
            id: id.into(), label, group: group.clone(), params, repeats: false, on_release: false, current: None, keywords: String::new(),
        };
        vec![
            click("presets.apply", tr("Apply a preset"), vec![
                json!({"name": "name", "label": tr("Preset"), "kind": "choice", "default": "", "choices": names, "dynamic": true,
                       "describe": tr("Preset: {name}")}),
            ]),
            click("presets.cycle", tr("Next or previous preset"), vec![
                json!({"name": "op", "label": tr("Does"), "kind": "choice", "default": "next",
                       "choices": ops.iter().map(|(v, l)| json!([v, l])).collect::<Vec<_>>(),
                       "describe": tr("Preset: {name}"), "lower": true}),
            ]),
        ]
    }

    fn why_not(&mut self, _host: &mut dyn Host, _id: &str, _params: &Value) -> Option<String> {
        self.kept().next().is_none().then(|| tr("There are no presets yet"))
    }

    fn run_action(&mut self, host: &mut dyn Host, id: &str, params: &Value) -> Option<String> {
        self.catch_up(host);
        match id {
            "presets.apply" => {
                let name = params.get("name").and_then(Value::as_str)?.to_string();
                self.find(&name)?;
                self.apply(host, &name);
                Some(tr("Preset: {name}").field("name", &name))
            }
            "presets.cycle" => {
                let op = params.get("op").and_then(Value::as_str).unwrap_or("next").to_string();
                self.cycle(host, &op)
            }
            _ => None,
        }
    }

    fn get_config(&self) -> Value {
        let mut cfg = json!({"presets": self.kept().map(|e| Value::Object(e.preset.clone())).collect::<Vec<_>>()});
        if let Some(used) = &self.in_use {
            cfg["in_use"] = json!(used.name);
            if !used.took.is_empty() {
                cfg["in_use_took"] = Value::Object(used.took.clone());
            }
        }
        cfg
    }

    fn set_config(&mut self, cfg: &Value) -> Result<(), ConfigRejected> {
        self.entries = Vec::new();
        for preset in clean_presets(cfg.get("presets")) {
            let entry = self.entry(preset);
            self.entries.push(entry);
        }
        self.in_use = cfg["in_use"].as_str().filter(|name| self.index(name).is_some())
            .map(|name| InUse { name: name.into(), took: cfg["in_use_took"].as_object().cloned().unwrap_or_default() });
        self.changed = false;
        self.pending = true;
        Ok(())
    }
}

#[cfg(test)]
#[path = "presets_tests.rs"]
mod tests;
