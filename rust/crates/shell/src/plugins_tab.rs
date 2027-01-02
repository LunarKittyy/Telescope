//! The Plugins tab of Settings as data: every plugin, built in or added, as a tile with its switch, grouped by
//! what it's for, with the search and the All / On / Off filter, the Added plugins box, the update switches and the vision download.
//!
//! Nothing here draws. A change is asked for with `request`, which says whether the person has to answer a question first; `commit` then
//! does it and says what to tell them. `run` does both for the tests, which answer the questions themselves like the Python ones.

use telescope_core::i18n::Fields;
use crate::texts::{fill, trn};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use telescope_core::i18n::{tr, tr_ctx};
use telescope_core::plugin::{PluginInfo, PLUGIN_CATEGORIES};
use telescope_core::vision::{PackZip, VisionPack, VisionService};
use telescope_core::plugin_admin::{AddedPlugin, InstallFailure, PluginAdmin, AUTO_UPDATE, CHECK_UPDATES};

pub const DOCS_URL: &str = "https://telescope.webcam/reference/plugins/";

/// Each group's icon on its heading (CATEGORY_LOOK); its colour is the group's hue.
pub fn group_icon(group: &str) -> &'static str {
    match group {
        "sources" => "devices",
        "camera" => "camera",
        "look" => "colour",
        "vision" => "skeleton",
        "preview" => "eye",
        "on_screen" => "image",
        "sound" => "mic",
        "streaming" => "broadcast",
        _ => "plug",
    }
}

/// The words the settings search finds the Plugins tab and its groups by.
pub fn search_keywords() -> String {
    tr_ctx("search", "plugins extensions addons add ons modules features turn off on disable enable install zip")
}

/// The narrowest a tile gets before the grid drops to fewer columns.
pub const TILE_MIN: f32 = 230.0;
pub const COLUMNS_MAX: usize = 3;
pub const TILE_GAP: f32 = 10.0;

/// _TileGrid.columns: three when there's room, else two, one only when very narrow.
pub fn columns(width: f32) -> usize {
    let fit = ((width + TILE_GAP) / (TILE_MIN + TILE_GAP)).floor() as usize;
    let least = if width < TILE_MIN * 2.0 - 60.0 { 1 } else { 2 };
    least.max(COLUMNS_MAX.min(fit))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Filter {
    All,
    On,
    Off,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Badge {
    pub text: String,
    /// "lock", "vision", "added", "lab" or "limited".
    pub kind: String,
}

/// A link in a tile's text: what it says and where it goes.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Link {
    pub text: String,
    pub url: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Tile {
    pub name: String,
    pub title: String,
    pub about: String,
    pub icon: String,
    pub group: String,
    pub on: bool,
    pub locked: bool,
    /// The switch can be used (a locked one can't, nor one with no download to wait for).
    pub enabled: bool,
    pub tooltip: String,
    pub note: String,
    pub note_kind: String,
    /// A link that goes with the note (a newer release).
    pub note_link: Option<Link>,
    /// An update waits for the person to look at what it asks for.
    pub reviews: bool,
    /// What an added plugin is allowed to do, in words.
    pub asks: Vec<String>,
    /// "By {author}." and the repo as a link, for an added plugin.
    pub byline: String,
    pub byline_link: Option<Link>,
    pub badges: Vec<Badge>,
    pub optional: bool,
    pub when_off: String,
    /// More words the searches find it by.
    pub keywords: String,
    /// An added plugin: it has a remove button.
    pub added: bool,
    /// What the search looks through: name, description and for an added one its author.
    pub haystack: String,
}

impl Tile {
    /// What an added plugin is allowed to do as one text for its tooltip, "" for a built-in one.
    pub fn can(&self) -> String {
        if self.asks.is_empty() {
            return if self.added { tr("No permissions needed") } else { String::new() };
        }
        fill(&tr("It can:\n{permissions}"), &[("permissions", &listed(&self.asks))])
    }
}

/// Permissions in words, each on a line of its own.
fn listed(asks: &[String]) -> String {
    asks.iter().map(|what| format!("• {what}")).collect::<Vec<_>>().join("\n")
}

#[derive(Clone, Debug, PartialEq)]
pub struct Group {
    pub id: String,
    pub title: String,
    pub tiles: Vec<Tile>,
    /// The vision download's own button, on the group the plugins that use it are in.
    pub remove_pack: bool,
    pub status: String,
}

/// category_of: a plugin's group, Extras for one that names none of them.
pub fn category_of(value: &str) -> &str {
    if PLUGIN_CATEGORIES.iter().any(|(id, _)| *id == value) { value } else { "extras" }
}

/// What a question box asks (_ask): its title, the text, the button that agrees and whether it's a warning.
#[derive(Clone, Debug, PartialEq)]
pub struct Question {
    pub title: String,
    pub text: String,
    pub yes: String,
    pub danger: bool,
}

/// The switch-off question's text: what there is to say about the plugin, then that its settings are kept.
fn switch_off_text(parts: &[&str]) -> String {
    let kept = tr("Its settings are saved for when you switch it back on.");
    parts.iter().copied().filter(|p| !p.is_empty()).chain([kept.as_str()]).collect::<Vec<_>>().join("\n\n")
}

fn question(title: String, text: String, yes: String, danger: bool) -> Question {
    Question { title, text, yes, danger }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoticeKind {
    Info,
    Warning,
}

/// A message box with nothing to decide.
#[derive(Clone, Debug, PartialEq)]
pub struct Notice {
    pub kind: NoticeKind,
    pub title: String,
    pub text: String,
}

fn warning(title: &str, text: String) -> Notice {
    Notice { kind: NoticeKind::Warning, title: tr(title), text }
}

/// The settings couldn't be reset, and are as they were.
pub fn reset_failed(error: &str) -> Notice {
    warning("Couldn't reset", fill(&tr("Telescope couldn't reset the settings: {error}"), &[("error", error)]))
}

/// A reset didn't go through because a new copy wouldn't start: the old settings are back.
pub fn reset_not_restarted() -> Notice {
    warning("Couldn't reset", tr("Telescope couldn't restart and your settings are as they were. Try again, or close Telescope and open it again."))
}

/// A new copy wouldn't start, so this one carries on.
pub fn restart_failed() -> Notice {
    warning("Couldn't restart", tr("Telescope couldn't restart. Close Telescope and open it again to apply your changes."))
}

fn info(title: &str, text: String) -> Notice {
    Notice { kind: NoticeKind::Info, title: tr(title), text }
}

/// What the tab was asked to change.
#[derive(Clone, Debug, PartialEq)]
pub enum Request {
    /// A tile's switch (built in, optional or added).
    Switch { name: String, on: bool },
    AllOn,
    Remove { name: String },
    /// The update that waits for this plugin, with what it asks for.
    Review { name: String },
    RemovePack,
    Install { path: PathBuf },
    CheckUpdates(bool),
    AutoUpdate(bool),
    /// Restart now; streaming is whether a stream is running.
    Restart { streaming: bool },
    /// Puts every switch that waits on a restart back to how it is in the running app.
    Revert,
    /// Reset all settings (General tab); streaming is whether a stream is running.
    ResetAll { streaming: bool },
}

/// What happens once any question is agreed to.
#[derive(Clone, Debug, PartialEq)]
pub enum Commit {
    Builtin { name: String, on: bool },
    Optional { name: String, on: bool },
    DownloadThenOn { name: String },
    Added { name: String, on: bool },
    AllOn,
    Remove { name: String },
    Update { name: String, allowed: Vec<String> },
    RemovePack,
    Install { path: PathBuf, replace: bool },
    Updates { key: &'static str, on: bool },
    Revert,
    Restart,
    ResetAll,
}

/// What a request did: what to tell the person, and whether Telescope is to start again.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Outcome {
    pub notices: Vec<Notice>,
    pub restart: bool,
    /// The settings are to be reset first (the window does that, then restarts).
    pub reset_settings: bool,
}

pub enum Step {
    Done(Outcome),
    Ask(Question, Commit),
}

/// What the banner over the restart bar shows for a pack download: its name, how far it is (None: size not known) and what went wrong.
#[derive(Clone, Debug, PartialEq)]
pub struct DownloadBanner {
    pub title: String,
    pub percent: Option<u8>,
    pub error: String,
    /// The tooltip's second line.
    pub detail: String,
}

/// The banner for one pack download: its progress while it runs, the error it reported once it has failed, nothing otherwise.
/// A pack's download gets its banner by calling this with its own title, the tooltip's line while it runs (`detail`), the one after
/// a failure (`retry`) and its numbers.
pub fn download_banner(title: &str, detail: &str, retry: &str, running: bool, done: u64, size: u64, error: &str) -> Option<DownloadBanner> {
    if running {
        let percent = (done * 100).checked_div(size).map(|p| p.min(99) as u8);
        Some(DownloadBanner { title: title.to_string(), percent, error: String::new(), detail: detail.to_string() })
    } else if !error.is_empty() {
        Some(DownloadBanner {
            title: title.to_string(), percent: None, error: fill(&tr("The download didn't work. {error}"), &[("error", error)]),
            detail: retry.to_string(),
        })
    } else {
        None
    }
}

/// The vision pack's download as the tab sees it (VisionDownload).
pub trait Download {
    fn ready(&self) -> bool;
    fn available(&self) -> bool;
    fn running(&self) -> bool;
    fn size_mb(&self) -> u64;
    /// This optional plugin gets switched on once the download is done.
    fn is_waiting(&self, name: &str) -> bool;
    /// What went wrong last time, for the plugin that was waiting.
    fn error(&self) -> String;
    fn failed_for(&self) -> String;
    /// Bytes so far and in all (0: not known).
    fn progress(&self) -> (u64, u64);
    fn start(&self, switch_on: &str);
    fn remove(&self) -> Result<(), String>;
    /// A pack zip chosen in Install: NotPack when it isn't one, Busy while that pack is downloading or installing, else it installs in
    /// the background like the download.
    fn install_pack_zip(&self, _archive: &std::path::Path) -> PackZip {
        PackZip::NotPack
    }
    /// Where the high quality cutout's download is (its own pack, with nothing to switch on).
    fn cutout(&self) -> VisionPack {
        VisionPack::default()
    }
}

/// The app's one download, from the vision service.
pub struct VisionDownload {
    service: Arc<dyn VisionService>,
    waiting: Mutex<Vec<String>>,
}

impl VisionDownload {
    pub fn new(service: Arc<dyn VisionService>) -> VisionDownload {
        VisionDownload { service, waiting: Mutex::new(Vec::new()) }
    }
}

impl Download for VisionDownload {
    fn ready(&self) -> bool {
        self.service.pack().ready
    }
    fn available(&self) -> bool {
        self.service.pack().available
    }
    fn running(&self) -> bool {
        self.service.pack().downloading
    }
    fn size_mb(&self) -> u64 {
        self.service.pack().size_mb.max(1)
    }
    fn install_pack_zip(&self, archive: &std::path::Path) -> PackZip {
        self.service.install_pack_zip(archive)
    }
    fn is_waiting(&self, name: &str) -> bool {
        self.running() && self.waiting.lock().unwrap_or_else(|e| e.into_inner()).iter().any(|n| n == name)
    }
    fn error(&self) -> String {
        self.service.pack().error
    }
    fn failed_for(&self) -> String {
        self.service.pack().failed_for
    }
    fn progress(&self) -> (u64, u64) {
        let pack = self.service.pack();
        (pack.done, pack.size)
    }
    fn start(&self, switch_on: &str) {
        if !switch_on.is_empty() {
            let mut waiting = self.waiting.lock().unwrap_or_else(|e| e.into_inner());
            if !self.service.pack().downloading {
                waiting.clear();
            }
            if !waiting.iter().any(|n| n == switch_on) {
                waiting.push(switch_on.to_string());
            }
        }
        self.service.download(switch_on);
    }
    fn remove(&self) -> Result<(), String> {
        self.service.remove_pack()
    }
    fn cutout(&self) -> VisionPack {
        self.service.matting_pack()
    }
}

/// No vision download in this build: nothing to fetch and nothing there.
pub struct NoVision;

impl Download for NoVision {
    fn ready(&self) -> bool { false }
    fn available(&self) -> bool { false }
    fn running(&self) -> bool { false }
    fn size_mb(&self) -> u64 { 1 }
    fn is_waiting(&self, _: &str) -> bool { false }
    fn error(&self) -> String { String::new() }
    fn failed_for(&self) -> String { String::new() }
    fn progress(&self) -> (u64, u64) { (0, 0) }
    fn start(&self, _: &str) {}
    fn remove(&self) -> Result<(), String> {
        Ok(())
    }
}

/// The Check for updates and Install updates without asking switches under the Added plugins.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct UpdateRows {
    pub check_on: bool,
    pub auto_on: bool,
    /// The red switch can't go on without the check.
    pub auto_enabled: bool,
}

pub struct Panel {
    pub builtins: Vec<PluginInfo>,
    reserved: BTreeSet<String>,
    /// The names of the plugins running now.
    running: BTreeSet<String>,
    /// Why each added plugin that's on didn't start this time.
    problems: BTreeMap<String, String>,
    /// Plugins switched off this run after an error, by name (the error is for diagnostics, not the tile).
    pub stopped: BTreeMap<String, String>,
    /// Added plugins that are on but held back at the start by a built-in plugin they need: not a switch a restart changes.
    pub blocked: BTreeSet<String>,
    pub admin: Arc<dyn PluginAdmin>,
    download: Box<dyn Download>,
    pub installed: Vec<AddedPlugin>,
    pub groups: Vec<Group>,
    pub pending: BTreeSet<String>,
    pub all_on_enabled: bool,
    /// Under the groups: the update switches, when something added can be updated.
    pub update_rows: Option<UpdateRows>,
    vision_group: String,
    /// Revert just ran and left changes that are not switches (a removal, an update), which only a restart applies.
    left_after_revert: bool,
    /// The updates somebody allowed here.
    reviewed: BTreeSet<String>,
}

/// The text with its <a href> tags taken out, and the first link in it.
pub fn split_link(text: &str) -> (String, Option<Link>) {
    let Some(open) = text.find("<a href=\"") else { return (text.to_string(), None) };
    let rest = &text[open + 9..];
    let Some(quote) = rest.find("\">") else { return (text.to_string(), None) };
    let url = rest[..quote].to_string();
    let words = &rest[quote + 2..];
    let Some(end) = words.find("</a>") else { return (text.to_string(), None) };
    let link = Link { text: words[..end].to_string(), url };
    (format!("{}{}{}", &text[..open], link.text, &words[end + 4..]), Some(link))
}

impl Panel {
    pub fn new(builtins: Vec<PluginInfo>, running: BTreeSet<String>, problems: BTreeMap<String, String>, admin: Arc<dyn PluginAdmin>,
               download: Box<dyn Download>) -> Panel {
        let reserved = builtins.iter().map(|p| p.name.clone()).collect();
        let mut panel = Panel {
            builtins, reserved, running, problems, stopped: BTreeMap::new(), blocked: BTreeSet::new(), admin, download, installed: vec![], groups: vec![], pending: BTreeSet::new(),
            all_on_enabled: false, update_rows: None, vision_group: String::new(), left_after_revert: false, reviewed: BTreeSet::new(),
        };
        panel.refresh();
        panel
    }

    /// Changes whenever the download moves on, so the window knows when to show the tiles again.
    pub fn download_sign(&self) -> String {
        let dl = &self.download;
        let (done, size) = dl.progress();
        let cutout = dl.cutout();
        format!("{} {} {} {} {} {} {} {}", dl.ready(), dl.running(), (done * 100).checked_div(size).unwrap_or(0), dl.error(), dl.failed_for(),
                cutout.downloading, (cutout.done * 100).checked_div(cutout.size).unwrap_or(0), cutout.error)
    }

    /// How many switches, installs and removals wait for Telescope to start again.
    pub fn pending_changes(&self) -> usize {
        self.pending.len()
    }

    /// Rebuilds the tiles from the switches as saved now.
    pub fn refresh(&mut self) {
        let (off, on) = (self.admin.builtin_off(), self.admin.optional_on());
        self.pending.clear();
        self.installed = self.admin.find_installed();
        self.all_on_enabled = self.builtins.iter().any(|p| !p.required && if p.optional { on.contains(&p.name) } else { off.contains(&p.name) });
        let mut tiles: Vec<(String, Vec<Tile>)> = PLUGIN_CATEGORIES.iter().map(|(id, _)| (id.to_string(), vec![])).collect();
        let stopped = self.stopped.clone();
        let add = |tiles: &mut Vec<(String, Vec<Tile>)>, mut tile: Tile| {
            if stopped.contains_key(&tile.name) {
                tile.note = tr("Stopped after an error. It's off until Telescope restarts, which tries it again.");
                tile.note_kind = "status_err".into();
                tile.note_link = None;
            }
            if let Some((_, list)) = tiles.iter_mut().find(|(id, _)| *id == tile.group) {
                list.push(tile);
            }
        };
        for p in &self.builtins.clone() {
            let tile = if p.optional { self.optional_tile(p, on.contains(&p.name)) } else { self.builtin_tile(p, p.required || !off.contains(&p.name)) };
            add(&mut tiles, tile);
        }
        for item in &self.installed.clone() {
            let tile = if item.dev { self.dev_tile(item) } else { self.added_tile(item) };
            add(&mut tiles, tile);
        }
        let vision: Vec<&str> = self.builtins.iter().filter(|p| p.optional && p.needs_vision).map(|p| category_of(&p.category)).collect();
        self.vision_group = if vision.contains(&"vision") { "vision".into() } else { vision.first().map(|s| s.to_string()).unwrap_or_default() };
        let remove_pack = self.remove_pack_shown(&on);
        let status = self.vision_status();
        self.groups = PLUGIN_CATEGORIES.iter().filter_map(|(id, name)| {
            let mut list = tiles.iter().find(|(g, _)| g == id).map(|(_, t)| t.clone()).unwrap_or_default();
            list.sort_by_key(|t| t.title.to_lowercase());
            let mine = *id == self.vision_group;
            (!list.is_empty()).then(|| Group { id: id.to_string(), title: tr(name), tiles: list, remove_pack: mine && remove_pack, status: if mine { status.clone() } else { String::new() } })
        }).collect();
        self.update_rows = self.installed.iter().any(|i| !i.dev).then(|| {
            let check_on = self.admin.switch(CHECK_UPDATES, true);
            let auto_on = check_on && self.admin.switch(AUTO_UPDATE, false);
            UpdateRows { check_on, auto_on, auto_enabled: check_on || auto_on }
        });
        let there: BTreeSet<&str> = self.installed.iter().map(|i| i.name.as_str()).collect();
        let removed: Vec<String> = self.running.iter().filter(|n| !self.reserved.contains(*n) && !there.contains(n.as_str())).cloned().collect();
        self.pending.extend(removed);
    }

    fn base(&self, title: String, about: String, icon: &str, group: &str, on: bool) -> Tile {
        Tile {
            name: String::new(), haystack: format!("{title} {about}").to_lowercase(), title, about, icon: icon.into(), group: group.into(), on,
            locked: false, enabled: true, tooltip: String::new(), note: String::new(), note_kind: "dim".into(), note_link: None, reviews: false, asks: vec![],
            byline: String::new(), byline_link: None, badges: vec![], optional: false, when_off: String::new(), keywords: String::new(), added: false,
        }
    }

    fn of_builtin(&self, p: &PluginInfo, on: bool) -> Tile {
        let mut tile = self.base(tr(if p.title.is_empty() { &p.name } else { &p.title }), tr(&p.about), &p.icon, category_of(&p.category), on);
        tile.name = p.name.clone();
        tile.optional = p.optional;
        tile.when_off = if p.when_off.is_empty() { String::new() } else { tr(&p.when_off) };
        if !p.keywords.is_empty() {
            tile.keywords = tr_ctx("search", &p.keywords);
            tile.haystack = format!("{} {}", tile.haystack, tile.keywords.to_lowercase());
        }
        if p.lab {
            tile.badges.push(Badge { text: tr("Lab"), kind: "lab".into() });
        }
        if p.limited {
            tile.badges.push(Badge { text: tr("Limited"), kind: "limited".into() });
        }
        tile
    }

    /// _tile's pending: the plugin waits on a restart.
    fn waits(&mut self, tile: &mut Tile) {
        self.pending.insert(tile.name.clone());
    }

    fn builtin_tile(&mut self, p: &PluginInfo, on: bool) -> Tile {
        let mut tile = self.of_builtin(p, on);
        if p.required {
            tile.on = true;
            tile.locked = true;
            tile.enabled = false;
            tile.tooltip = tr("This plugin can't be switched off. Telescope needs it to work.");
            tile.badges.push(Badge { text: tr("Required"), kind: "lock".into() });
            return tile;
        }
        if on != self.running.contains(&p.name) {
            self.waits(&mut tile);
        }
        tile
    }

    /// An optional built-in plugin: off until switched on, which first downloads what it needs.
    fn optional_tile(&mut self, p: &PluginInfo, on: bool) -> Tile {
        let mut tile = self.of_builtin(p, on);
        let dl = &self.download;
        let needs = p.needs_vision && !dl.ready();
        let downloading = p.needs_vision && dl.running() && dl.is_waiting(&p.name);
        let (mut note, mut kind) = (String::new(), "dim");
        if downloading {
            let (done, size) = dl.progress();
            note = (done * 100).checked_div(size).map_or_else(|| tr("Downloading…"), |percent| fill(&tr("Downloading… {percent}%"), &[("percent", &percent.min(99).to_string())]));
            kind = "status_warn";
        } else if dl.failed_for() == p.name && !dl.error().is_empty() {
            note = fill(&tr("The download failed. {error}"), &[("error", &dl.error())]);
            kind = "status_err";
        } else if needs && !dl.available() {
            note = tr("The plugin can't be switched on until there's a download for this computer.");
            kind = "status_err";
        } else if on && needs {
            note = fill(&tr("The plugin's download (about {mb} MB) is missing. Switch the plugin off and on again to download it."), &[("mb", &dl.size_mb().to_string())]);
            kind = "status_warn";
        }
        // One that is on already can still be switched off
        tile.enabled = (on || !needs || dl.available()) && !(dl.running() && dl.is_waiting(&p.name));
        tile.note = note;
        tile.note_kind = kind.into();
        if p.needs_vision {
            tile.badges.push(Badge { text: tr("Vision download required"), kind: "vision".into() });
        }
        if on != self.running.contains(&p.name) && !needs {
            self.waits(&mut tile);
        }
        tile
    }

    fn remove_pack_shown(&self, on: &BTreeSet<String>) -> bool {
        let dl = &self.download;
        dl.ready() && !dl.running() && !self.builtins.iter().any(|p| p.optional && p.needs_vision && (on.contains(&p.name) || self.running.contains(&p.name)))
    }

    fn vision_status(&self) -> String {
        let dl = &self.download;
        if dl.ready() || dl.running() || dl.available() {
            String::new()
        } else {
            tr("There's no vision download for this computer yet.")
        }
    }

    fn added_tile(&mut self, item: &AddedPlugin) -> Tile {
        let title = format!("{} {}", item.title, item.version).trim().to_string();
        let mut tile = self.base(title, item.description.clone(), "plug", category_of(&item.category), item.enabled);
        tile.name = item.name.clone();
        tile.added = true;
        tile.asks = item.asks.iter().map(|(_, what)| what.clone()).collect();
        tile.haystack = format!("{} {} {}", tile.title, tile.about, item.author).to_lowercase();
        if !item.author.is_empty() {
            tile.byline = fill(&tr("By {author}."), &[("author", &item.author)]);
        }
        if !item.repo.is_empty() {
            // The address without https://, as a link
            let shown = item.repo.split_once("://").map(|(_, rest)| rest).unwrap_or(&item.repo).trim_end_matches('/').to_string();
            tile.byline_link = Some(Link { text: shown, url: item.repo.clone() });
        }
        let release = if self.admin.switch(CHECK_UPDATES, true) { self.admin.newer_release(&item.name) } else { None };
        let (mut pending, mut note, mut kind) = (false, String::new(), "dim");
        if let (Some(version), true, false) = (self.admin.auto_updated(&item.name), item.enabled, item.changed) {
            note = fill(&if self.reviewed.contains(&item.name) { tr("Updated to {version}. The new version runs after Telescope restarts.") } else { tr("Updated to {version} automatically. The new version runs after Telescope restarts.") }, &[("version", &version)]);
            pending = true;
        } else if !item.problem.is_empty() {
            note = item.problem.clone();
            kind = "status_err";
        } else if item.changed {
            note = tr("Off since the plugin's files changed after you switched it on. Switch it on again if you trust the new version.");
            kind = "status_warn";
        } else if item.enabled && self.blocked.contains(&item.name) {
            // Held back at the start by a plugin it needs: not a failure and not a switch, so nothing waits for a restart until that plugin is back
            note = self.needs_note(&item.needs);
            kind = "status_warn";
            pending = note.is_empty();
        } else if item.enabled && self.problems.contains_key(&item.name) {
            note = fill(&tr("Couldn't start: {problem}"), &[("problem", self.problems[&item.name].trim_end_matches('.'))]);
            kind = "status_err";
            pending = true; // a restart tries it again
        } else if item.enabled && !self.needs_note(&item.needs).is_empty() {
            note = self.needs_note(&item.needs);
            kind = "status_warn";
            pending = item.enabled != self.running.contains(&item.name);
        } else if item.enabled != self.running.contains(&item.name) {
            pending = true;
        }
        if let Some(update) = self.admin.waiting_update(&item.name) {
            let waits = fill(&tr("Version {version} needs new permissions and waits for you."), &[("version", &update.version)]);
            note = if note.is_empty() { waits } else { format!("{note} {waits}") };
            kind = "status_warn";
            tile.reviews = true;
        } else if note.is_empty() {
            if let Some(release) = release {
                // Translators: keep the <a href="{url}"> link
                let text = fill(&tr("Version {version} is out. <a href=\"{url}\">Download it from the plugin's release page</a> and install it here."),
                                &[("version", &release.tag), ("url", &release.page)]);
                let (plain, link) = split_link(&text);
                note = plain;
                tile.note_link = link;
                kind = "status_warn";
            }
        }
        tile.note = note;
        tile.note_kind = kind.into();
        tile.badges.push(Badge { text: tr("Added"), kind: "added".into() });
        // One that's on can always be switched off
        tile.enabled = item.problem.is_empty() || item.enabled;
        if pending {
            self.waits(&mut tile);
        }
        tile
    }

    /// A plugin telescope-rs dev --plugin loads from where it's written: always on, nothing to switch or remove.
    fn dev_tile(&self, item: &AddedPlugin) -> Tile {
        let title = format!("{} {}", item.title, item.version).trim().to_string();
        let mut tile = self.base(title, item.description.clone(), "plug", category_of(&item.category), true);
        tile.name = item.name.clone();
        tile.locked = true;
        tile.enabled = false;
        tile.added = false;
        tile.asks = item.asks.iter().map(|(_, what)| what.clone()).collect();
        tile.tooltip = tr("This plugin is always on while `telescope-rs dev --plugin` loads it.");
        tile.badges.push(Badge { text: tr("Being written"), kind: "added".into() });
        if !item.problem.is_empty() || self.problems.contains_key(&item.name) {
            let why = if item.problem.is_empty() { &self.problems[&item.name] } else { &item.problem };
            tile.note = fill(&tr("Couldn't start: {problem}"), &[("problem", why.trim_end_matches('.'))]);
            tile.note_kind = "status_err".into();
        } else {
            tile.note = fill(&tr("Loaded from {folder} by telescope-rs dev. Saving a file in that folder restarts Telescope."), &[("folder", &item.folder.to_string_lossy())]);
        }
        tile
    }

    /// The tiles the search and filter leave, group by group (empty groups dropped), each with its "n of m on".
    pub fn shown(&self, query: &str, filter: Filter) -> Vec<(Group, String)> {
        let words: Vec<String> = query.to_lowercase().split_whitespace().map(String::from).collect();
        self.groups.iter().filter_map(|g| {
            let tiles: Vec<Tile> = g.tiles.iter().filter(|t| {
                words.iter().all(|w| t.haystack.contains(w)) && (filter == Filter::All || t.on == (filter == Filter::On))
            }).cloned().collect();
            let on = g.tiles.iter().filter(|t| t.on).count();
            // Translators: next to a group's name on the Plugins tab, how many of its plugins are switched on
            let count = fill(&tr("{on} of {total} on"), &[("on", &on.to_string()), ("total", &g.tiles.len().to_string())]);
            (!tiles.is_empty()).then(|| (Group { tiles, ..g.clone() }, count))
        }).collect()
    }

    /// The names of the tiles the search and the filter leave, group by group, in order.
    pub fn shown_tiles(&self, query: &str, filter: Filter) -> Vec<String> {
        self.shown(query, filter).into_iter().flat_map(|(g, _)| g.tiles.into_iter().map(|t| t.title)).collect()
    }

    /// What the empty list says.
    pub fn empty_note(query: &str, filter: Filter) -> String {
        if !query.trim().is_empty() {
            fill(&tr("No plugins match “{text}”."), &[("text", query.trim())])
        } else if filter == Filter::Off {
            tr("Every plugin is switched on.")
        } else {
            tr("No plugin is switched on.")
        }
    }

    /// The banner for the pack download under way or just failed, None when there is nothing to say.
    pub fn download_banner(&self) -> Option<DownloadBanner> {
        let dl = &self.download;
        let (done, size) = dl.progress();
        let vision = download_banner(
            &tr("Downloading the vision pack"),
            &fill(&tr("This one-time download (about {mb} MB) is shared by every plugin that finds people in the picture."), &[("mb", &dl.size_mb().to_string())]),
            &tr("Switch on a plugin that needs the vision pack to try again."), dl.running(), done, size, &dl.error());
        let cutout = dl.cutout();
        let high = download_banner(
            &tr("Downloading the high quality cutout"),
            &fill(&tr("This one-time download (about {mb} MB) gives the Background cutout cleaner edges."), &[("mb", &cutout.size_mb.to_string())]),
            &tr("Press Download on the Background card to try again."), cutout.downloading, cutout.done, cutout.size, &cutout.error);
        // One banner at a time: a download under way wins over a failure, the vision pack over the cutout
        let running = |b: &Option<DownloadBanner>| b.as_ref().is_some_and(|b| b.error.is_empty());
        if running(&vision) || !running(&high) && vision.is_some() { vision } else { high }
    }

    pub fn footer_note(&self) -> String {
        if self.left_after_revert {
            return trn("Switches are back as they were. {n} other change still needs a restart", "Switches are back as they were. {n} other changes still need a restart", self.pending.len());
        }
        trn("Restart to apply {n} change", "Restart to apply {n} changes", self.pending.len())
    }

    /// The tab's name, with how many built-in plugins are off this run.
    pub fn tab_title(off: usize) -> String {
        if off == 0 { String::new() } else { tr("Plugins ({n} off)").field("n", off.to_string()) }
    }

    fn tile(&self, name: &str) -> Option<Tile> {
        self.groups.iter().flat_map(|g| g.tiles.iter()).find(|t| t.name == name).cloned()
    }

    fn item(&self, name: &str) -> Option<AddedPlugin> {
        self.installed.iter().find(|i| i.name == name).cloned()
    }

    // ── Changing things ───────────────────────────────────────────────────────

    /// What a change asks first, or does it at once when there's nothing to ask.
    pub fn request(&mut self, request: Request) -> Step {
        match request {
            Request::Switch { name, on } => self.switch(&name, on),
            Request::AllOn => Step::Done(self.commit(Commit::AllOn)),
            Request::Remove { name } => {
                let Some(item) = self.item(&name) else { return Step::Done(Outcome::default()) };
                let folder = item.folder.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                Step::Ask(question(
                    fill(&tr("Remove {plugin}?"), &[("plugin", &item.title)]),
                    fill(&tr("The plugin's folder ({folder}) is deleted from the plugins folder."), &[("folder", &folder)]),
                    tr("Remove"), true), Commit::Remove { name })
            }
            Request::Review { name } => {
                let (Some(item), Some(update)) = (self.item(&name), self.admin.waiting_update(&name)) else { self.refresh(); return Step::Done(Outcome::default()) };
                let asks: Vec<String> = update.asks.iter().map(|(_, what)| what.clone()).collect();
                let text = fill(&tr("The new version needs these permissions as well:\n\n{permissions}\n\nVersion {version} stays on if you don't update."), &[("permissions", &listed(&asks)), ("version", &item.version)]);
                Step::Ask(question(fill(&tr("Update {plugin} to {version}?"), &[("plugin", &item.title), ("version", &update.version)]), text, tr("Update"), true),
                          Commit::Update { name, allowed: update.asks.into_iter().map(|(id, _)| id).collect() })
            }
            Request::RemovePack => Step::Ask(question(
                tr("Remove the download?"),
                fill(&tr("This frees about {mb} MB. Switching on an optional plugin downloads the files again."), &[("mb", &self.download.size_mb().to_string())]),
                tr("Remove"), false), Commit::RemovePack),
            Request::Install { path } => self.install(path, false),
            Request::CheckUpdates(on) => Step::Done(self.commit(Commit::Updates { key: CHECK_UPDATES, on })),
            Request::AutoUpdate(on) => {
                if !on {
                    return Step::Done(self.commit(Commit::Updates { key: AUTO_UPDATE, on }));
                }
                Step::Ask(question(
                    tr("Install plugin updates without asking?"),
                    tr("Telescope will install new versions of the plugins you switched on and switch them on too, without showing them to you first.\n\nWhoever controls a plugin's repo on GitHub (its author, or anyone who gets into their account) can then run new code on this computer every time they publish a release. Only switch this on if you trust all of them with that."),
                    tr("Switch on"), true), Commit::Updates { key: AUTO_UPDATE, on })
            }
            Request::Revert => Step::Done(self.commit(Commit::Revert)),
            Request::ResetAll { streaming } => Step::Ask(question(
                tr("Reset all settings?"),
                if streaming {
                    tr("Every setting will go back to default. Telescope will restart and the stream will stop. Your paired phones, presets and notes aren't reset.")
                } else {
                    tr("Every setting will go back to default and Telescope will restart. Your paired phones, presets and notes aren't reset.")
                },
                tr("Reset"), true), Commit::ResetAll),
            Request::Restart { streaming } => {
                if streaming {
                    Step::Ask(question(tr("Restart Telescope now?"), tr("Streaming stops while Telescope restarts. Restarting takes a few seconds."), tr("Restart"), false), Commit::Restart)
                } else {
                    Step::Done(self.commit(Commit::Restart))
                }
            }
        }
    }

    /// What a plugin's needs lack after the next start, in the tile's words ("" when nothing): the built-in plugins that are off, and the
    /// names this Telescope doesn't have.
    fn needs_note(&self, needs: &[String]) -> String {
        let (off, on) = (self.admin.builtin_off(), self.admin.optional_on());
        let (mut gone, mut unknown) = (Vec::new(), Vec::new());
        for n in needs {
            match self.builtins.iter().find(|b| b.name == *n) {
                Some(b) if b.required || if b.optional { on.contains(n) } else { !off.contains(n) } => {}
                Some(b) => gone.push(tr(if b.title.is_empty() { &b.name } else { &b.title })),
                None => unknown.push(n.clone()),
            }
        }
        let mut parts = Vec::new();
        if !gone.is_empty() {
            parts.push(trn("It needs {plugins}, which is switched off. Switch it on too.", "It needs {plugins}, which are switched off. Switch them on too.", gone.len())
                .field("plugins", crate::texts::and_list(&gone)));
        }
        if !unknown.is_empty() {
            parts.push(trn("It needs a plugin called {plugins}, which this version of Telescope doesn't have.", "It needs plugins called {plugins}, which this version of Telescope doesn't have.", unknown.len())
                .field("plugins", crate::texts::and_list(&unknown)));
        }
        parts.join(" ")
    }

    /// The titles of the added plugins switched on that need the built-in plugin name.
    fn needed_by(&self, name: &str) -> Vec<String> {
        self.installed.iter().filter(|i| i.enabled && i.needs.iter().any(|n| n == name)).map(|i| if i.title.is_empty() { i.name.clone() } else { i.title.clone() }).collect()
    }

    /// The line the switch-off question adds for the added plugins that need name, "" when none do.
    fn needed_by_text(&self, name: &str) -> String {
        let users = self.needed_by(name);
        if users.is_empty() {
            return String::new();
        }
        trn("{plugins} needs it and won't start without it.", "{plugins} need it and won't start without it.", users.len()).field("plugins", crate::texts::and_list(&users))
    }

    fn switch(&mut self, name: &str, on: bool) -> Step {
        let Some(tile) = self.tile(name) else { return Step::Done(Outcome::default()) };
        if tile.added {
            let item = self.item(name);
            let (title, when_off) = item.map(|i| (i.title, i.when_off)).unwrap_or_else(|| (tile.title.clone(), String::new()));
            return Step::Ask(if on {
                question(fill(&tr("Switch on {plugin}?"), &[("plugin", &title)]),
                         tr("It runs inside Telescope and can change what your camera shows. Only switch it on if you trust the person who made it."), tr("Switch on"), true)
            } else {
                question(fill(&tr("Switch off {plugin}?"), &[("plugin", &title)]), switch_off_text(&[&when_off]), tr("Switch off"), false)
            }, Commit::Added { name: name.into(), on });
        }
        if tile.optional {
            let needs = self.builtins.iter().any(|p| p.name == name && p.needs_vision) && !self.download.ready();
            if on && needs {
                return Step::Ask(question(
                    fill(&tr("Download about {mb} MB?"), &[("mb", &self.download.size_mb().to_string())]),
                    fill(&tr("{plugin} uses MediaPipe to find people in the picture. The files are a separate download from Telescope's releases on GitHub, shared by the other optional plugins."), &[("plugin", &tile.title)]),
                    tr("Download and switch on"), false), Commit::DownloadThenOn { name: name.into() });
            }
            let users = self.needed_by_text(name);
            if !on && !users.is_empty() {
                return Step::Ask(question(fill(&tr("Switch off {plugin}?"), &[("plugin", &tile.title)]), users, tr("Switch off"), false),
                                 Commit::Optional { name: name.into(), on });
            }
            return Step::Done(self.commit(Commit::Optional { name: name.into(), on }));
        }
        if !on {
            let text = switch_off_text(&[&tile.when_off, &self.needed_by_text(name)]);
            return Step::Ask(question(fill(&tr("Switch off {plugin}?"), &[("plugin", &tile.title)]), text, tr("Switch off"), false), Commit::Builtin { name: name.into(), on });
        }
        Step::Done(self.commit(Commit::Builtin { name: name.into(), on }))
    }

    fn install(&mut self, path: PathBuf, replace: bool) -> Step {
        match self.download.install_pack_zip(&path) {
            PackZip::Started => {
                self.refresh();
                let mut outcome = Outcome::default();
                outcome.notices.push(info("Installing the vision pack", tr("This is the vision pack, not a plugin. It's being checked and installed in the background.")));
                return Step::Done(outcome);
            }
            PackZip::Busy => {
                self.refresh();
                let mut outcome = Outcome::default();
                outcome.notices.push(warning("The vision pack is busy", tr("This file wasn't used while the vision pack is downloading or installing. Try again when it's done.")));
                return Step::Done(outcome);
            }
            PackZip::NotPack => {}
        }
        let result = self.admin.install_zip(&path, replace);
        let mut outcome = Outcome::default();
        let item = match result {
            Err(InstallFailure::Exists(name)) => {
                let old = self.installed.iter().find(|i| i.name == name && !i.dev);
                let title = old.map(|o| format!("{} {}", o.title, o.version).trim().to_string()).unwrap_or(name);
                self.refresh();
                return Step::Ask(question(
                    fill(&tr("Replace {plugin}?"), &[("plugin", &title)]),
                    tr("Its settings carry over. Like any added plugin, it's switched off at first."),
                    tr("Replace"), false), Commit::Install { path, replace: true });
            }
            Err(InstallFailure::Failed(why)) => {
                self.refresh();
                outcome.notices.push(warning("Couldn't install the plugin", why));
                return Step::Done(outcome);
            }
            Ok(item) => item,
        };
        self.refresh();
        outcome.notices.push(if !item.problem.is_empty() {
            warning("Installed, but not loaded", fill(&tr("{plugin} was installed but it can't run yet. {problem}"), &[("plugin", &item.title), ("problem", &item.problem)]))
        } else if replace {
            info("Replaced", fill(&tr("{plugin} {version} is installed but switched off. To use it, switch it on again and restart Telescope."), &[("plugin", &item.title), ("version", &item.version)]))
        } else {
            info("Installed", fill(&tr("{plugin} is installed but switched off. To use it, switch it on and restart Telescope."), &[("plugin", &item.title)]))
        });
        Step::Done(outcome)
    }

    /// Saves a change and shows the tiles as they are now; a failure says so (_save).
    fn save(&mut self, change: impl FnOnce(&dyn PluginAdmin) -> std::io::Result<()>) -> Outcome {
        let mut outcome = Outcome::default();
        if let Err(e) = change(self.admin.as_ref()) {
            log::error!("Couldn't save a plugin switch: {e}");
            outcome.notices.push(warning("Couldn't save the change", fill(&tr("Telescope couldn't save the change: {error}"), &[("error", &e.to_string())])));
        }
        self.refresh();
        outcome
    }

    /// Does what was asked, after any question was agreed to.
    pub fn commit(&mut self, commit: Commit) -> Outcome {
        self.left_after_revert = false;
        match commit {
            Commit::Builtin { name, on } => self.save(|a| a.set_builtin_off(&name, !on)),
            Commit::Optional { name, on } => self.save(|a| a.set_optional_on(&name, on)),
            Commit::DownloadThenOn { name } => {
                self.download.start(&name);
                self.refresh();
                Outcome::default()
            }
            Commit::Added { name, on } => {
                self.save(|a| a.set_enabled(&name, on))
            }
            Commit::AllOn => self.save(|a| a.reset_to_defaults()),
            Commit::Revert => {
                // Only a switch can be put back: a removed plugin has none, and an update that came in stays
                let waiting: Vec<(String, bool, bool)> = self.pending.iter().filter_map(|n| {
                    if let Some(item) = self.installed.iter().find(|i| i.name == *n) {
                        let failed_start = item.enabled && self.problems.contains_key(n) && !self.blocked.contains(n);
                        let moved = item.enabled != self.running.contains(n) && !failed_start;
                        return moved.then(|| (n.clone(), false, true));
                    }
                    let builtin = self.builtins.iter().find(|p| p.name == *n)?;
                    Some((n.clone(), builtin.optional, false))
                }).collect();
                let running = self.running.clone();
                let outcome = self.save(|a| {
                    for (name, optional, added) in &waiting {
                        let was = running.contains(name);
                        if *added { a.set_enabled(name, was)?; } else if *optional { a.set_optional_on(name, was)?; } else { a.set_builtin_off(name, !was)?; }
                    }
                    Ok(())
                });
                self.left_after_revert = !self.pending.is_empty();
                outcome
            }
            Commit::Remove { name } => {
                let mut outcome = Outcome::default();
                if let Err(e) = self.admin.remove(&name) {
                    log::error!("Couldn't remove plugin {name}: {e}");
                    outcome.notices.push(warning("Couldn't remove the plugin", fill(&tr("Telescope couldn't delete its folder: {error}"), &[("error", &e)])));
                }
                self.refresh();
                outcome
            }
            Commit::Update { name, allowed } => {
                let mut outcome = Outcome::default();
                match self.admin.install_waiting_update(&name, &allowed) {
                    Ok(()) => { self.reviewed.insert(name); }
                    Err(e) => outcome.notices.push(warning("Couldn't update the plugin", e)),
                }
                self.refresh();
                outcome
            }
            Commit::RemovePack => {
                let mut outcome = Outcome::default();
                if let Err(e) = self.download.remove() {
                    outcome.notices.push(warning("Couldn't remove the plugin", fill(&tr("Telescope couldn't delete it: {error}"), &[("error", &e)])));
                }
                self.refresh();
                outcome
            }
            Commit::Install { path, replace } => match self.install(path, replace) {
                Step::Done(outcome) => outcome,
                Step::Ask(..) => Outcome::default(),
            },
            Commit::Updates { key, on } => {
                let outcome = self.save(|a| a.set_switch(key, on));
                if on {
                    self.admin.maybe_check_updates();
                }
                outcome
            }
            Commit::Restart => Outcome { restart: true, ..Outcome::default() },
            Commit::ResetAll => Outcome { restart: true, reset_settings: true, ..Outcome::default() },
        }
    }

    /// request() and commit() in one, answering any question with `reply` (what the tests do).
    pub fn run(&mut self, request: Request, reply: &mut dyn FnMut(&Question) -> bool) -> Outcome {
        match self.request(request) {
            Step::Done(outcome) => outcome,
            Step::Ask(q, then) => {
                if !reply(&q) {
                    self.refresh();
                    return Outcome::default();
                }
                self.commit(then)
            }
        }
    }

    /// The folder for the "Open plugins folder" button: made when it isn't there yet.
    pub fn make_plugins_dir(&self) -> Result<PathBuf, Notice> {
        let folder = self.admin.plugins_dir();
        std::fs::create_dir_all(&folder).map(|_| folder).map_err(|e| warning("Couldn't open the plugins folder", fill(&tr("Telescope couldn't make its plugins folder: {error}"), &[("error", &e.to_string())])))
    }

    /// The folder the Downloads of this computer is in, where picking a .zip starts (Downloads if there is one, else home).
    pub fn start_folder() -> PathBuf {
        let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).map(PathBuf::from).unwrap_or_default();
        let downloads = home.join("Downloads");
        if downloads.is_dir() { downloads } else { home }
    }

    /// Whether a path is the one .zip file a drop must be.
    pub fn dropped_zip(paths: &[&Path]) -> Option<PathBuf> {
        match paths {
            [one] if one.to_string_lossy().to_lowercase().ends_with(".zip") => Some(one.to_path_buf()),
            _ => None,
        }
    }
}


/// The files of one drop. winit reports each file as an event of its own, so they're gathered until the window has seen them all.
#[derive(Default)]
pub struct DropBatch {
    paths: std::cell::RefCell<Vec<PathBuf>>,
}

impl DropBatch {
    /// Adds a file. True for the first of a drop, which is the one that has to schedule take().
    pub fn add(&self, path: PathBuf) -> bool {
        let mut paths = self.paths.borrow_mut();
        paths.push(path);
        paths.len() == 1
    }

    /// The .zip the drop was, if it was exactly one; the batch is empty afterwards either way.
    pub fn take(&self) -> Option<PathBuf> {
        let paths = std::mem::take(&mut *self.paths.borrow_mut());
        Panel::dropped_zip(&paths.iter().map(PathBuf::as_path).collect::<Vec<_>>())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io;
    use std::sync::Mutex;

    #[derive(Default)]
    struct Admin {
        off: Mutex<BTreeSet<String>>,
        enabled: Mutex<BTreeMap<String, bool>>,
        extra: Vec<AddedPlugin>,
    }

    impl PluginAdmin for Admin {
        fn builtin_off(&self) -> BTreeSet<String> { self.off.lock().unwrap().clone() }
        fn set_builtin_off(&self, name: &str, off: bool) -> io::Result<()> {
            let mut set = self.off.lock().unwrap();
            if off { set.insert(name.into()); } else { set.remove(name); }
            Ok(())
        }
        fn reset_to_defaults(&self) -> io::Result<()> { Ok(()) }
        fn optional_on(&self) -> BTreeSet<String> { BTreeSet::new() }
        fn set_optional_on(&self, _: &str, _: bool) -> io::Result<()> { Ok(()) }
        fn switch(&self, _: &str, default: bool) -> bool { default }
        fn set_switch(&self, _: &str, _: bool) -> io::Result<()> { Ok(()) }
        fn find_installed(&self) -> Vec<AddedPlugin> {
            let enabled = self.enabled.lock().unwrap();
            self.extra.iter().map(|p| AddedPlugin { enabled: enabled.get(&p.name).copied().unwrap_or(p.enabled), ..p.clone() }).collect()
        }
        fn set_enabled(&self, name: &str, on: bool) -> io::Result<()> {
            self.enabled.lock().unwrap().insert(name.into(), on);
            Ok(())
        }
        fn auto_updated(&self, name: &str) -> Option<String> { (name == "updated").then(|| "2.0".to_string()) }
    }

    fn builtin(name: &str) -> PluginInfo {
        PluginInfo { name: name.into(), category: "extras".into(), ..PluginInfo::default() }
    }

    fn added(name: &str, enabled: bool) -> AddedPlugin {
        AddedPlugin { name: name.into(), title: name.into(), enabled, ..AddedPlugin::default() }
    }

    #[test]
    fn revert_undoes_the_switches_and_leaves_removals_and_updates_waiting() {
        let admin = Arc::new(Admin { extra: vec![added("updated", true), added("flipped", false)], ..Admin::default() });
        admin.off.lock().unwrap().insert("alpha".into());
        let running: BTreeSet<String> = ["alpha", "beta", "updated", "flipped", "gone"].map(String::from).into();
        let mut panel = Panel::new(vec![builtin("alpha"), builtin("beta")], running, BTreeMap::new(), admin.clone(), Box::new(NoVision));
        let waiting: Vec<&str> = panel.pending.iter().map(String::as_str).collect();
        assert_eq!(waiting, ["alpha", "flipped", "gone", "updated"], "a switch, a switch, a removal and an update");
        panel.commit(Commit::Revert);
        assert!(admin.off.lock().unwrap().is_empty(), "alpha is back on");
        assert_eq!(admin.enabled.lock().unwrap().get("flipped"), Some(&true), "the added plugin is back on");
        assert!(!admin.off.lock().unwrap().contains("gone"), "a removed plugin gets no switch");
        let waiting: Vec<&str> = panel.pending.iter().map(String::as_str).collect();
        assert_eq!(waiting, ["gone", "updated"], "removals and updates still wait");
        assert!(panel.footer_note().contains("2 other changes still need a restart"), "{}", panel.footer_note());
        panel.refresh();
        panel.commit(Commit::Restart);
        assert!(panel.footer_note().starts_with("Restart to apply"), "the next change gets the usual bar again");
    }

    #[test]
    fn an_added_plugin_needing_a_builtin_that_is_off_says_so_and_switching_one_off_names_who_needs_it() {
        let user = AddedPlugin { needs: vec!["photos".into()], ..added("trap", true) };
        let admin = Arc::new(Admin { extra: vec![user], ..Admin::default() });
        let running: BTreeSet<String> = ["photos", "trap"].map(String::from).into();
        let photos = PluginInfo { title: "Photos".into(), ..builtin("photos") };
        let mut panel = Panel::new(vec![photos, builtin("plain")], running, BTreeMap::new(), admin.clone(), Box::new(NoVision));
        let Step::Ask(q, commit) = panel.request(Request::Switch { name: "photos".into(), on: false }) else { panic!("it must ask") };
        assert!(q.text.contains("trap needs it and won't start without it."), "{}", q.text);
        let Step::Ask(q, _) = panel.request(Request::Switch { name: "plain".into(), on: false }) else { panic!("it must ask") };
        assert!(!q.text.contains("needs it"), "{}", q.text);
        panel.commit(commit);
        panel.refresh();
        let tile = panel.shown("", Filter::All).into_iter().flat_map(|(g, _)| g.tiles).find(|t| t.name == "trap").unwrap();
        assert_eq!(tile.note, "It needs Photos, which is switched off. Switch it on too.");
    }

    #[test]
    fn a_plugin_held_back_by_what_it_needs_is_no_pending_change_and_an_unknown_need_has_its_own_note() {
        let trap = AddedPlugin { needs: vec!["photos".into()], ..added("trap", true) };
        let ghost = AddedPlugin { needs: vec!["warp_drive".into()], ..added("ghost", true) };
        let admin = Arc::new(Admin { extra: vec![trap, ghost], ..Admin::default() });
        admin.off.lock().unwrap().insert("photos".into());
        let photos = PluginInfo { title: "Photos".into(), ..builtin("photos") };
        let problems: BTreeMap<String, String> = [("trap", "It needs Photos, which is switched off."), ("ghost", "It needs a plugin called warp_drive, which this version of Telescope doesn't have.")]
            .map(|(n, e)| (n.to_string(), e.to_string())).into();
        let mut panel = Panel::new(vec![photos], BTreeSet::new(), problems, admin.clone(), Box::new(NoVision));
        panel.blocked = ["trap", "ghost"].map(String::from).into();
        panel.refresh();
        let note = |panel: &Panel, name: &str| panel.shown("", Filter::All).into_iter().flat_map(|(g, _)| g.tiles).find(|t| t.name == name).unwrap().note;
        assert_eq!(note(&panel, "trap"), "It needs Photos, which is switched off. Switch it on too.");
        assert_eq!(note(&panel, "ghost"), "It needs a plugin called warp_drive, which this version of Telescope doesn't have.");
        assert_eq!(panel.pending_changes(), 0, "a blocker is no switch waiting for a restart");
        // Photos on: the restart now starts it
        admin.off.lock().unwrap().clear();
        panel.refresh();
        assert!(panel.pending.contains("trap"), "the restart now starts it");
        assert_eq!(note(&panel, "trap"), "");
        // A plugin switched on now while its need is off is a pending switch, with the note too
        admin.off.lock().unwrap().insert("photos".into());
        let fresh = AddedPlugin { needs: vec!["photos".into()], ..added("fresh", true) };
        let admin = Arc::new(Admin { extra: vec![fresh], ..Admin::default() });
        admin.off.lock().unwrap().insert("photos".into());
        let panel = Panel::new(vec![PluginInfo { title: "Photos".into(), ..builtin("photos") }], BTreeSet::new(), BTreeMap::new(), admin, Box::new(NoVision));
        assert_eq!(panel.pending_changes(), 1);
        assert_eq!(note(&panel, "fresh"), "It needs Photos, which is switched off. Switch it on too.");
    }

    #[test]
    fn a_lab_plugin_gets_the_lab_badge_and_others_do_not() {
        let lab = PluginInfo { lab: true, ..builtin("preview") };
        let mut panel = Panel::new(vec![lab, builtin("plain")], BTreeSet::new(), BTreeMap::new(), Arc::new(Admin::default()), Box::new(NoVision));
        panel.refresh();
        let kinds = |name: &str| -> Vec<String> {
            let tile = panel.shown("", Filter::All).into_iter().flat_map(|(g, _)| g.tiles).find(|t| t.name == name).unwrap();
            tile.badges.into_iter().map(|b| b.kind).collect()
        };
        assert_eq!(kinds("preview"), ["lab"]);
        assert!(kinds("plain").is_empty());
    }

    #[test]
    fn only_the_3d_plugin_is_lab_in_builtins_json() {
        let infos: Vec<PluginInfo> = serde_json::from_str(include_str!("../data/builtins.json")).unwrap();
        let lab: Vec<&str> = infos.iter().filter(|p| p.lab).map(|p| p.name.as_str()).collect();
        assert_eq!(lab, ["stereo"]);
    }

    #[test]
    fn only_privacy_blur_is_limited_in_builtins_json() {
        let infos: Vec<PluginInfo> = serde_json::from_str(include_str!("../data/builtins.json")).unwrap();
        let limited: Vec<&str> = infos.iter().filter(|p| p.limited).map(|p| p.name.as_str()).collect();
        assert_eq!(limited, ["privacy_blur"]);
    }

    #[test]
    fn a_plugin_with_both_flags_gets_lab_first_then_limited() {
        let both = PluginInfo { lab: true, limited: true, ..builtin("both") };
        let mut panel = Panel::new(vec![both, builtin("plain")], BTreeSet::new(), BTreeMap::new(), Arc::new(Admin::default()), Box::new(NoVision));
        panel.refresh();
        let tile = panel.shown("", Filter::All).into_iter().flat_map(|(g, _)| g.tiles).find(|t| t.name == "both").unwrap();
        assert_eq!(tile.badges.into_iter().map(|b| b.kind).collect::<Vec<_>>(), ["lab", "limited"]);
    }

    fn plain_panel() -> Panel {
        Panel::new(vec![builtin("alpha")], ["alpha"].map(String::from).into(), BTreeMap::new(), Arc::new(Admin::default()), Box::new(NoVision))
    }

    #[test]
    fn resetting_all_settings_asks_first_with_a_warning_and_then_restarts() {
        let mut panel = plain_panel();
        let Step::Ask(q, commit) = panel.request(Request::ResetAll { streaming: false }) else { panic!("it must ask") };
        assert_eq!((q.title.as_str(), q.yes.as_str(), q.danger), ("Reset all settings?", "Reset", true));
        assert!(q.text.contains("will go back to default"), "{}", q.text);
        assert!(q.text.contains("paired phones, presets and notes aren't reset"), "{}", q.text);
        assert!(!q.text.contains("stream will stop"));
        assert_eq!(commit, Commit::ResetAll);
        let outcome = panel.commit(commit);
        assert!(outcome.restart && outcome.reset_settings && outcome.notices.is_empty());
    }

    #[test]
    fn the_reset_question_says_so_when_a_stream_is_running() {
        let mut panel = plain_panel();
        let Step::Ask(q, _) = panel.request(Request::ResetAll { streaming: true }) else { panic!("it must ask") };
        assert!(q.text.contains("the stream will stop"), "{}", q.text);
    }

    #[test]
    fn saying_no_to_the_reset_changes_nothing() {
        let mut panel = plain_panel();
        let mut asked = Vec::new();
        let outcome = panel.run(Request::ResetAll { streaming: false }, &mut |q| { asked.push(q.title.clone()); false });
        assert_eq!(asked, ["Reset all settings?"]);
        assert_eq!(outcome, Outcome::default());
        let outcome = panel.run(Request::ResetAll { streaming: false }, &mut |_| true);
        assert!(outcome.restart && outcome.reset_settings);
        assert!(!panel.commit(Commit::Restart).reset_settings, "a plain restart doesn't reset anything");
    }
}
