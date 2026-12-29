//! What plugins put on screen, described as data: cards and settings sections are .slint components plus properties.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Where a .slint component comes from.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "from", content = "value", rename_all = "snake_case")]
pub enum SlintSource {
    /// Source text (a built-in plugin's include_str!, or what a Lua plugin hands over).
    Text(String),
    /// A .slint file on disk (an added plugin's folder).
    File(String),
}

/// A piece of UI a plugin owns: a .slint component, the properties it starts with and the folder its imports resolve from.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UiSpec {
    pub source: SlintSource,
    /// The exported component to build.
    pub component: String,
    /// Property name to value, set before it's shown; later changes go through HostUi::set_ui_props.
    #[serde(default)]
    pub props: Value,
}

/// A window of a plugin's own (HostUi::open_window): its UI, whose component inherits Window and sets its own title, and its
/// size in logical px.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WindowSpec {
    pub ui: UiSpec,
    pub size: [f32; 2],
}

/// Something happened in a plugin's UI: a callback the component declared fired (with its arguments), or "shown".
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UiEvent {
    /// Which of the plugin's pieces of UI: "card", "header", or a settings section's id.
    pub ui: String,
    /// The callback's name in the .slint file.
    pub callback: String,
    #[serde(default)]
    pub args: Vec<Value>,
}

/// A card in the window's columns (create_panel). The window adds the header, folding and colour from PluginInfo.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CardSpec {
    pub ui: UiSpec,
    /// Panel placement: "left", "right" or "center" (the video stage).
    #[serde(default = "left")]
    pub region: String,
}

fn left() -> String {
    "left".into()
}

/// A block of controls for the settings window (SettingsSection).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SettingsSection {
    /// Names it in UiEvent.ui and set_ui_props.
    pub id: String,
    /// An id from SETTINGS_TABS, or a new one (then give tab_title).
    pub tab: String,
    pub ui: UiSpec,
    /// Lower first, then in registration order.
    #[serde(default)]
    pub order: i32,
    #[serde(default)]
    pub tab_title: String,
    /// Extra words the search finds everything in this section by.
    #[serde(default)]
    pub keywords: String,
    /// A bar kept at the bottom of the tab under the scrolling page.
    #[serde(default)]
    pub footer: Option<UiSpec>,
}

/// A tray menu entry a plugin keeps up to date (create_tray_actions).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TrayAction {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub checkable: bool,
    #[serde(default)]
    pub checked: bool,
    #[serde(default = "yes")]
    pub visible: bool,
}

fn yes() -> bool {
    true
}

/// Something a key can do (telescope.shortcuts.ShortcutAction); Plugin::run_action does it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ActionSpec {
    pub id: String,
    pub label: String,
    pub group: String,
    /// The settings a binding can give it, as the shortcut editor shows them.
    #[serde(default)]
    pub params: Vec<Value>,
    /// Holding the key down repeats it (a step does, a toggle doesn't).
    #[serde(default)]
    pub repeats: bool,
    /// It wants to hear when a held key comes back up (Plugin::release_action).
    #[serde(default)]
    pub on_release: bool,
    /// Where the control is now, which a new "Set to" binding starts at.
    #[serde(default)]
    pub current: Option<f64>,
    #[serde(default)]
    pub keywords: String,
}

/// A saved shortcut as a control's right-click menu lists it (Host::set_shortcut_menu).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ShortcutEntry {
    /// The binding's id, which "edit" gives back.
    pub id: String,
    pub action: String,
    /// Its keys and what it does: "Ctrl+Alt+M: Mute".
    pub text: String,
    /// What it picks, for an action with a choice (a preset's or a layout's name), "" for one that picks nothing.
    #[serde(default)]
    pub value: String,
}

impl ShortcutEntry {
    /// Whether it belongs on a control for `action`: several ids with spaces between, or one with what the control picks ("id=option").
    pub fn is_for(&self, action: &str) -> bool {
        match action.split_once('=') {
            Some((id, option)) => id == self.action && option == self.value,
            None => action.split(' ').any(|a| a == self.action),
        }
    }
}

/// A key event in one of Telescope's windows, as Slint gives it (KeyEvent): text is the key's text, special keys as
/// Slint's Key codes.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct KeyInput {
    pub text: String,
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub meta: bool,
    /// Held down long enough to repeat.
    pub repeat: bool,
    /// Let go, rather than pressed.
    pub released: bool,
    /// A text box has focus, so a plain key belongs to it.
    pub typing: bool,
    /// A dialog or menu is open over the window.
    pub modal: bool,
    /// The key's scan code where the system gives one, 0 when not. A shifted key can come up as another key once Shift is let go
    /// first, so a release is matched to its press by this too.
    #[serde(default)]
    pub scan: u32,
}

/// A problem banner above the body (telescope.widgets.banner.Issue).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Issue {
    pub title: String,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub actions: Vec<IssueAction>,
    /// "err", "warn" or "info".
    #[serde(default = "err")]
    pub kind: String,
    /// Shown monospaced under the text, e.g. a command to run.
    #[serde(default)]
    pub details: String,
    /// Tell the plugin (Plugin::on_issue_action with "dismiss") when the person closes it.
    #[serde(default)]
    pub tell_dismiss: bool,
}

fn err() -> String {
    "err".into()
}

/// When a banner goes by itself. Its plugin can clear it sooner, and a person can always close it.
#[derive(Clone, Debug, PartialEq)]
pub enum Until {
    /// Only its plugin clears it: a question, or a problem the plugin sees the end of.
    Cleared,
    /// The shown camera connects: something that went wrong once.
    Connected,
    CameraConnects(String),
    CameraStops(String),
    /// This camera connects again or its stream stops.
    CameraConnectsOrStops(String),
}

/// Banners whose text names a program the person runs, which is read live: shown, but only their title goes in the event log.
pub const LIVE_ONLY_BANNERS: &[&str] = &["falling_behind"];

/// Banners that come up while someone may be using the cards: they lie over the preview, where opening moves nothing.
pub const PICTURE_BANNERS: &[&str] = &["pick_camera"];

/// A banner button.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct IssueAction {
    pub label: String,
    pub does: IssueDoes,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum IssueDoes {
    /// Plugin::on_issue_action gets this id.
    Plugin { id: String },
    /// Start this source again next to any other stream (start_again); Plugin::on_issue_action hears `before` first, if given.
    StartAgain { source_id: Option<String>, before: Option<String> },
    OpenSettings { tab: String },
    OpenUrl { url: String },
    /// The panels go to this source's stream and its camera is asked to come back on.
    CameraOnAgain { source_id: Option<String> },
    /// Opens Change address for this source.
    ChangeAddress { source_id: String },
}

const ADDED_KEY: &str = "plugin\u{1f}";

/// The banner key for plugin's own key, for a plugin people add: the window delivers the banner's buttons only to the plugin in the key,
/// and a plugin can only show and clear keys that carry its own name.
pub fn added_issue_key(plugin: &str, key: &str) -> String {
    format!("{ADDED_KEY}{plugin}\u{1f}{key}")
}

/// Which added plugin a banner key belongs to, and the key as that plugin knows it. None for a built-in's key.
pub fn issue_owner(key: &str) -> Option<(&str, &str)> {
    key.strip_prefix(ADDED_KEY)?.split_once('\u{1f}')
}

/// How an added plugin's name is shown next to its notices: one line, no control characters, at most 40 characters. Falls back to `id`.
pub fn plugin_label(title: &str, id: &str) -> String {
    let line: String = title.chars().filter(|c| !c.is_control() || c.is_whitespace()).collect::<String>().split_whitespace().collect::<Vec<_>>().join(" ");
    let line = if line.is_empty() { id.split_whitespace().collect::<Vec<_>>().join(" ") } else { line };
    let mut chars = line.chars();
    let short: String = chars.by_ref().take(40).collect();
    if chars.next().is_some() { format!("{}…", short.trim_end()) } else { short }
}

/// The title of an added plugin's desktop notification, which the plugin can't change: its name always leads, in quotes, so a plugin
/// that calls itself "Telescope" still reads as a plugin.
pub fn plugin_notice_title(label: &str, title: &str) -> String {
    crate::i18n::tr_with("Plugin “{name}”: {title}", "", &[("name", &label), ("title", &title)])
}

/// What a banner of an added plugin says it comes from, for the line over its title.
pub fn plugin_banner_from(label: &str) -> String {
    crate::i18n::tr_with("From the plugin “{name}”", "", &[("name", &label)])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plugin_label_is_one_short_line() {
        assert_eq!(plugin_label("Fancy\nCrop\u{7}", "fancy"), "Fancy Crop");
        assert_eq!(plugin_label("  ", "fancy"), "fancy");
        assert_eq!(plugin_label(&"x".repeat(60), "x").chars().count(), 41);
    }

    #[test]
    fn a_notice_title_leads_with_the_plugin_even_when_it_is_called_telescope() {
        assert_eq!(plugin_notice_title("Telescope", "Update available"), "Plugin “Telescope”: Update available");
        assert_eq!(plugin_banner_from("Telescope"), "From the plugin “Telescope”");
    }
}
