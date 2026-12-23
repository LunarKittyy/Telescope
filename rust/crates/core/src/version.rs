//! Which Telescope this is: the repo's VERSION file, as the app reads it, for what's sent out (a User-Agent).

use std::sync::atomic::{AtomicBool, Ordering};

pub fn version() -> &'static str {
    include_str!("../../../../VERSION").trim()
}

static LINK_NEWEST: AtomicBool = AtomicBool::new(false);

/// Links the newest release's downloads from here on, for pictures of the app that people still see after the next release.
pub fn link_newest() {
    LINK_NEWEST.store(true, Ordering::Relaxed);
}

/// Download link for a file from the release this build belongs to (dev builds use nightly).
pub fn release_asset_url(name: &str) -> String {
    if LINK_NEWEST.load(Ordering::Relaxed) {
        return format!("https://github.com/LunarKittyy/Telescope/releases/latest/download/{name}");
    }
    asset_url_for(version(), option_env!("TELESCOPE_CHANNEL"), name)
}

/// A page of the website's help, by its path ("troubleshooting/pairing-fails/#firewall").
pub fn site_page(path: &str) -> String {
    format!("https://telescope.webcam/{path}")
}

fn asset_url_for(version: &str, channel: Option<&str>, name: &str) -> String {
    let tag = if channel == Some("stable") { format!("v{version}") } else { "nightly".into() };
    format!("https://github.com/LunarKittyy/Telescope/releases/download/{tag}/{name}")
}

#[cfg(test)]
mod tests {
    #[test]
    fn it_is_a_version_number() {
        let v = super::version();
        assert!(v.split('.').count() >= 2 && v.split('.').all(|p| p.parse::<u32>().is_ok()), "{v}");
    }

    #[test]
    fn a_stable_build_downloads_from_its_own_release() {
        let url = |channel| super::asset_url_for("1.2.3", channel, "Telescope.apk");
        assert!(url(Some("stable")).ends_with("/releases/download/v1.2.3/Telescope.apk"));
        assert!(url(Some("nightly")).ends_with("/releases/download/nightly/Telescope.apk"));
        assert!(url(None).ends_with("/releases/download/nightly/Telescope.apk"));
    }
}
