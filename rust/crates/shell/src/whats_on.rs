//! What's on, for the bottom bar's list: what each plugin says about itself (`Plugin::switched_on`), in the order the list shows it.
//!
//! Plugins are asked again only after one of them was called, so nothing here runs while nothing happens. Holds no Slint (kit: whats-on.slint).

use crate::shell::State;
use telescope_core::plugin::{Switched, PLUGIN_CATEGORIES};

/// One plugin that can be on.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub plugin: String,
    pub icon: String,
    pub group: String,
    pub all_cameras: bool,
    pub now: Switched,
}

/// The rows of the list. What's switched off in it stays until it's opened again, so it can be switched back on.
#[derive(Default)]
pub struct WhatsOn {
    rows: Vec<Entry>,
    camera: Option<String>,
    several: bool,
}

impl WhatsOn {
    /// Takes in what the plugins say now, about this camera. True when the bar has something new to show.
    pub fn update(&mut self, now: Vec<Entry>, camera: Option<String>, several: bool) -> bool {
        let same_camera = camera == self.camera;
        let rows: Vec<Entry> = now.into_iter().filter(|e| e.now.on || same_camera && self.rows.iter().any(|r| r.plugin == e.plugin)).collect();
        let changed = rows != self.rows || !same_camera || several != self.several;
        (self.rows, self.camera, self.several) = (rows, camera, several);
        changed
    }

    /// The list is about to open: it starts with what's on.
    pub fn opening(&mut self) {
        self.rows.retain(|e| e.now.on);
    }

    pub fn rows(&self) -> &[Entry] {
        &self.rows
    }

    pub fn on(&self) -> impl Iterator<Item = &Entry> {
        self.rows.iter().filter(|e| e.now.on)
    }

    /// The camera the rows are about, and whether several stream.
    pub fn camera(&self) -> Option<&str> {
        self.camera.as_deref()
    }

    pub fn several(&self) -> bool {
        self.several
    }

    /// Where the rows for every camera start.
    pub fn split(&self) -> usize {
        self.rows.iter().position(|e| e.all_cameras).unwrap_or(self.rows.len())
    }
}

impl State {
    /// What every plugin that can be on says now, the ones for every camera last. None when no plugin was called since the last time.
    pub fn what_plugins_say(&mut self) -> Option<Vec<Entry>> {
        if !std::mem::take(&mut self.on_stale) {
            return None;
        }
        let place = |group: &str| PLUGIN_CATEGORIES.iter().position(|(id, _)| *id == group).unwrap_or(PLUGIN_CATEGORIES.len());
        let mut out: Vec<Entry> = (0..self.slots.len()).filter_map(|i| {
            let now = self.read(i, "switched_on", |p| p.switched_on())??;
            let info = &self.slots[i].info;
            Some(Entry { plugin: info.name.clone(), icon: info.icon.clone(), group: info.card_group().to_string(), all_cameras: info.all_cameras, now })
        }).collect();
        self.stop_late();
        out.sort_by_key(|e| (e.all_cameras, place(&e.group)));
        Some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(plugin: &str, on: bool) -> Entry {
        Entry { plugin: plugin.into(), icon: String::new(), group: "look".into(), all_cameras: plugin == "privacy", now: on.into() }
    }

    fn names(w: &WhatsOn) -> Vec<(&str, bool)> {
        w.rows().iter().map(|e| (e.plugin.as_str(), e.now.on)).collect()
    }

    #[test]
    fn what_is_switched_off_stays_until_the_list_opens_again_or_the_camera_changes() {
        let mut w = WhatsOn::default();
        let says = |blur, privacy| vec![entry("blur", blur), entry("grade", false), entry("privacy", privacy)];
        assert!(w.update(says(true, true), Some("a".into()), false));
        assert!(!w.update(says(true, true), Some("a".into()), false), "nothing new");
        assert_eq!((names(&w), w.split()), (vec![("blur", true), ("privacy", true)], 1));
        assert!(w.update(says(false, true), Some("a".into()), false));
        assert_eq!((names(&w), w.on().count()), (vec![("blur", false), ("privacy", true)], 1));
        w.opening();
        assert_eq!(names(&w), [("privacy", true)]);
        w.update(says(true, true), Some("a".into()), false);
        w.update(says(false, true), Some("b".into()), false);
        assert_eq!(names(&w), [("privacy", true)], "another camera's list");
    }
}
