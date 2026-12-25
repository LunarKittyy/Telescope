//! Whether the desktop asks for high contrast: Windows' contrast themes, the Linux settings portal (GNOME, KDE and others tell it) and
//! macOS' Increase contrast. Appearance's Higher contrast follows it on System. Windows and Linux also say when it changes.

use std::sync::atomic::{AtomicBool, Ordering};

static SYSTEM: AtomicBool = AtomicBool::new(false);

/// What the desktop last said.
pub fn current() -> bool {
    SYSTEM.load(Ordering::Relaxed)
}

/// Whether that's news.
pub(crate) fn note(on: bool) -> bool {
    SYSTEM.swap(on, Ordering::Relaxed) != on
}

/// Reads the desktop's setting and, on Linux, follows it from then on. Before the first window, so that opens as it stays.
pub fn start() {
    #[cfg(target_os = "linux")]
    {
        let (tell, told) = std::sync::mpsc::channel();
        let watching = std::thread::Builder::new().name("contrast".into()).spawn(move || {
            if let Err(e) = portal::follow(&zbus::blocking::Connection::session, |on| {
                // Nobody waits any more: the windows are there and change now
                if tell.send(on).is_err() {
                    changed(on);
                }
            }, changed) {
                log::debug!("The desktop doesn't tell its contrast: {e}");
            }
        });
        if watching.is_ok() {
            // A portal that hangs doesn't hold the window up: its answer changes the colours when it comes
            if let Ok(on) = told.recv_timeout(std::time::Duration::from_millis(300)) {
                note(on);
            }
        }
    }
    #[cfg(not(target_os = "linux"))]
    note(system());
}

/// Asks again, for where nothing says when it changes.
pub(crate) fn refresh() {
    #[cfg(not(target_os = "linux"))]
    note(system());
}

/// The desktop's setting changed; any thread.
fn changed(on: bool) {
    let _ = slint::invoke_from_event_loop(move || crate::window::with_window(|w| w.system_contrast(on)));
}

#[cfg(windows)]
pub(crate) fn system() -> bool {
    use windows::Win32::UI::Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW};
    use windows::Win32::UI::WindowsAndMessaging::{SystemParametersInfoW, SPI_GETHIGHCONTRAST, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS};
    let mut now = HIGHCONTRASTW { cbSize: size_of::<HIGHCONTRASTW>() as u32, ..Default::default() };
    // SAFETY: the pointer is to a live HIGHCONTRASTW that names its own size, which is what this action fills in
    let read = unsafe { SystemParametersInfoW(SPI_GETHIGHCONTRAST, now.cbSize, Some(&mut now as *mut HIGHCONTRASTW as *mut core::ffi::c_void), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0)) };
    read.is_ok() && now.dwFlags.contains(HCF_HIGHCONTRASTON)
}

#[cfg(target_os = "macos")]
fn system() -> bool {
    objc2_app_kit::NSWorkspace::sharedWorkspace().accessibilityDisplayShouldIncreaseContrast()
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn system() -> bool {
    false
}

/// Has this window hear from Windows when a contrast theme goes on or off. Windows tells every top-level window, also one that is hidden.
#[cfg(windows)]
pub(crate) fn watch(hwnd: windows::Win32::Foundation::HWND) {
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
    use windows::Win32::UI::WindowsAndMessaging::{SPI_SETHIGHCONTRAST, WM_SETTINGCHANGE};
    unsafe extern "system" fn hear(hwnd: HWND, message: u32, wparam: WPARAM, lparam: LPARAM, _: usize, _: usize) -> LRESULT {
        if message == WM_SETTINGCHANGE && wparam.0 == SPI_SETHIGHCONTRAST.0 as usize {
            changed(system());
        }
        // SAFETY: the arguments are the ones Windows gave this subclass
        unsafe { DefSubclassProc(hwnd, message, wparam, lparam) }
    }
    // SAFETY: hwnd is this thread's window; the same function and id again changes nothing, and Windows drops it with the window
    let _ = unsafe { SetWindowSubclass(hwnd, Some(hear), 1, 0) };
}

#[cfg(target_os = "linux")]
mod portal {
    use zbus::blocking::{Connection, Proxy};
    use zbus::zvariant::{OwnedValue, Value};

    const NAMESPACE: &str = "org.freedesktop.appearance";
    const KEY: &str = "contrast";

    /// 1 is higher contrast, 0 no preference. Old portals wrap the value once more.
    pub(super) fn says(value: &Value) -> Option<bool> {
        match value {
            Value::Value(inner) => says(inner),
            Value::U32(contrast) => Some(*contrast == 1),
            _ => None,
        }
    }

    /// Gives `first` what it is now, and `then` each change for as long as the bus is there.
    pub(super) fn follow(connect: &dyn Fn() -> zbus::Result<Connection>, first: impl FnOnce(bool), then: impl Fn(bool)) -> zbus::Result<()> {
        let bus = connect()?;
        let settings = Proxy::new(&bus, "org.freedesktop.portal.Desktop", "/org/freedesktop/portal/desktop", "org.freedesktop.portal.Settings")?;
        // Listens before it asks, so a change in between isn't lost
        let changes = settings.receive_signal("SettingChanged")?;
        let now: OwnedValue = settings.call("Read", &(NAMESPACE, KEY))?;
        first(says(&now).unwrap_or(false));
        for change in changes {
            let body = change.body();
            if let Ok((namespace, key, value)) = body.deserialize::<(String, String, OwnedValue)>() {
                if let Some(on) = says(&value).filter(|_| namespace == NAMESPACE && key == KEY) {
                    then(on);
                }
            }
        }
        Ok(())
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use zbus::zvariant::Value;

    #[test]
    fn only_a_one_is_higher_contrast_also_wrapped_as_old_portals_do() {
        assert_eq!(portal::says(&Value::U32(1)), Some(true));
        assert_eq!(portal::says(&Value::Value(Box::new(Value::U32(0)))), Some(false));
        assert_eq!(portal::says(&Value::U32(2)), Some(false), "a value from the future is no preference");
        assert_eq!(portal::says(&Value::from("high")), None);
    }

    struct Settings;

    #[zbus::interface(name = "org.freedesktop.portal.Settings")]
    impl Settings {
        fn read(&self, namespace: &str, key: &str) -> zbus::zvariant::OwnedValue {
            assert_eq!((namespace, key), ("org.freedesktop.appearance", "contrast"));
            Value::Value(Box::new(Value::U32(0))).try_into().unwrap()
        }
    }

    #[test]
    fn a_change_the_portal_tells_arrives_and_other_settings_dont() {
        const PATH: &str = "/org/freedesktop/portal/desktop";
        let Some((bus, desktop)) = crate::file_dialog::tests::portal_bus() else { return };
        desktop.object_server().at(PATH, Settings).unwrap();
        let (tell, told) = std::sync::mpsc::channel();
        let (address, tell_too) = (bus.address.clone(), tell.clone());
        std::thread::spawn(move || {
            let connect = || zbus::blocking::connection::Builder::address(address.as_str())?.build();
            let _ = portal::follow(&connect, |on| tell.send(on).unwrap(), |on| tell_too.send(on).unwrap());
        });
        let hears = || told.recv_timeout(std::time::Duration::from_secs(10)).unwrap();
        assert!(!hears(), "what it is now");
        for (key, value) in [("color-scheme", 1u32), ("contrast", 1), ("contrast", 0)] {
            desktop.emit_signal(None::<&str>, PATH, "org.freedesktop.portal.Settings", "SettingChanged", &("org.freedesktop.appearance", key, Value::U32(value))).unwrap();
        }
        assert_eq!((hears(), hears()), (true, false));
    }
}
