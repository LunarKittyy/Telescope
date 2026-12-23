//! The start-up splash's window on Windows: a borderless 420x180 box (at 100% scaling) in
//! the middle of the screen with the app icon, "Telescope" and a status line, drawn with GDI on a thread of its own so it stays alive
//! while the main thread loads.

#![allow(non_snake_case, clippy::upper_case_acronyms)]

use crate::boundary::caught;
use crate::splash::{place, scaled, SplashWindow, SIZE};
use std::ffi::c_void;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

// Lengths at 100% scaling
const MARGIN: i32 = 28;
const ICON: i32 = 44;
/// The status text grows upwards from this line (telescope.spec's text_pos).
const TEXT_BOTTOM: i32 = 156;

const BG: u32 = rgb(0x0f, 0x12, 0x16);
const BORDER: u32 = rgb(0x2f, 0x36, 0x41);
const TEXT: u32 = rgb(0xe7, 0xea, 0xef);
const TEXT_DIM: u32 = rgb(0xa1, 0xab, 0xb8);

/// A COLORREF, which holds blue in its high byte.
const fn rgb(r: u8, g: u8, b: u8) -> u32 {
    (r as u32) | ((g as u32) << 8) | ((b as u32) << 16)
}

#[repr(C)]
struct Point {
    x: i32,
    y: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Rect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

#[repr(C)]
struct Msg {
    hwnd: isize,
    message: u32,
    wparam: usize,
    lparam: isize,
    time: u32,
    pt: Point,
}

/// Windows' time: 100 ns ticks, in two halves.
#[repr(C)]
#[derive(Default)]
struct FileTime {
    low: u32,
    high: u32,
}

impl FileTime {
    fn ticks(&self) -> u64 {
        (u64::from(self.high) << 32) | u64::from(self.low)
    }
}

type WndProc = unsafe extern "system" fn(isize, u32, usize, isize) -> isize;

#[repr(C)]
struct WndClassExW {
    size: u32,
    style: u32,
    wnd_proc: Option<WndProc>,
    cls_extra: i32,
    wnd_extra: i32,
    instance: isize,
    icon: isize,
    cursor: isize,
    background: isize,
    menu_name: *const u16,
    class_name: *const u16,
    icon_small: isize,
}

#[repr(C)]
struct PaintStruct {
    hdc: isize,
    erase: i32,
    paint: Rect,
    restore: i32,
    update: i32,
    reserved: [u8; 32],
}

#[repr(C)]
struct BitmapInfoHeader {
    size: u32,
    width: i32,
    height: i32,
    planes: u16,
    bit_count: u16,
    compression: u32,
    size_image: u32,
    x_pixels_per_metre: i32,
    y_pixels_per_metre: i32,
    colours_used: u32,
    colours_important: u32,
}

#[link(name = "user32")]
unsafe extern "system" {
    fn RegisterClassExW(class: *const WndClassExW) -> u16;
    fn CreateWindowExW(ex_style: u32, class: *const u16, title: *const u16, style: u32, x: i32, y: i32, w: i32, h: i32, parent: isize, menu: isize, instance: isize, param: *mut c_void) -> isize;
    fn DestroyWindow(hwnd: isize) -> i32;
    fn ShowWindow(hwnd: isize, command: i32) -> i32;
    fn UpdateWindow(hwnd: isize) -> i32;
    fn GetMessageW(msg: *mut Msg, hwnd: isize, min: u32, max: u32) -> i32;
    fn TranslateMessage(msg: *const Msg) -> i32;
    fn DispatchMessageW(msg: *const Msg) -> isize;
    fn DefWindowProcW(hwnd: isize, msg: u32, wparam: usize, lparam: isize) -> isize;
    fn PostMessageW(hwnd: isize, msg: u32, wparam: usize, lparam: isize) -> i32;
    fn PostQuitMessage(code: i32);
    fn InvalidateRect(hwnd: isize, rect: *const Rect, erase: i32) -> i32;
    fn BeginPaint(hwnd: isize, paint: *mut PaintStruct) -> isize;
    fn EndPaint(hwnd: isize, paint: *const PaintStruct) -> i32;
    fn GetSystemMetrics(index: i32) -> i32;
    fn SetThreadDpiAwarenessContext(context: isize) -> isize;
    fn GetDpiForWindow(hwnd: isize) -> u32;
    fn SetWindowPos(hwnd: isize, after: isize, x: i32, y: i32, w: i32, h: i32, flags: u32) -> i32;
    fn LoadCursorW(instance: isize, name: *const u16) -> isize;
    fn FillRect(hdc: isize, rect: *const Rect, brush: isize) -> i32;
    fn FrameRect(hdc: isize, rect: *const Rect, brush: isize) -> i32;
    fn DrawTextW(hdc: isize, text: *mut u16, len: i32, rect: *mut Rect, format: u32) -> i32;
}

#[link(name = "gdi32")]
unsafe extern "system" {
    fn CreateSolidBrush(colour: u32) -> isize;
    fn DeleteObject(object: isize) -> i32;
    fn CreateFontW(height: i32, width: i32, escapement: i32, orientation: i32, weight: i32, italic: u32, underline: u32, strike: u32, charset: u32, out_precision: u32,
                   clip_precision: u32, quality: u32, pitch_and_family: u32, face: *const u16) -> isize;
    fn SelectObject(hdc: isize, object: isize) -> isize;
    fn SetTextColor(hdc: isize, colour: u32) -> u32;
    fn SetBkMode(hdc: isize, mode: i32) -> i32;
    fn SetDIBitsToDevice(hdc: isize, x: i32, y: i32, w: u32, h: u32, x_src: i32, y_src: i32, start_scan: u32, lines: u32, bits: *const c_void, info: *const BitmapInfoHeader, usage: u32) -> i32;
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetModuleHandleW(name: *const u16) -> isize;
    fn GetCurrentProcess() -> isize;
    fn GetProcessTimes(process: isize, created: *mut FileTime, exited: *mut FileTime, kernel: *mut FileTime, user: *mut FileTime) -> i32;
    fn GetSystemTimeAsFileTime(time: *mut FileTime);
}

const WM_DESTROY: u32 = 0x0002;
const WM_PAINT: u32 = 0x000F;
const WM_CLOSE: u32 = 0x0010;
const WM_ERASEBKGND: u32 = 0x0014;
const WS_POPUP: u32 = 0x8000_0000;
const WS_EX_TOOLWINDOW: u32 = 0x0000_0080;
const SW_SHOWNOACTIVATE: i32 = 4;
const SWP_NOZORDER: u32 = 0x0004;
const SWP_NOACTIVATE: u32 = 0x0010;
/// DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2
const PER_MONITOR_AWARE_V2: isize = -4;
const SM_CXSCREEN: i32 = 0;
const SM_CYSCREEN: i32 = 1;
const TRANSPARENT: i32 = 1;
const DT_LEFT: u32 = 0x0000;
const DT_VCENTER: u32 = 0x0004;
const DT_SINGLELINE: u32 = 0x0020;
const DT_NOPREFIX: u32 = 0x0800;
const DT_CALCRECT: u32 = 0x0400;
const DEFAULT_CHARSET: u32 = 1;
const CLEARTYPE_QUALITY: u32 = 5;
const FW_SEMIBOLD: i32 = 600;
const FW_NORMAL: i32 = 400;
const DIB_RGB_COLORS: u32 = 0;
/// MAKEINTRESOURCE(IDC_ARROW)
const IDC_ARROW: usize = 32512;

/// What the window paints: the status text, and the icon as top-down BGRA over the window's own colour.
struct State {
    text: String,
    icon: Vec<u8>,
    /// The scaling of the screen it's on: 96 is 100%.
    dpi: i32,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// The app icon blended onto the background, in the order GDI wants (blue, green, red, unused).
fn icon_pixels(size: i32) -> Vec<u8> {
    let bg = [0x0f_u32, 0x12, 0x16];
    crate::autostart::app_icon_rgba(size as u32).chunks(4).flat_map(|p| {
        let a = p[3] as u32;
        let mix = |channel: usize| ((p[channel] as u32 * a + bg[channel] * (255 - a) + 127) / 255) as u8;
        [mix(2), mix(1), mix(0), 0]
    }).collect()
}

/// A window being painted: BeginPaint's device context, given back when dropped. The other GDI calls here go through it.
struct Painting {
    hwnd: isize,
    paint: PaintStruct,
    hdc: isize,
}

impl Painting {
    /// None when Windows won't give a device context, in which case there is nothing to end.
    fn begin(hwnd: isize) -> Option<Painting> {
        // SAFETY: a C struct of numbers and arrays, for which all zeroes is valid
        let mut paint: PaintStruct = unsafe { std::mem::zeroed() };
        // SAFETY: paint is a valid out value; a handle that is no window only makes the call fail
        let hdc = unsafe { BeginPaint(hwnd, &mut paint) };
        (hdc != 0).then_some(Painting { hwnd, paint, hdc })
    }

    fn fill(&self, rect: &Rect, brush: &Object) {
        // SAFETY: a live device context, rectangle and brush
        unsafe { FillRect(self.hdc, rect, brush.0) };
    }

    fn frame(&self, rect: &Rect, brush: &Object) {
        // SAFETY: as above
        unsafe { FrameRect(self.hdc, rect, brush.0) };
    }

    /// The icon's size x size pixels of BGRA, top row first.
    fn icon(&self, x: i32, y: i32, size: i32, pixels: &[u8]) {
        if pixels.len() < (size * size * 4) as usize {
            return;
        }
        let info = BitmapInfoHeader { size: std::mem::size_of::<BitmapInfoHeader>() as u32, width: size, height: -size, planes: 1, bit_count: 32, compression: 0,
                                      size_image: 0, x_pixels_per_metre: 0, y_pixels_per_metre: 0, colours_used: 0, colours_important: 0 };
        // SAFETY: an uncompressed 32-bit picture of that size needs no palette, and pixels holds all of it
        unsafe { SetDIBitsToDevice(self.hdc, x, y, size as u32, size as u32, 0, 0, 0, size as u32, pixels.as_ptr() as *const c_void, &info, DIB_RGB_COLORS) };
    }

    /// Draws `text` in the font, or with DT_CALCRECT in `format` only sets `rect`'s bottom to where it would end.
    fn text(&self, face: &[u16], height: i32, weight: i32, colour: u32, text: &str, rect: &mut Rect, format: u32) {
        debug_assert_eq!(face.last(), Some(&0));
        // SAFETY: face is NUL-terminated
        let font = Object(unsafe { CreateFontW(-height, 0, 0, 0, weight, 0, 0, 0, DEFAULT_CHARSET, 0, 0, CLEARTYPE_QUALITY, 0, face.as_ptr()) });
        if font.0 == 0 {
            return;
        }
        // SAFETY: a live device context and font
        let old = unsafe { SelectObject(self.hdc, font.0) };
        if old == 0 {
            return;
        }
        let mut words = wide(text);
        let len = i32::try_from(words.len() - 1).unwrap_or(0);
        // SAFETY: len characters of a writable buffer; none of the flags passed here lets Windows write past them. The old font goes back before this one is deleted
        unsafe {
            SetTextColor(self.hdc, colour);
            DrawTextW(self.hdc, words.as_mut_ptr(), len, rect, format);
            SelectObject(self.hdc, old);
        }
    }
}

impl Drop for Painting {
    fn drop(&mut self) {
        // SAFETY: matches the successful BeginPaint
        unsafe { EndPaint(self.hwnd, &self.paint) };
    }
}

/// A GDI brush or font, deleted when dropped.
struct Object(isize);

impl Object {
    fn brush(colour: u32) -> Object {
        // SAFETY: a plain value
        Object(unsafe { CreateSolidBrush(colour) })
    }
}

impl Drop for Object {
    fn drop(&mut self) {
        if self.0 != 0 {
            // SAFETY: made here, selected into nothing any more, deleted once
            unsafe { DeleteObject(self.0) };
        }
    }
}

fn paint(hwnd: isize) {
    let Some(painting) = Painting::begin(hwnd) else { return };
    let guard = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let dpi = guard.as_ref().map_or(96, |state| state.dpi);
    let px = |length: i32| scaled(length, dpi);
    let (margin, icon, right) = (px(MARGIN), px(ICON), px(SIZE.0 - MARGIN));
    let all = Rect { left: 0, top: 0, right: px(SIZE.0), bottom: px(SIZE.1) };
    painting.fill(&all, &Object::brush(BG));
    painting.frame(&all, &Object::brush(BORDER));
    // SAFETY: a live device context
    unsafe { SetBkMode(painting.hdc, TRANSPARENT) };
    if let Some(state) = guard.as_ref() {
        painting.icon(margin, margin, icon, &state.icon);
        let face = wide("Segoe UI");
        let mut title = Rect { left: margin + icon + px(14), top: margin, right, bottom: margin + icon };
        painting.text(&face, px(22), FW_SEMIBOLD, TEXT, "Telescope", &mut title, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
        // The status lines sit above TEXT_BOTTOM: measure them, then draw the box that ends there
        let mut status = Rect { left: margin, top: 0, right, bottom: 0 };
        painting.text(&face, px(13), FW_NORMAL, TEXT_DIM, &state.text, &mut status, DT_LEFT | DT_NOPREFIX | DT_CALCRECT);
        let height = status.bottom - status.top;
        let mut place = Rect { left: margin, top: px(TEXT_BOTTOM) - height, right, bottom: px(TEXT_BOTTOM) };
        painting.text(&face, px(13), FW_NORMAL, TEXT_DIM, &state.text, &mut place, DT_LEFT | DT_NOPREFIX);
    }
}

/// # Safety
/// For Windows to call, with a message of this window's.
unsafe extern "system" fn window_proc(hwnd: isize, msg: u32, wparam: usize, lparam: isize) -> isize {
    match msg {
        WM_PAINT => {
            if caught("Painting the splash", || paint(hwnd)).is_some() {
                return 0;
            }
            // SAFETY: the message as Windows gave it; the default handler marks the window painted
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_ERASEBKGND => 1,
        WM_DESTROY => {
            // SAFETY: ends this thread's message loop
            unsafe { PostQuitMessage(0) };
            0
        }
        // WM_CLOSE included, for which the default handler destroys the window
        // SAFETY: the message as Windows gave it
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

/// The splash window. Dropping it doesn't close it; close() does.
pub struct Splash {
    /// 0 once closed: Windows can give the number to another window after that.
    hwnd: Arc<AtomicIsize>,
}

impl Splash {
    /// Puts the splash up, on a thread of its own, once it exists; None when Windows wouldn't make the window.
    pub fn open() -> Option<Arc<Splash>> {
        *STATE.lock().unwrap_or_else(|e| e.into_inner()) = Some(State { text: "Starting Telescope…".into(), icon: icon_pixels(ICON), dpi: 96 });
        let (tx, rx) = std::sync::mpsc::sync_channel::<isize>(0);
        let window = Arc::new(AtomicIsize::new(0));
        let theirs = window.clone();
        std::thread::Builder::new().name("splash".into()).spawn(move || {
            // SAFETY: plain Win32 calls with NUL-terminated strings that outlive them; the window belongs to this thread, which runs its messages
            unsafe {
                // The program only tells Windows it handles scaling itself once the window's toolkit starts, which is after this
                SetThreadDpiAwarenessContext(PER_MONITOR_AWARE_V2);
                let instance = GetModuleHandleW(std::ptr::null());
                let class = wide("TelescopeSplash");
                let spec = WndClassExW { size: std::mem::size_of::<WndClassExW>() as u32, style: 0, wnd_proc: Some(window_proc), cls_extra: 0, wnd_extra: 0, instance, icon: 0,
                                         cursor: LoadCursorW(0, IDC_ARROW as *const u16), background: 0, menu_name: std::ptr::null(), class_name: class.as_ptr(), icon_small: 0 };
                RegisterClassExW(&spec);
                let screen = (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));
                let (x, y, w, h) = place(screen, 96);
                let title = wide("Telescope");
                let hwnd = CreateWindowExW(WS_EX_TOOLWINDOW, class.as_ptr(), title.as_ptr(), WS_POPUP, x, y, w, h, 0, 0, instance, std::ptr::null_mut());
                let dpi = i32::try_from(GetDpiForWindow(hwnd)).unwrap_or(0);
                if dpi > 96 {
                    if let Some(state) = STATE.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
                        (state.icon, state.dpi) = (icon_pixels(scaled(ICON, dpi)), dpi);
                    }
                    let (x, y, w, h) = place(screen, dpi);
                    SetWindowPos(hwnd, 0, x, y, w, h, SWP_NOZORDER | SWP_NOACTIVATE);
                }
                theirs.store(hwnd, Ordering::SeqCst);
                if tx.send(hwnd).is_err() {
                    // Nobody waits any more, so nobody would ever close it
                    if hwnd != 0 {
                        DestroyWindow(hwnd);
                    }
                    return;
                }
                if hwnd == 0 {
                    return;
                }
                ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                UpdateWindow(hwnd);
                let mut msg: Msg = std::mem::zeroed();
                while GetMessageW(&mut msg, 0, 0, 0) > 0 {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                theirs.store(0, Ordering::SeqCst);
            }
        }).ok()?;
        match rx.recv_timeout(Duration::from_secs(5)) {
            Ok(hwnd) if hwnd != 0 => Some(Arc::new(Splash { hwnd: window })),
            _ => None,
        }
    }
}

impl SplashWindow for Splash {
    fn update_text(&self, text: &str) {
        if let Some(state) = STATE.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
            state.text = text.to_string();
        }
        let hwnd = self.hwnd.load(Ordering::SeqCst);
        if hwnd != 0 {
            // SAFETY: a null rectangle means the whole window
            unsafe { InvalidateRect(hwnd, std::ptr::null(), 0) };
        }
    }

    fn close(&self) {
        let hwnd = self.hwnd.swap(0, Ordering::SeqCst);
        if hwnd != 0 {
            // SAFETY: plain values; the window closes itself on its own thread
            unsafe { PostMessageW(hwnd, WM_CLOSE, 0, 0) };
        }
    }
}

/// How long ago Windows started this process, which is when the launcher showed the splash; zero when it won't say.
pub fn since_launch() -> Duration {
    let [mut created, mut exited, mut kernel, mut user, mut now] = std::array::from_fn(|_| FileTime::default());
    // SAFETY: each pointer is to a live FILETIME for the call; the process handle is the pseudo one, which needs no closing
    let ok = unsafe {
        let ok = GetProcessTimes(GetCurrentProcess(), &mut created, &mut exited, &mut kernel, &mut user);
        GetSystemTimeAsFileTime(&mut now);
        ok
    };
    if ok == 0 {
        return Duration::ZERO;
    }
    Duration::from_nanos(now.ticks().saturating_sub(created.ticks()).saturating_mul(100))
}
