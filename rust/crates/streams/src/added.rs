//! The sources people add to a plugin by an address or from what it found, kept in its section of the settings file.

use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::{json, Value};
use std::sync::Arc;
use telescope_core::source::StreamSource;
use telescope_core::Host;

/// An added source as the settings file keeps it.
pub(crate) trait Saved: Serialize + DeserializeOwned {
    fn id(&self) -> &str;
}

/// One plugin's added sources, with the dev launcher's (which isn't saved).
pub(crate) struct Added<T, D> {
    /// What the list is called in the plugin's section.
    key: &'static str,
    /// The kind in Add a source; the sources' ids start with "<kind>:".
    kind: &'static str,
    dev_id: &'static str,
    pub dev: Option<D>,
    pub saved: Vec<T>,
}

impl<T: Saved, D> Added<T, D> {
    pub fn new(key: &'static str, kind: &'static str, dev_id: &'static str, dev: Option<D>) -> Self {
        Self { key, kind, dev_id, dev, saved: Vec::new() }
    }

    pub fn config(&self) -> Value {
        if self.saved.is_empty() { json!({}) } else { json!({self.key: self.saved}) }
    }

    /// Takes the list from the settings file. An entry that can't be read, or isn't this plugin's, is left out alone.
    pub fn load(&mut self, config: &Value) {
        let ours = |saved: &T| saved.id() != self.dev_id && saved.id().split_once(':').is_some_and(|(kind, _)| kind == self.kind);
        self.saved = config[self.key].as_array().into_iter().flatten().filter_map(|entry| T::deserialize(entry).ok()).filter(ours).collect();
    }

    pub fn add(&mut self, host: &mut dyn Host, saved: T, source: Arc<dyn StreamSource>) {
        host.add_stream_source(source);
        self.saved.push(saved);
        host.save_now();
    }

    /// Removes a source with its settings; false when it isn't one of these.
    pub fn forget(&mut self, host: &mut dyn Host, source_id: &str) -> bool {
        if source_id == self.dev_id && self.dev.take().is_some() {
            host.remove_stream_source(source_id);
        } else if let Some(at) = self.saved.iter().position(|s| s.id() == source_id) {
            self.saved.remove(at);
            host.remove_stream_source(source_id);
            host.forget_device_settings(source_id);
            host.save_now();
        } else {
            return false;
        }
        true
    }

    /// Takes every source out of the picker, with the list and the settings left as they are.
    pub fn withdraw(&self, host: &mut dyn Host) {
        if self.dev.is_some() {
            host.remove_stream_source(self.dev_id);
        }
        for saved in &self.saved {
            host.remove_stream_source(saved.id());
        }
    }
}
