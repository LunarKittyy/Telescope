//! The frame the system draws around a window: on Windows the title bar is the header bar's colour in the look that is on (Windows 11; Windows
//! 10 keeps its own) and shows the app's icon. On a Mac and on KDE Plasma (kde.rs) it's the same colours. GNOME and the other desktops keep the system's
//! own frame.

use slint_interpreter::ComponentInstance;
#[cfg(windows)]
use windows::Win32::Graphics::Dwm::DWMWA_COLOR_DEFAULT;

/// Dresses the frame of a window that was just shown, once the system has made it, and again when the look changes (the look changes).
pub(crate) fn dress(ui: &ComponentInstance) {
    #[cfg(windows)]
    {
        // Windows' contrast themes draw the bar in their own colour, so the text on it is theirs too
        let colours = if crate::contrast::current() { (Some(DWMWA_COLOR_DEFAULT), Some(DWMWA_COLOR_DEFAULT)) } else { (colour(ui, "chrome"), colour(ui, "ink")) };
        crate::screen::when_made(ui, hwnd_of, move |_, hwnd| windows_frame(hwnd, colours));
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    crate::kde::dress(ui);
    #[cfg(target_os = "macos")]
    if let Some(bar) = chrome(ui) {
        crate::screen::when_made(ui, mac::window_of, move |_, window| mac::dress(&window, bar));
    }
}

/// Windows only: a cloaked window is there and gets drawn, but nobody sees it.
pub(crate) fn cloak(ui: &ComponentInstance, on: bool) {
    #[cfg(windows)]
    switch(ui, windows::Win32::Graphics::Dwm::DWMWA_CLOAK, on);
    #[cfg(not(windows))]
    let _ = (ui, on);
}

/// Windows only: the window is on the screen at once, without the system's fade.
pub(crate) fn open_at_once(ui: &ComponentInstance, on: bool) {
    #[cfg(windows)]
    switch(ui, windows::Win32::Graphics::Dwm::DWMWA_TRANSITIONS_FORCEDISABLED, on);
    #[cfg(not(windows))]
    let _ = (ui, on);
}

/// Windows only: the native window is there and not on the screen yet.
pub(crate) fn is_unmapped(ui: &ComponentInstance) -> bool {
    use slint::{winit_030::WinitWindowAccessor, ComponentHandle};
    cfg!(windows) && ui.window().with_winit_window(|w| w.is_visible()).flatten() == Some(false)
}

/// Windows only: returns once the last frame given to the card is on the window, or after `longest`.
pub(crate) fn wait_until_shown(card: Option<&slint::wgpu_30::wgpu::Device>, longest: std::time::Duration) {
    #[cfg(windows)]
    {
        if let Some(card) = card {
            // wgpu panics here when the card was lost
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| card.poll(slint::wgpu_30::wgpu::PollType::Wait { submission_index: None, timeout: Some(longest) })));
        }
        // SAFETY: takes nothing and only waits for the desktop's next picture
        let _ = unsafe { windows::Win32::Graphics::Dwm::DwmFlush() };
    }
    #[cfg(not(windows))]
    let _ = (card, longest);
}

#[cfg(windows)]
fn switch(ui: &ComponentInstance, what: windows::Win32::Graphics::Dwm::DWMWINDOWATTRIBUTE, on: bool) {
    use slint::{winit_030::WinitWindowAccessor, ComponentHandle};
    if let Some(hwnd) = ui.window().with_winit_window(hwnd_of).flatten() {
        let value = on as u32;
        // SAFETY: hwnd is this process's window and value outlives the call at the size passed
        let _ = unsafe { windows::Win32::Graphics::Dwm::DwmSetWindowAttribute(windows::Win32::Foundation::HWND(hwnd as *mut _), what, &value as *const u32 as *const _, 4) };
    }
}

/// A Theme colour as 0xBBGGRR, the order Windows wants colours in.
#[cfg(windows)]
fn colour(ui: &ComponentInstance, name: &str) -> Option<u32> {
    rgb(ui, name).map(|[r, g, b]| u32::from(r) | u32::from(g) << 8 | u32::from(b) << 16)
}

/// The header bar's colour in the look that is on.
#[cfg(any(target_os = "macos", test))]
fn chrome(ui: &ComponentInstance) -> Option<[u8; 3]> {
    rgb(ui, "chrome")
}

#[cfg(any(windows, target_os = "macos", test))]
fn rgb(ui: &ComponentInstance, name: &str) -> Option<[u8; 3]> {
    match ui.get_global_property("Theme", name) {
        Ok(slint_interpreter::Value::Brush(b)) => {
            let c = b.color();
            Some([c.red(), c.green(), c.blue()])
        }
        _ => None,
    }
}

/// Whether a bar of this colour needs light words and buttons on it.
#[cfg(any(windows, target_os = "macos", test))]
fn is_dark(bar: [u8; 3]) -> bool {
    bar.into_iter().map(u32::from).sum::<u32>() < 3 * 128
}

#[cfg(target_os = "macos")]
mod mac {
    use objc2::rc::Retained;
    use objc2_app_kit::{NSAppearance, NSAppearanceCustomization, NSAppearanceNameAqua, NSAppearanceNameDarkAqua, NSColor, NSView, NSWindow};
    use slint::winit_030::winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};

    pub(super) fn window_of(w: &slint::winit_030::winit::window::Window) -> Option<Retained<NSWindow>> {
        let RawWindowHandle::AppKit(handle) = w.window_handle().ok()?.as_raw() else { return None };
        // SAFETY: winit's handle is its live NSView, and windows are only touched on the main thread
        unsafe { handle.ns_view.cast::<NSView>().as_ref() }.window()
    }

    /// The bar shows the window's own colour, and the appearance picks its words and the system's menus over the window.
    pub(super) fn dress(window: &NSWindow, bar: [u8; 3]) {
        // SAFETY: both names are constants AppKit sets before the program starts
        let name = unsafe { if super::is_dark(bar) { NSAppearanceNameDarkAqua } else { NSAppearanceNameAqua } };
        window.setAppearance(NSAppearance::appearanceNamed(name).as_deref());
        let [r, g, b] = bar.map(|c| f64::from(c) / 255.0);
        window.setTitlebarAppearsTransparent(true);
        window.setBackgroundColor(Some(&NSColor::colorWithSRGBRed_green_blue_alpha(r, g, b, 1.0)));
    }
}

#[cfg(windows)]
fn hwnd_of(w: &slint::winit_030::winit::window::Window) -> Option<isize> {
    use slint::winit_030::winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match w.window_handle().ok()?.as_raw() {
        RawWindowHandle::Win32(h) => Some(h.hwnd.get()),
        _ => None,
    }
}

#[cfg(windows)]
fn windows_frame(hwnd: isize, (caption, text): (Option<u32>, Option<u32>)) {
    use std::ffi::c_void;
    use windows::Win32::Foundation::HWND;
    use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_CAPTION_COLOR, DWMWA_TEXT_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE};
    let hwnd = HWND(hwnd as *mut c_void);
    let set = |attribute, value: u32| {
        // SAFETY: hwnd is this process's window and value outlives the call at the size passed; Windows 10 refuses the colours, which is fine
        let _ = unsafe { DwmSetWindowAttribute(hwnd, attribute, &value as *const u32 as *const c_void, 4) };
    };
    // A dark look gets a dark title bar (it darkens the buttons as well), Light a light one; the caption takes the header bar's colour and the
    // text the bar's ink, both Windows 11 only
    let dark = caption.is_none_or(|c| c != DWMWA_COLOR_DEFAULT && is_dark([c as u8, (c >> 8) as u8, (c >> 16) as u8]));
    set(DWMWA_USE_IMMERSIVE_DARK_MODE, u32::from(dark));
    if let Some(c) = caption {
        set(DWMWA_CAPTION_COLOR, c);
    }
    if let Some(c) = text {
        set(DWMWA_TEXT_COLOR, c);
    }
    set_icons(hwnd);
    crate::contrast::watch(hwnd);
}

/// The program's icon, resource 1 (build.rs), at the sizes the title bar and the alt-tab list use. Loaded shared, so the system owns the
/// handles (one per size, the same each time, never destroyed here) and a window that has them already is left as it is.
#[cfg(windows)]
fn set_icons(hwnd: windows::Win32::Foundation::HWND) {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{
        GetSystemMetrics, LoadImageW, SendMessageW, ICON_BIG, ICON_SMALL, IMAGE_ICON, LR_DEFAULTCOLOR, LR_SHARED, SM_CXICON, SM_CXSMICON,
        SM_CYICON, SM_CYSMICON, WM_GETICON, WM_SETICON,
    };
    // SAFETY: the module is this program's and resource 1 is an icon; a shared handle belongs to the system and must not be destroyed
    unsafe {
        let Ok(module) = GetModuleHandleW(PCWSTR::null()) else { return };
        for (kind, w, h) in [(ICON_SMALL, SM_CXSMICON, SM_CYSMICON), (ICON_BIG, SM_CXICON, SM_CYICON)] {
            let size = (GetSystemMetrics(w), GetSystemMetrics(h));
            if let Ok(icon) = LoadImageW(Some(module.into()), PCWSTR(std::ptr::without_provenance(1)), IMAGE_ICON, size.0, size.1, LR_DEFAULTCOLOR | LR_SHARED) {
                let has = SendMessageW(hwnd, WM_GETICON, Some(WPARAM(kind as usize)), Some(LPARAM(0)));
                if has.0 != icon.0 as isize {
                    SendMessageW(hwnd, WM_SETICON, Some(WPARAM(kind as usize)), Some(LPARAM(icon.0 as isize)));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use telescope_core::host::Look;

    #[test]
    fn the_title_bar_is_dark_in_the_dark_looks_and_light_in_light() {
        i_slint_backend_testing::init_no_event_loop();
        let ui = crate::compile::compile("popout.slint", crate::window::POPOUT, Vec::new(), "PreviewPopout").unwrap().create().unwrap();
        for look in [Look::Dark, Look::Classic, Look::Oled, Look::Light] {
            ui.set_global_property("Theme", "look", slint_interpreter::Value::Number(look.index() as f64)).unwrap();
            assert_eq!(super::is_dark(super::chrome(&ui).unwrap()), look != Look::Light, "{look:?}");
        }
    }
}
