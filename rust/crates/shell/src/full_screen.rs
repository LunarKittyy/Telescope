//! Whether a notification could land on a game or a film.

/// Another program may be full screen. A system that can't tell counts as yes, except GNOME, which holds normal notifications back by itself then.
pub(crate) fn may_be_in_front() -> bool {
    #[cfg(target_os = "linux")]
    return may(crate::kwin::full_screen(), &std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default());
    #[cfg(not(target_os = "linux"))]
    {
        use telescope_core::perf::{foreground, Foreground};
        matches!(foreground(), Foreground::Fullscreen | Foreground::Unknown)
    }
}

#[cfg(target_os = "linux")]
fn may(kwin: Option<bool>, desktop: &str) -> bool {
    kwin.unwrap_or_else(|| !desktop.split(':').any(|d| d.eq_ignore_ascii_case("gnome")))
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::may;

    #[test]
    fn only_a_desktop_that_can_tell_or_holds_them_back_gets_notifications() {
        assert!(!may(Some(false), "KDE") && may(Some(true), "KDE"));
        assert!(!may(None, "ubuntu:GNOME"));
        assert!(may(None, "Hyprland") && may(None, ""));
    }
}
