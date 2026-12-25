//! In-window problem banners: keyed issues stacked above the body. Showing a key
//! again replaces its banner.

use telescope_core::i18n::tr;
use telescope_core::ui::{Issue, IssueDoes, Until};

/// The banner about a start that didn't work.
const START: &str = "start";

#[derive(Default)]
pub struct Banners {
    shown: Vec<Banner>,
    /// By source: what its last start came to, which its place in the Cameras window says after the banner is closed too.
    start_problems: std::collections::BTreeMap<String, String>,
}

#[derive(Clone)]
pub struct Banner {
    key: String,
    issue: Issue,
    until: Until,
    /// The plugin that showed it, empty for the window itself.
    owner: String,
}

impl Banner {
    pub fn key(&self) -> &str {
        &self.key
    }
}

/// One banner as the window draws it. A banner whose issue is gone stays as a closed row until its strip has shut.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub key: String,
    pub issue: Issue,
    pub open: bool,
    /// Goes up whenever the issue under this key says something different, so the strip cross-fades.
    pub rev: i32,
}

/// What a row's change comes to in the window's list of rows.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Edit {
    Insert(usize),
    Set(usize),
}

/// The rows the window draws. They are changed in place (a banner that is already up keeps its place and its motion), a new key is
/// added at the end, a key that is gone is closed and only removed once the window says its strip has shut.
#[derive(Default)]
pub struct View {
    rows: Vec<Row>,
}

impl View {
    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    /// Brings the rows to what is shown now, and says which rows changed.
    pub fn sync(&mut self, shown: &[Banner]) -> Vec<Edit> {
        self.sync_where(shown, |_| true)
    }

    /// sync() for a place that only draws the banners whose key it `takes`.
    pub fn sync_where(&mut self, shown: &[Banner], takes: impl Fn(&str) -> bool) -> Vec<Edit> {
        let mut edits = Vec::new();
        for Banner { key, issue, .. } in shown.iter().filter(|b| takes(&b.key)) {
            match self.rows.iter().position(|r| &r.key == key) {
                Some(i) => {
                    let row = &mut self.rows[i];
                    let said = row.issue != *issue;
                    if said || !row.open {
                        row.open = true;
                        row.rev += i32::from(said);
                        row.issue = issue.clone();
                        edits.push(Edit::Set(i));
                    }
                }
                None => {
                    self.rows.push(Row { key: key.clone(), issue: issue.clone(), open: true, rev: 0 });
                    edits.push(Edit::Insert(self.rows.len() - 1));
                }
            }
        }
        for (i, row) in self.rows.iter_mut().enumerate() {
            if row.open && !(takes(&row.key) && shown.iter().any(|b| b.key == row.key)) {
                row.open = false;
                edits.push(Edit::Set(i));
            }
        }
        edits
    }

    /// The banners whose strips would shut now, as they are.
    pub fn staying(&self, shown: &[Banner]) -> Vec<Banner> {
        self.rows.iter().filter(|r| r.open && !shown.iter().any(|b| b.key == r.key))
            .map(|r| Banner { key: r.key.clone(), issue: r.issue.clone(), until: Until::Cleared, owner: String::new() }).collect()
    }

    pub fn has(&self, key: &str) -> bool {
        self.rows.iter().any(|r| r.key == key)
    }

    /// Whether its strip is on the way shut.
    pub fn shuts(&self, key: &str) -> bool {
        self.rows.iter().any(|r| r.key == key && !r.open)
    }

    /// The strip of a closed row has shut: its row goes, and this is where it was. Nothing for a row that has opened again meanwhile.
    pub fn remove_shut(&mut self, key: &str) -> Option<usize> {
        let at = self.rows.iter().position(|r| r.key == key && !r.open)?;
        self.rows.remove(at);
        Some(at)
    }
}

/// What pressing a banner's button or its X comes to.
#[derive(Clone, Debug, PartialEq)]
pub enum Pressed {
    Action(IssueDoes),
    /// The X on an issue that asked to hear about it.
    Dismissed,
    Nothing,
}

impl Banners {
    pub fn show(&mut self, key: &str, issue: Issue, until: Until) {
        self.show_from("", key, issue, until);
    }

    pub fn show_from(&mut self, owner: &str, key: &str, issue: Issue, until: Until) {
        let live_only = telescope_core::ui::LIVE_ONLY_BANNERS.contains(&key);
        let line = if issue.text.is_empty() || live_only { format!("Banner: {}", issue.title) } else { format!("Banner: {}. {}", issue.title, issue.text) };
        telescope_core::diagnostics::events().note(&line);
        if let (START, Until::CameraConnects(id)) = (key, &until) {
            self.start_problems.insert(id.clone(), if issue.text.is_empty() { issue.title.clone() } else { issue.text.clone() });
        }
        self.shown.retain(|b| b.key != key);
        self.shown.push(Banner { key: key.to_string(), issue, until, owner: owner.to_string() });
    }

    /// A camera connected. `shown`: it's the one the window shows.
    pub fn camera_connected(&mut self, id: &str, shown: bool) {
        self.start_problems.remove(id);
        self.shown.retain(|b| match &b.until {
            Until::Connected => !shown,
            Until::CameraConnects(of) | Until::CameraConnectsOrStops(of) => of != id,
            Until::Cleared | Until::CameraStops(_) => true,
        });
    }

    /// A source that wasn't there is offered again, so its last start says nothing about the next one.
    pub fn source_is_back(&mut self, id: &str) {
        self.start_problems.remove(id);
        self.shown.retain(|b| b.key != START || !matches!(&b.until, Until::CameraConnects(of) if of == id));
    }

    /// Why this source's last start came to nothing.
    pub fn start_problem(&self, id: &str) -> Option<&str> {
        self.start_problems.get(id).map(String::as_str)
    }

    /// A start came to nothing without a word from anyone about it, unless that is still to come.
    pub fn note_start_failed(&mut self, id: &str) {
        self.start_problems.entry(id.into()).or_insert_with(|| tr("It couldn't start."));
    }

    pub fn forget_start_problem(&mut self, id: &str) {
        self.start_problems.remove(id);
    }

    /// A camera's stream stopped.
    pub fn camera_stopped(&mut self, id: &str) {
        self.shown.retain(|b| !matches!(&b.until, Until::CameraStops(of) | Until::CameraConnectsOrStops(of) if of == id));
    }

    /// Remove key's banner (all of them without a key); with issue, only while key still shows that one.
    pub fn clear(&mut self, key: Option<&str>, issue: Option<&Issue>) {
        if let Some(issue) = issue {
            if self.issue(key.unwrap_or("")) != Some(issue) {
                return;
            }
        }
        match key {
            Some(key) => self.shown.retain(|b| b.key != key),
            None => self.shown.clear(),
        }
    }

    /// Removes every banner a plugin showed.
    pub fn clear_owned_by(&mut self, plugin: &str) {
        self.shown.retain(|b| b.owner != plugin);
    }

    pub fn issue(&self, key: &str) -> Option<&Issue> {
        self.shown.iter().find(|b| b.key == key).map(|b| &b.issue)
    }

    pub fn keys(&self) -> Vec<String> {
        self.shown.iter().map(|b| b.key.clone()).collect()
    }

    pub fn all(&self) -> &[Banner] {
        &self.shown
    }

    /// The nth button of key's banner: most actions retry or move on, so the banner goes; Copy stays.
    pub fn press(&mut self, key: &str, action: usize) -> Pressed {
        let Some(does) = self.issue(key).and_then(|i| i.actions.get(action)).map(|a| a.does.clone()) else {
            return Pressed::Nothing;
        };
        if !keeps_banner(&does) {
            self.clear(Some(key), None);
        }
        Pressed::Action(does)
    }

    /// The X: the banner goes, and its plugin hears about it when it asked to.
    pub fn dismiss(&mut self, key: &str) -> Pressed {
        let tell = self.issue(key).is_some_and(|i| i.tell_dismiss);
        self.clear(Some(key), None);
        if tell { Pressed::Dismissed } else { Pressed::Nothing }
    }
}

/// Copying a command (an OpenUrl with a copy: scheme, the Rust form of copy_action) leaves the banner up.
pub fn keeps_banner(does: &IssueDoes) -> bool {
    matches!(does, IssueDoes::OpenUrl { url } if url.starts_with(COPY_SCHEME))
}

/// copy_action's Rust form: the text after this goes to the clipboard.
pub const COPY_SCHEME: &str = "copy:";

#[cfg(test)]
mod tests {
    use super::*;

    fn issue(title: &str) -> Issue {
        Issue { title: title.into(), text: String::new(), actions: vec![], kind: "err".into(), details: String::new(), tell_dismiss: false }
    }

    fn shown(rows: &[(&str, &str)]) -> Vec<Banner> {
        rows.iter().map(|(k, t)| Banner { key: k.to_string(), issue: issue(t), until: Until::Cleared, owner: String::new() }).collect()
    }

    #[test]
    fn a_row_that_says_the_same_is_left_alone() {
        let mut view = View::default();
        assert_eq!(view.sync(&shown(&[("a", "One")])), [Edit::Insert(0)]);
        assert_eq!(view.sync(&shown(&[("a", "One")])), []);
    }

    #[test]
    fn a_new_message_under_the_same_key_is_a_revision_in_the_same_place() {
        let mut view = View::default();
        view.sync(&shown(&[("a", "One"), ("b", "Two")]));
        assert_eq!(view.sync(&shown(&[("b", "Two"), ("a", "Other")])), [Edit::Set(0)]);
        assert_eq!((view.rows()[0].key.as_str(), view.rows()[0].rev), ("a", 1));
        assert_eq!(view.rows()[1].rev, 0);
    }

    #[test]
    fn a_gone_key_closes_and_stays_until_it_has_shut_and_a_new_one_goes_after_it() {
        let mut view = View::default();
        view.sync(&shown(&[("a", "One"), ("b", "Two")]));
        assert_eq!(view.sync(&shown(&[("b", "Two")])), [Edit::Set(0)]);
        assert!(!view.rows()[0].open && view.rows()[1].open);
        assert_eq!(view.sync(&shown(&[("b", "Two"), ("c", "Three")])), [Edit::Insert(2)]);
        assert_eq!(view.remove_shut("b"), None, "an open row is never removed");
        assert_eq!(view.remove_shut("a"), Some(0));
        assert_eq!(view.rows().iter().map(|r| r.key.as_str()).collect::<Vec<_>>(), ["b", "c"]);
    }

    #[test]
    fn a_key_that_comes_back_while_closing_opens_again_with_no_new_revision() {
        let mut view = View::default();
        view.sync(&shown(&[("a", "One")]));
        view.sync(&[]);
        assert_eq!(view.sync(&shown(&[("a", "One")])), [Edit::Set(0)]);
        assert!(view.rows()[0].open);
        assert_eq!(view.rows()[0].rev, 0);
        assert_eq!(view.remove_shut("a"), None);
    }

    #[test]
    fn a_connect_and_a_stop_each_end_only_what_they_settle() {
        let up = || {
            let mut banners = Banners::default();
            for (key, until) in [("question", Until::Cleared), ("start", Until::Connected), ("stopped", Until::CameraConnects("a".into())),
                                 ("hot", Until::CameraStops("a".into())), ("taken", Until::CameraConnectsOrStops("a".into()))] {
                banners.show(key, issue(key), until);
            }
            banners
        };
        for (id, shown, left) in [("a", true, vec!["question", "hot"]), ("a", false, vec!["question", "start", "hot"]),
                                  ("b", true, vec!["question", "stopped", "hot", "taken"]), ("b", false, vec!["question", "start", "stopped", "hot", "taken"])] {
            let mut banners = up();
            banners.camera_connected(id, shown);
            assert_eq!(banners.keys(), left, "{id} connected, shown: {shown}");
        }
        let mut banners = up();
        banners.camera_stopped("b");
        assert_eq!(banners.keys().len(), 5);
        banners.camera_stopped("a");
        assert_eq!(banners.keys(), ["question", "start", "stopped"]);
    }

    #[test]
    fn a_banner_that_names_another_program_is_logged_by_its_title_only() {
        let mut banners = Banners::default();
        let named = Issue { text: "Zzprogram is using most of the processor.".into(), ..issue("Telescope is falling behind") };
        banners.show(telescope_core::ui::LIVE_ONLY_BANNERS[0], named.clone(), Until::Cleared);
        banners.show("other", Issue { text: "Visible in the log text.".into(), ..issue("Other") }, Until::Cleared);
        let log = telescope_core::diagnostics::events().lines(400).join("\n");
        assert!(log.contains("Banner: Telescope is falling behind"), "{log}");
        assert!(!log.contains("Zzprogram"), "{log}");
        assert!(log.contains("Visible in the log text."), "every other banner still logs its text");
        assert_eq!(banners.issue(telescope_core::ui::LIVE_ONLY_BANNERS[0]), Some(&named), "it is still shown in full");
    }
}
