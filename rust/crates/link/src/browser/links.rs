//! The secret in each Browser camera's saved link. It has a file of its own since script plugins and the MCP server can read the
//! settings file's sections and whoever has a link can send video here.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;

/// Beside the settings file, readable by its owner alone.
pub const LINKS_FILE: &str = "browser_camera_links.json";
/// 24 random bytes are 32 characters of base64. Anything much shorter wasn't made here.
const TOKEN_BYTES: usize = 24;
const MIN_TOKEN: usize = 22;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Link {
    token: String,
    /// A device has connected with it or it was copied to bookmark, so the server listens for it from then on.
    #[serde(default)]
    used: bool,
}

/// Ending a link couldn't be saved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unsaved {
    pub error: String,
    /// The file still holds the ended link: it couldn't be deleted or emptied either.
    pub old_remains: bool,
}

/// The links by camera id. Without a path they last only as long as this does (tests).
#[derive(Default)]
pub struct Links {
    path: Option<PathBuf>,
    by_id: BTreeMap<String, Link>,
    /// The file is behind what's here.
    dirty: bool,
    /// A link was ended and that isn't saved yet.
    ended: bool,
    unsaved: Option<Unsaved>,
}

impl Links {
    pub fn load(path: PathBuf) -> Links {
        // Any length: whatever save() wrote has to come back, however many cameras there are
        let by_id: BTreeMap<String, Link> = std::fs::read(&path).ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default();
        let by_id = by_id.into_iter().filter(|(_, link)| link.token.len() >= MIN_TOKEN).collect();
        Links { path: Some(path), by_id, ..Links::default() }
    }

    /// The camera's secret, made now if it has none.
    pub fn token(&mut self, id: &str) -> String {
        if let Some(link) = self.by_id.get(id) {
            return link.token.clone();
        }
        self.renew(id)
    }

    /// A new secret for the camera, unused.
    pub fn renew(&mut self, id: &str) -> String {
        let token = crate::util::token_urlsafe(TOKEN_BYTES);
        match self.by_id.insert(id.into(), Link { token: token.clone(), used: false }) {
            Some(_) => self.save_ended(),
            None => drop(self.save()),
        }
        token
    }

    pub fn used(&self, id: &str) -> bool {
        self.by_id.get(id).is_some_and(|l| l.used)
    }

    /// True if this is the first time.
    pub fn set_used(&mut self, id: &str) -> bool {
        match self.by_id.get_mut(id).filter(|l| !l.used) {
            Some(link) => {
                link.used = true;
                let _ = self.save();
                true
            }
            None => false,
        }
    }

    pub fn remove(&mut self, id: &str) {
        if self.by_id.remove(id).is_some() {
            self.save_ended();
        }
    }

    /// Drops the links of cameras that are gone.
    pub fn keep(&mut self, ids: &[String]) {
        let before = self.by_id.len();
        self.by_id.retain(|id, _| ids.contains(id));
        if self.by_id.len() != before {
            self.save_ended();
        }
    }

    /// What went wrong the last time a link was ended, once.
    pub fn take_unsaved(&mut self) -> Option<Unsaved> {
        self.unsaved.take()
    }

    /// Whether a save failed since the last one that worked.
    pub fn behind(&self) -> bool {
        self.dirty
    }

    /// Whether an ended link could come back at the next start, as far as the last save knows.
    pub fn ended_unsaved(&self) -> bool {
        self.ended
    }

    pub fn save(&mut self) -> Result<(), String> {
        let Some(path) = &self.path else { return Ok(()) };
        let written = serde_json::to_vec(&self.by_id).map_err(|e| e.to_string()).and_then(|bytes| {
            if let Some(folder) = path.parent() {
                std::fs::create_dir_all(folder).map_err(|e| e.to_string())?;
            }
            crate::web::write_private(path, &bytes)
        });
        self.dirty = written.is_err();
        self.ended &= self.dirty;
        written.inspect_err(|e| log::warn!("Browser camera: couldn't save the links: {e}"))
    }

    /// A file that can't be replaced is deleted or emptied: an ended link must not come back from it.
    fn save_ended(&mut self) {
        let Err(error) = self.save() else { return };
        self.ended = true;
        let Some(path) = &self.path else { return };
        let _ = std::fs::remove_file(path).or_else(|_| std::fs::OpenOptions::new().write(true).truncate(true).open(path).map(drop));
        let gone = match std::fs::read(path) {
            Ok(left) => left.is_empty(),
            Err(e) => e.kind() == std::io::ErrorKind::NotFound,
        };
        self.unsaved = Some(Unsaved { error, old_remains: !gone });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use telescope_core::testing::scratch_dir;

    #[test]
    fn a_link_is_long_random_kept_and_private() {
        let path = scratch_dir("browser-links").join(LINKS_FILE);
        let mut links = Links::load(path.clone());
        let (first, second) = (links.token("browser"), links.token("browser:2"));
        assert_ne!(first, second);
        assert!(first.len() == 32 && first.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'), "{}", first.len());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        }
        assert!(!links.used("browser"));
        assert!(links.set_used("browser") && !links.set_used("browser") && !links.set_used("nobody"));
        let mut again = Links::load(path.clone());
        assert_eq!((again.token("browser"), again.used("browser"), again.used("browser:2")), (first.clone(), true, false));
        let renewed = again.renew("browser");
        assert!(renewed != first && !again.used("browser"));
        again.keep(&["browser".into()]);
        let mut last = Links::load(path);
        assert_eq!(last.token("browser"), renewed);
        assert_ne!(last.token("browser:2"), second, "a removed camera's link is gone for good");
    }

    #[test]
    fn a_damaged_or_short_link_is_made_again() {
        let path = scratch_dir("browser-links-bad").join(LINKS_FILE);
        std::fs::write(&path, br#"{"browser": {"token": "abc", "used": true}}"#).unwrap();
        let mut links = Links::load(path.clone());
        assert!(!links.used("browser") && links.token("browser").len() == 32);
        std::fs::write(&path, b"not json").unwrap();
        assert_eq!(Links::load(path).token("browser").len(), 32);
    }

    #[test]
    fn many_cameras_come_back_however_long_the_file_is() {
        let path = scratch_dir("browser-links-many").join(LINKS_FILE);
        let mut links = Links::load(path.clone());
        for i in 0..2000 {
            links.by_id.insert(format!("browser:{i:040}"), Link { token: "t".repeat(32), used: true });
        }
        links.save().unwrap();
        assert!(std::fs::metadata(&path).unwrap().len() > 64 * 1024);
        assert_eq!(Links::load(path).by_id.len(), 2000);
    }

    /// Making the temporary file's name a folder stops every replacement of the file, whoever runs the test.
    #[test]
    fn an_ended_link_never_stays_in_a_file_that_cant_be_replaced() {
        let path = scratch_dir("browser-links-stuck").join(LINKS_FILE);
        let mut links = Links::load(path.clone());
        let old = links.token("browser");
        let block = path.with_file_name(format!("{LINKS_FILE}.tmp"));
        std::fs::create_dir(&block).unwrap();
        links.renew("browser");
        let unsaved = links.take_unsaved().expect("it's said");
        assert!(!unsaved.old_remains && links.behind() && links.ended_unsaved() && links.take_unsaved().is_none());
        assert!(!std::fs::read_to_string(&path).unwrap_or_default().contains(&old));
        assert!(links.save().is_err());
        std::fs::remove_dir(&block).unwrap();
        links.save().unwrap();
        assert!(!links.behind() && !links.ended_unsaved());
        assert_eq!(Links::load(path).token("browser"), links.token("browser"));
    }
}
