//! The implementations the binary hands the shell: every Phase 1 crate's part, behind core's traits.

use crate::audio::Audio;
use crate::link::Link;
use crate::media::Media;
use crate::output::Outputs;
use crate::plugin::Plugin;
use crate::system::{Autostart, Notifier, Tray};
use std::sync::{Arc, Mutex};

/// An added plugin that is switched on but didn't start.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginProblem {
    pub name: String,
    pub title: String,
    pub error: String,
    /// It's on but waits for a built-in plugin it needs, which isn't a switch change a restart applies.
    pub blocked: bool,
    /// It's there to hide part of the picture, or can't be read well enough to say, so no camera shows a clear one without it.
    pub hides: bool,
}

/// The plugins that didn't start the last time the factory ran, which it fills in for the shell to say so.
pub type PluginProblems = Arc<Mutex<Vec<PluginProblem>>>;

/// Builds a fresh set of plugins (every built-in one, then those from the plugin host), in registration order.
pub type PluginFactory = Box<dyn Fn() -> Vec<Box<dyn Plugin>> + Send + Sync>;

pub struct Services {
    pub link: Arc<dyn Link>,
    pub media: Arc<dyn Media>,
    pub outputs: Arc<dyn Outputs>,
    pub audio: Option<Arc<dyn Audio>>,
    pub notifier: Option<Arc<dyn Notifier>>,
    pub autostart: Option<Arc<dyn Autostart>>,
    /// The tray icon and its menu, where the desktop shows one (the window's run only: a command line run has none).
    pub tray: Option<std::sync::Mutex<Box<dyn Tray>>>,
    pub plugins: PluginFactory,
    /// Person masks and people for the plugins that look at them (None: no vision at all, as before the vision crate).
    pub vision: Option<Arc<dyn crate::vision::VisionService>>,
    /// What the factory couldn't start (plugin_loader.load_enabled's failed list); empty when it wasn't asked.
    pub plugin_problems: PluginProblems,
    /// Adding, removing and switching plugins for the Plugins tab (None: only the built-in plugins' switches, kept in the settings).
    pub plugin_admin: Option<Arc<dyn crate::plugin_admin::PluginAdmin>>,
}
