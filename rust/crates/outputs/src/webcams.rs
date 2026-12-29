//! Webcams plugged into this computer, for the Webcam plugin: finding them, picking how to capture and
//! which ones are virtual. Linux finds them in sysfs and asks each V4L2 node what it is and which formats it has.
//! Telescope's own virtual cameras and other loopback or virtual ones are never listed, so a stream can't feed back
//! into itself. OBS's virtual camera on Linux is the exception, listed while OBS sends to it.

use std::collections::HashMap;
use telescope_core::i18n::{tr, Fields};
use telescope_core::names::{clean_name, with_tag};

pub const SYSFS: &str = "/sys/class/video4linux";
pub const BY_ID: &str = "/dev/v4l/by-id";
pub const BY_PATH: &str = "/dev/v4l/by-path";
/// Lists loopback cameras that aren't Telescope's too, for trying the Webcam plugin with fake cameras.
pub const ALLOW_LOOPBACK_ENV: &str = "TELESCOPE_WEBCAM_LOOPBACK";

/// Auto takes the largest size up to 1080p that keeps the frame rate.
pub const AUTO_LONGEST: u32 = 1920;
pub const COMPRESSED: [&str; 2] = ["MJPG", "JPEG"];
pub const RAW: [&str; 8] = ["YUYV", "UYVY", "NV12", "YU12", "YV12", "BGR3", "RGB3", "GREY"];
/// Rates offered where a camera gives a range rather than a list.
pub const FPS_STEPS: [u32; 9] = [5, 10, 15, 20, 24, 25, 30, 50, 60];
/// Same, for sizes.
pub const STEP_SIZES: [(u32, u32); 5] = [(640, 480), (1280, 720), (1920, 1080), (2560, 1440), (3840, 2160)];
/// A size is only offered when some format reaches this rate there, so slow raw-only sizes don't lag the stream.
pub const MIN_USABLE_FPS: f64 = 15.0;
/// 29.97 counts as 30.
const FPS_SLACK: f64 = 0.5;
/// Linux drivers that make virtual cameras rather than talk to hardware.
pub const VIRTUAL_DRIVERS: [&str; 2] = ["v4l2 loopback", "akvcam"];
const UC_OLD_NAME: &str = "Unity Video Capture";

/// One way a camera can send video: a pixel format at a size, with the frame rates it offers there.
#[derive(Clone, Debug, PartialEq)]
pub struct Mode {
    pub fourcc: String,
    pub width: u32,
    pub height: u32,
    pub fps: Vec<f64>,
}

impl Mode {
    pub fn new(fourcc: &str, width: u32, height: u32, fps: &[f64]) -> Mode {
        Mode { fourcc: fourcc.into(), width, height, fps: fps.to_vec() }
    }
    pub fn compressed(&self) -> bool {
        COMPRESSED.contains(&self.fourcc.as_str())
    }
    pub fn max_fps(&self) -> f64 {
        self.fps.iter().copied().fold(0.0, f64::max)
    }
}

/// What to ask a camera for.
#[derive(Clone, Debug, PartialEq)]
pub struct Choice {
    pub fourcc: String,
    pub width: u32,
    pub height: u32,
    pub fps: f64,
}

/// Python's "%g" for the rates cameras give (30, 29.97).
pub fn fmt_g(v: f64) -> String {
    let s = format!("{:.6}", v);
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

impl Choice {
    pub fn compressed(&self) -> bool {
        COMPRESSED.contains(&self.fourcc.as_str())
    }
    pub fn describe(&self) -> String {
        let kind = if self.compressed() { "MJPEG".to_string() } else if self.fourcc == "RAW" { String::new() } else { self.fourcc.clone() };
        let rate = if self.fps != 0.0 { format!("{} fps", fmt_g(self.fps)) } else { String::new() };
        [format!("{}×{}", self.width, self.height), kind, rate].into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join(", ")
    }
}

/// A webcam as it's plugged in now. key stays the same across replugging; location is what's opened.
#[derive(Clone, Debug)]
pub struct Device {
    pub key: String,
    pub name: String,
    /// Linux: its /dev/video node; Windows: its device path.
    pub location: String,
    pub modes: Vec<Mode>,
}

impl PartialEq for Device {
    fn eq(&self, other: &Device) -> bool {
        (&self.key, &self.name, &self.location) == (&other.key, &other.name, &other.location)
    }
}

// ── Choosing a mode ──────────────────────────────────────────────────────────

/// Every size worth offering, largest first: one some format sends at MIN_USABLE_FPS or more. When none does, every size
/// stays, so a slow camera still has a list. A mode that lists no rates counts as fast enough.
pub fn sizes(modes: &[Mode]) -> Vec<(u32, u32)> {
    let mut found: Vec<(u32, u32)> = modes.iter().map(|m| (m.width, m.height)).collect();
    found.sort_by_key(|s| std::cmp::Reverse((s.0 as u64 * s.1 as u64, s.0)));
    found.dedup();
    let fast = |s: &(u32, u32)| modes.iter().any(|m| (m.width, m.height) == *s && (m.fps.is_empty() || m.max_fps() + FPS_SLACK >= MIN_USABLE_FPS));
    if found.iter().any(fast) {
        found.retain(fast);
    }
    found
}

/// The frame rates offered at size (or at any size), rounded, highest first.
pub fn rates(modes: &[Mode], size: Option<(u32, u32)>) -> Vec<u32> {
    let mut found: Vec<u32> = modes.iter().filter(|m| size.is_none_or(|s| (m.width, m.height) == s))
        .flat_map(|m| m.fps.iter().filter(|f| **f > 0.0).map(|f| f.round_ties_even() as u32)).collect();
    found.sort_unstable_by(|a, b| b.cmp(a));
    found.dedup();
    found
}

fn auto_size(modes: &[Mode], fps: f64) -> Option<(u32, u32)> {
    let all = sizes(modes);
    let mut fitting: Vec<(u32, u32)> = all.iter().copied().filter(|s| s.0.max(s.1) <= AUTO_LONGEST).collect();
    if fitting.is_empty() {
        fitting = all.last().copied().into_iter().collect();
    }
    let at = |s: (u32, u32)| modes.iter().filter(move |m| (m.width, m.height) == s);
    for &size in &fitting {
        if at(size).any(|m| m.max_fps() + FPS_SLACK >= fps) {
            return Some(size);
        }
    }
    fitting.iter().copied().fold(None, |best: Option<((u32, u32), f64)>, s| {
        let f = at(s).map(Mode::max_fps).fold(0.0, f64::max);
        if best.is_none_or(|b| f > b.1) { Some((s, f)) } else { best }
    }).map(|b| b.0)
}

fn nearest_size(modes: &[Mode], want: (u32, u32)) -> Option<(u32, u32)> {
    let have = sizes(modes);
    if have.contains(&want) {
        return Some(want);
    }
    let bigger: Vec<(u32, u32)> = have.iter().copied().filter(|s| s.0 >= want.0 && s.1 >= want.1).collect();
    bigger.last().copied().or(have.first().copied())
}

/// What to ask for: size (None for Auto) at fps. Raw when it reaches the rate there, since it costs nothing to decode;
/// MJPEG when raw can't (USB 2 can't carry raw 1080p at 30 fps), and failing both the fastest there is.
pub fn choose(modes: &[Mode], size: Option<(u32, u32)>, fps: f64) -> Option<Choice> {
    let modes: Vec<Mode> = modes.iter().filter(|m| COMPRESSED.contains(&m.fourcc.as_str()) || RAW.contains(&m.fourcc.as_str()) || m.fourcc == "RAW").cloned().collect();
    if modes.is_empty() {
        return None;
    }
    let size = match size {
        None => auto_size(&modes, fps),
        Some(s) => nearest_size(&modes, s),
    }?;
    let here: Vec<&Mode> = modes.iter().filter(|m| (m.width, m.height) == size).collect();
    let reaches = |m: &Mode| m.fps.is_empty() || m.max_fps() + FPS_SLACK >= fps;
    let best = here.iter().find(|m| !m.compressed() && reaches(m))
        .or_else(|| here.iter().find(|m| m.compressed() && reaches(m)))
        .copied()
        .or_else(|| here.iter().copied().fold(None, |b: Option<&Mode>, m| {
            if b.is_none_or(|b| (m.max_fps(), m.compressed()) > (b.max_fps(), b.compressed())) { Some(m) } else { b }
        }))?;
    let mut offered = best.fps.clone();
    offered.sort_by(f64::total_cmp);
    let rate = offered.iter().copied().find(|f| f + FPS_SLACK >= fps).or(offered.last().copied()).unwrap_or(fps);
    Some(Choice { fourcc: best.fourcc.clone(), width: best.width, height: best.height, fps: (rate * 100.0).round() / 100.0 })
}

// ── Which devices are cameras of our own ─────────────────────────────────────

/// What Telescope's own virtual cameras are called on this system (on Linux also what older versions called them).
pub fn own_names(linux: bool) -> Vec<String> {
    let mut names: Vec<String> = (0..crate::MAX_SLOTS).flat_map(|s| {
        if linux { crate::linux_setup::slot_labels(s).to_vec() } else { vec![crate::wincam::slot_label(s)] }
    }).collect();
    if !linux {
        names.push(UC_OLD_NAME.into());
    }
    names
}

/// Whether a camera is a virtual one rather than hardware: Telescope's own always, others where they say so.
pub fn is_virtual_on(name: &str, driver: &str, linux: bool) -> bool {
    if own_names(linux).iter().any(|n| n == name) || VIRTUAL_DRIVERS.contains(&driver) {
        return true;
    }
    let lower = name.to_lowercase();
    lower.contains("virtual") || lower.contains("vcam")
}

pub fn is_virtual(name: &str, driver: &str) -> bool {
    is_virtual_on(name, driver, cfg!(target_os = "linux"))
}

/// The kernel and libraries like it keep this many bytes of "<product>: <what it is>".
const CUT_AT: usize = 31;

/// A card name without the repeat some cameras add, however little of it was left ("HP 320 FHD Webcam: HP 320 FHD W", "Integrated Camera: Integrated I").
pub fn tidy_name(name: &str) -> String {
    let name = name.trim();
    if let Some((head, tail)) = name.split_once(": ") {
        let tail = tail.trim();
        let whole_words = tail.rfind(' ').map_or("", |at| &tail[..at]);
        let cut_repeat = name.len() >= CUT_AT && !whole_words.is_empty() && head.starts_with(whole_words);
        if !tail.is_empty() && (head.starts_with(tail) || cut_repeat) {
            return head.to_string();
        }
    }
    name.to_string()
}

/// Whether a name has a word in it that says infrared.
fn says_infrared(name: &str) -> bool {
    name.split(|c: char| !c.is_alphanumeric()).any(|word| word == "IR" || word.eq_ignore_ascii_case("infrared"))
}

/// Marks an infrared camera (the one for signing in with a face) unless its name says so already.
pub fn infrared_name(name: &str) -> String {
    let product = name.split_once(": ").map_or(name, |(product, _)| product);
    if says_infrared(product) { product.to_string() } else { tr("{camera} (infrared)").field("camera", product) }
}

/// What a camera's USB device says about it, read from sysfs without opening the camera. "" for what isn't there.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct UsbTexts {
    pub vendor: String,
    /// The product name in full, which the kernel's card name cuts off.
    pub product: String,
    /// What this one of the device's cameras is ("Integrated IR Camera").
    pub interface: String,
    /// The model udev's list has for the USB ids.
    pub listed: String,
}

impl UsbTexts {
    /// `folder` is a node's in /sys/class/video4linux, `udev` is /run/udev/data.
    fn of(folder: &std::path::Path, udev: &std::path::Path) -> UsbTexts {
        let Ok(iface) = std::fs::canonicalize(folder.join("device")) else { return UsbTexts::default() };
        let Some(usb) = iface.parent().filter(|usb| usb.join("idVendor").exists()) else { return UsbTexts::default() };
        let text = |path: std::path::PathBuf| clean_name(&read(&path));
        let entry = std::fs::read_to_string(udev.join(format!("c{}", read(&usb.join("dev"))))).unwrap_or_default();
        let listed = entry.lines().find_map(|line| line.strip_prefix("E:ID_MODEL_FROM_DATABASE=")).map(clean_name).unwrap_or_default();
        UsbTexts { vendor: read(&usb.join("idVendor")), product: text(usb.join("product")), interface: text(iface.join("interface")), listed }
    }
}

/// USB vendors that only make the chips in HDMI capture sticks (MacroSilicon), which all call themselves "USB Video".
const CAPTURE_VENDORS: [&str; 2] = ["534d", "345f"];

/// The name for a capture stick that has none, "" for anything else.
pub fn capture_name(name: &str, vendor: &str) -> String {
    let nameless = name.to_lowercase().starts_with("usb video") && CAPTURE_VENDORS.contains(&vendor.to_ascii_lowercase().as_str());
    if nameless { tr("Capture card") } else { String::new() }
}

/// What a camera is called, from its card name, what USB says about it and what it offers (an infrared one has nothing but grey pictures).
pub fn camera_name(card: &str, usb: &UsbTexts, modes: &[Mode]) -> String {
    let card = clean_name(card);
    // The product name may have been cut before the colon
    let whole = card.len() >= CUT_AT && !card.contains(": ") && usb.product.starts_with(&card);
    let name = if whole { usb.product.clone() } else { tidy_name(&card) };
    let grey = !modes.is_empty() && modes.iter().all(|m| m.fourcc == "GREY");
    if grey || says_infrared(&usb.interface) {
        return infrared_name(&name);
    }
    let capture = capture_name(&name, &usb.vendor);
    if !capture.is_empty() {
        return capture;
    }
    // The kernel's own stand-in for a camera without a name: "UVC Camera (046d:0825)"
    if name.starts_with("UVC Camera (") && !usb.listed.is_empty() { usb.listed.clone() } else { name }
}

/// Numbers cameras of one name: "(2)" and on after the first. `numbers` has the number each camera got before, by key, which it keeps
/// while no other has it. True when there were two of one name and `numbers` has something new to save.
pub fn tell_apart(devices: &mut [Device], numbers: &mut HashMap<String, u32>) -> bool {
    let mut order: Vec<usize> = (0..devices.len()).collect();
    // By key and not by place in the list, which changes with the order they were plugged in
    order.sort_by_key(|&i| (numbers.get(&devices[i].key).copied().unwrap_or(u32::MAX), devices[i].key.clone()));
    let (mut used, mut news): (Vec<(String, u32)>, bool) = (Vec::new(), false);
    for i in order {
        let device = &devices[i];
        let free = |n: &u32| !used.contains(&(device.name.clone(), *n));
        let number = numbers.get(&device.key).copied().filter(free).or_else(|| (1..).find(free)).unwrap_or(1);
        news |= numbers.insert(device.key.clone(), number) != Some(number) && number > 1;
        used.push((device.name.clone(), number));
        if number > 1 {
            devices[i].name = with_tag(&devices[i].name, &number.to_string());
        }
    }
    news
}

// ── Linux: V4L2 ──────────────────────────────────────────────────────────────

const fn iowr(nr: u32, size: u32, read_only: bool) -> u32 {
    ((if read_only { 2 } else { 3 }) << 30) | (size << 16) | ((b'V' as u32) << 8) | nr
}

pub const CAP_SIZE: usize = 104;
pub const FMTDESC_SIZE: usize = 64;
pub const FRMSIZE_SIZE: usize = 44;
pub const FRMIVAL_SIZE: usize = 52;
pub const VIDIOC_QUERYCAP: u32 = iowr(0, CAP_SIZE as u32, true);
pub const VIDIOC_ENUM_FMT: u32 = iowr(2, FMTDESC_SIZE as u32, false);
pub const VIDIOC_ENUM_FRAMESIZES: u32 = iowr(74, FRMSIZE_SIZE as u32, false);
pub const VIDIOC_ENUM_FRAMEINTERVALS: u32 = iowr(75, FRMIVAL_SIZE as u32, false);
const CAP_VIDEO_CAPTURE: u32 = 0x1;
const CAP_DEVICE_CAPS: u32 = 0x8000_0000;
const BUF_TYPE_VIDEO_CAPTURE: u32 = 1;
const DISCRETE: u32 = 1;

/// An ioctl on an open node: fills buf in place, false when the driver refused.
pub trait Ioctl {
    fn call(&self, request: u32, buf: &mut [u8]) -> bool;
}

pub fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_ne_bytes(b[at..at + 4].try_into().unwrap())
}

pub fn put_u32(b: &mut [u8], at: usize, v: u32) {
    b[at..at + 4].copy_from_slice(&v.to_ne_bytes());
}

fn text(raw: &[u8]) -> String {
    let end = raw.iter().position(|&c| c == 0).unwrap_or(raw.len());
    String::from_utf8_lossy(&raw[..end]).trim().to_string()
}

pub fn fourcc(code: u32) -> String {
    String::from_utf8_lossy(&code.to_le_bytes()).trim().to_string()
}

pub fn code(fourcc: &str) -> u32 {
    let mut b = [b' '; 4];
    for (i, c) in fourcc.bytes().take(4).enumerate() {
        b[i] = c;
    }
    u32::from_le_bytes(b)
}

/// (driver, card name, whether it captures video) of an open V4L2 node.
pub fn query_caps(io: &dyn Ioctl) -> Option<(String, String, bool)> {
    let mut b = [0u8; CAP_SIZE];
    if !io.call(VIDIOC_QUERYCAP, &mut b) {
        return None;
    }
    let (caps, device_caps) = (u32_at(&b, 84), u32_at(&b, 88));
    let caps = if caps & CAP_DEVICE_CAPS != 0 { device_caps } else { caps };
    Some((text(&b[0..16]), text(&b[16..48]), caps & CAP_VIDEO_CAPTURE != 0))
}

fn frame_rates(io: &dyn Ioctl, code: u32, width: u32, height: u32) -> Vec<f64> {
    let mut out: Vec<f64> = Vec::new();
    for index in 0..64 {
        let mut b = [0u8; FRMIVAL_SIZE];
        for (i, v) in [index, code, width, height].iter().enumerate() {
            put_u32(&mut b, i * 4, *v);
        }
        if !io.call(VIDIOC_ENUM_FRAMEINTERVALS, &mut b) {
            break;
        }
        let kind = u32_at(&b, 16);
        let u: Vec<u32> = (0..6).map(|i| u32_at(&b, 20 + i * 4)).collect();
        if kind == DISCRETE {
            if u[0] != 0 {
                out.push((u[1] as f64 / u[0] as f64 * 100.0).round() / 100.0);
            }
            continue;
        }
        // A range: from its shortest interval (fastest) to its longest
        let fastest = if u[0] != 0 { u[1] as f64 / u[0] as f64 } else { 0.0 };
        let slowest = if u[2] != 0 { u[3] as f64 / u[2] as f64 } else { 0.0 };
        out.extend(FPS_STEPS.iter().map(|f| *f as f64).filter(|f| slowest - FPS_SLACK <= *f && *f <= fastest + FPS_SLACK));
        break;
    }
    out.sort_by(f64::total_cmp);
    out.dedup();
    out
}

/// Every Mode an open V4L2 node offers in a format we read.
pub fn list_modes(io: &dyn Ioctl) -> Vec<Mode> {
    let mut modes = Vec::new();
    for index in 0..32 {
        let mut b = [0u8; FMTDESC_SIZE];
        put_u32(&mut b, 0, index);
        put_u32(&mut b, 4, BUF_TYPE_VIDEO_CAPTURE);
        if !io.call(VIDIOC_ENUM_FMT, &mut b) {
            break;
        }
        let code = u32_at(&b, 44);
        let fcc = fourcc(code);
        if !COMPRESSED.contains(&fcc.as_str()) && !RAW.contains(&fcc.as_str()) {
            continue;
        }
        for s in 0..64 {
            let mut f = [0u8; FRMSIZE_SIZE];
            put_u32(&mut f, 0, s);
            put_u32(&mut f, 4, code);
            if !io.call(VIDIOC_ENUM_FRAMESIZES, &mut f) {
                break;
            }
            let kind = u32_at(&f, 8);
            let u: Vec<u32> = (0..6).map(|i| u32_at(&f, 12 + i * 4)).collect();
            let found: Vec<(u32, u32)> = if kind == DISCRETE {
                vec![(u[0], u[1])]
            } else {
                STEP_SIZES.iter().copied().filter(|(w, h)| u[0] <= *w && *w <= u[1] && u[3] <= *h && *h <= u[4]).collect()
            };
            for (w, h) in found {
                modes.push(Mode { fourcc: fcc.clone(), width: w, height: h, fps: frame_rates(io, code, w, h) });
            }
            if kind != DISCRETE {
                break;
            }
        }
    }
    modes
}

/// The key of OBS's virtual camera, whichever node it has. Fixed, since a loopback camera has no name under /dev/v4l.
pub const OBS_KEY: &str = "obs-virtual-camera";

/// Whether a program is sending to the v4l2loopback camera behind this sysfs folder.
fn loopback_sends(folder: &std::path::Path) -> bool {
    match read(&folder.join("state")).as_str() {
        // Before 0.13 there is no state, and a format only while something sends
        "" => !read(&folder.join("format")).is_empty(),
        state => state == "capture",
    }
}

/// The sysfs folder of a /dev/video node when that is a v4l2loopback camera.
fn loopback_folder(sysfs: &std::path::Path, node: &str) -> Option<std::path::PathBuf> {
    let folder = sysfs.join(std::path::Path::new(node).file_name()?);
    folder.join("max_openers").exists().then_some(folder)
}

pub fn is_loopback(sysfs: &std::path::Path, node: &str) -> bool {
    loopback_folder(sysfs, node).is_some()
}

/// Whether a node is there to read: a loopback camera's stays when nothing sends to it.
pub fn node_there(sysfs: &std::path::Path, node: &str) -> bool {
    std::path::Path::new(node).exists() && loopback_folder(sysfs, node).is_none_or(|folder| loopback_sends(&folder))
}

fn read(path: &std::path::Path) -> String {
    std::fs::read_to_string(path).map(|s| s.trim().to_string()).unwrap_or_default()
}

/// /dev/videoN: the name udev gives it under /dev/v4l, which stays the same when it's plugged in again.
pub fn stable_keys() -> HashMap<String, String> {
    let mut keys = HashMap::new();
    for folder in [BY_PATH, BY_ID] {
        // by-id last, so it wins: it follows the camera to another port
        let Ok(entries) = std::fs::read_dir(folder) else { continue };
        for e in entries.flatten() {
            let Ok(target) = std::fs::canonicalize(e.path()) else { continue };
            let name = e.file_name().to_string_lossy().to_string();
            let name = name.strip_prefix("usb-").unwrap_or(&name).to_string();
            let name = match name.rfind("-video-index") {
                Some(i) if name[i + 12..].chars().all(|c| c.is_ascii_digit()) && i + 12 < name.len() => name[..i].to_string(),
                _ => name,
            };
            keys.insert(target.to_string_lossy().to_string(), name);
        }
    }
    keys
}

/// A key from sysfs for a USB camera: its IDs, serial and interface, or its port when it has no serial ("" if it isn't
/// USB). devices is /sys/devices.
pub fn usb_key(folder: &std::path::Path, devices: &std::path::Path) -> String {
    let Ok(iface) = std::fs::canonicalize(folder.join("device")) else { return String::new() };
    let Some(usb) = iface.parent() else { return String::new() };
    let (vendor, product) = (read(&usb.join("idVendor")), read(&usb.join("idProduct")));
    if vendor.is_empty() || product.is_empty() {
        return String::new();
    }
    let serial = read(&usb.join("serial"));
    if !serial.is_empty() {
        // udev's by-id link can't tell two interfaces of one camera apart, so the interface goes in too
        let num = read(&iface.join("bInterfaceNumber"));
        return format!("usb-{vendor}:{product}-{serial}-if{}", if num.is_empty() { "00" } else { &num });
    }
    // Identical cameras without a serial share a by-id name, so the port is what tells them apart
    let devices = std::fs::canonicalize(devices).unwrap_or_else(|_| devices.to_path_buf());
    let rel = iface.strip_prefix(&devices).map(|p| p.to_string_lossy().to_string()).unwrap_or_else(|_| iface.to_string_lossy().to_string());
    format!("usb-port-{}", rel.replace('/', "-"))
}

/// Whether the node a camera was scanned at still holds it (only USB cameras can be told apart, anything else counts as the same).
pub fn node_is_still(sysfs: &std::path::Path, devices: &std::path::Path, device: &Device) -> bool {
    if !device.key.starts_with("usb-") {
        return true;
    }
    let Some(node) = std::path::Path::new(&device.location).file_name() else { return true };
    let folder = sysfs.join(node);
    let key = usb_key(&folder, devices);
    key == device.key || twin_key(&key, &folder) == device.key
}

/// The port a USB camera's node is on ("8-4").
fn usb_port(folder: &std::path::Path) -> String {
    let iface = std::fs::canonicalize(folder.join("device")).unwrap_or_default();
    iface.parent().and_then(|usb| usb.file_name()).map(|n| n.to_string_lossy().to_string()).unwrap_or_default()
}

/// The key of a webcam whose serial another one has too, as cheap ones often do.
fn twin_key(key: &str, folder: &std::path::Path) -> String {
    format!("{key}-at-{}", usb_port(folder))
}

#[cfg(unix)]
fn inode(meta: &std::fs::Metadata) -> u64 {
    std::os::unix::fs::MetadataExt::ino(meta)
}

#[cfg(not(unix))]
fn inode(_meta: &std::fs::Metadata) -> u64 {
    0
}

/// Opens a node and asks it (caps, modes); None if it can't be opened.
pub type OpenNode = Box<dyn Fn(&str) -> Option<NodeInfo> + Send>;

/// How many times a node that answered badly is asked before the answer is kept.
const PROBE_TRIES: u8 = 3;

/// What tells a node apart from itself later: (real sysfs path, inode, the dev file's text and what OBS sends).
type NodeIdent = (String, u64, String);

/// Lists webcams from sysfs, opening each node only when it first shows up (opening wakes a sleeping camera).
pub struct LinuxScanner {
    pub sysfs: std::path::PathBuf,
    pub dev: std::path::PathBuf,
    pub devices: std::path::PathBuf,
    pub udev: std::path::PathBuf,
    pub allow_loopback: bool,
    pub open: OpenNode,
    pub stable_keys: Box<dyn Fn() -> HashMap<String, String> + Send>,
    known: HashMap<String, (NodeIdent, Option<Device>, u8)>,
}

impl LinuxScanner {
    pub fn new(sysfs: &str, dev: &str, allow_loopback: Option<bool>, open: OpenNode, keys: Box<dyn Fn() -> HashMap<String, String> + Send>) -> LinuxScanner {
        let allow = allow_loopback.unwrap_or_else(|| std::env::var(ALLOW_LOOPBACK_ENV).as_deref() == Ok("1"));
        LinuxScanner { sysfs: sysfs.into(), dev: dev.into(), devices: "/sys/devices".into(), udev: "/run/udev/data".into(), allow_loopback: allow, open, stable_keys: keys, known: HashMap::new() }
    }

    fn key(&self, folder: &std::path::Path, path: &str, node: &str, keys: &HashMap<String, String>) -> String {
        if read(&folder.join("name")) == crate::linux_setup::OBS_LABEL {
            return OBS_KEY.into();
        }
        let usb = usb_key(folder, &self.devices);
        if !usb.is_empty() {
            return usb;
        }
        let real = std::fs::canonicalize(path).map(|p| p.to_string_lossy().to_string()).unwrap_or_else(|_| path.to_string());
        keys.get(&real).cloned().unwrap_or_else(|| node.to_string())
    }

    pub fn scan(&mut self) -> Vec<Device> {
        let mut nodes: Vec<String> = std::fs::read_dir(&self.sysfs).map(|r| r.flatten().map(|e| e.file_name().to_string_lossy().to_string())
            .filter(|n| n.starts_with("video")).collect()).unwrap_or_default();
        nodes.sort_by_key(|n| n[5..].parse::<u64>().unwrap_or(0));
        let mut keys: Option<HashMap<String, String>> = None;
        let mut known: HashMap<String, (NodeIdent, Option<Device>, u8)> = HashMap::new();
        let mut found: Vec<Device> = Vec::new();
        let mut new = Vec::new();
        for node in nodes {
            let folder = self.sysfs.join(&node);
            let name = read(&folder.join("name"));
            // v4l2loopback's own sysfs files tell its devices apart without opening them
            let loopback = folder.join("max_openers").exists();
            let obs = loopback && name == crate::linux_setup::OBS_LABEL;
            let left_out = if obs { !loopback_sends(&folder) } else { is_virtual(&name, "") || (loopback && !self.allow_loopback) };
            if left_out {
                continue;
            }
            let Ok(meta) = std::fs::metadata(&folder) else { continue };
            let real = std::fs::canonicalize(&folder).map(|p| p.to_string_lossy().to_string()).unwrap_or_default();
            let sent = if obs { read(&folder.join("format")) } else { String::new() };
            let ident = (real, inode(&meta), read(&folder.join("dev")) + &sent);
            // A node that answered badly (no caps, no modes) is asked again a few times, as that may have been a hiccup
            if let Some(cached) = self.known.get(&node).filter(|c| c.0 == ident && (obs || !loopback) && (c.2 == 0 || c.2 >= PROBE_TRIES)).cloned() {
                let mut cached = cached;
                if let Some(dev) = cached.1.as_mut().filter(|d| d.key == node) {
                    // udev hadn't made its link yet: look again
                    let k = keys.get_or_insert_with(|| (self.stable_keys)());
                    dev.key = self.key(&folder, &dev.location, &node, k);
                }
                if let Some(d) = &cached.1 {
                    found.push(d.clone());
                }
                known.insert(node, cached);
                continue;
            }
            let path = self.dev.join(&node).to_string_lossy().to_string();
            let Some(opened) = (self.open)(&path) else { continue }; // no permission or it went away: try again later
            let mut device = None;
            // Anything but a definite answer: that it can't capture, or the modes it has
            let mut failed = true;
            if let (Some((driver, card, captures)), modes) = opened {
                if !captures || !modes.is_empty() {
                    failed = false;
                }
                let virtual_ = !obs && VIRTUAL_DRIVERS.contains(&driver.as_str()) && !(self.allow_loopback && driver == "v4l2 loopback");
                let shown = if card.is_empty() { name.clone() } else { card.clone() };
                if captures && !modes.is_empty() && !virtual_ && (obs || !is_virtual(&shown, "")) {
                    let k = keys.get_or_insert_with(|| (self.stable_keys)());
                    device = Some(Device { key: self.key(&folder, &path, &node, k), name: camera_name(&shown, &UsbTexts::of(&folder, &self.udev), &modes), location: path, modes });
                }
            }
            if let Some(d) = &device {
                found.push(d.clone());
                new.push(node.clone());
            }
            let tries = if device.is_none() && failed { self.known.get(&node).filter(|c| c.0 == ident).map_or(0, |c| c.2).saturating_add(1) } else { 0 };
            known.insert(node, (ident, device, tries));
        }
        // Of twins found together the one on the first port keeps the plain key, whichever Linux numbered first
        new.sort_by_key(|node| std::cmp::Reverse(usb_port(&self.sysfs.join(node))));
        for node in new {
            self.part_twin(&node, &mut found, &mut known);
        }
        // A camera with two nodes to read from is one camera, read from the last of them
        let last: HashMap<String, usize> = found.iter().enumerate().map(|(i, d)| (d.key.clone(), i)).collect();
        let mut at = 0..;
        found.retain(|d| last.get(&d.key).copied() == at.next());
        self.known = known;
        found
    }

    /// A webcam just seen, whose key one on another port already has, gets a key of its own.
    fn part_twin(&self, node: &str, found: &mut [Device], known: &mut HashMap<String, (NodeIdent, Option<Device>, u8)>) {
        let Some(device) = known.get_mut(node).and_then(|k| k.1.as_mut()).filter(|d| d.key.starts_with("usb-")) else { return };
        let folder = self.sysfs.join(node);
        let port = usb_port(&folder);
        let taken = found.iter().any(|d| {
            let other = std::path::Path::new(&d.location).file_name().map(|n| usb_port(&self.sysfs.join(n))).unwrap_or_default();
            d.key == device.key && other != port
        });
        if taken {
            device.key = twin_key(&device.key, &folder);
            found.iter_mut().filter(|d| d.location == device.location).for_each(|d| d.key = device.key.clone());
        }
    }
}

/// What a node says about itself: (driver, card, can capture) when it answers, and its modes.
pub type NodeInfo = (Option<(String, String, bool)>, Vec<Mode>);

/// Opens a V4L2 node for a moment and asks it what it is.
#[cfg(target_os = "linux")]
pub fn open_node(path: &str) -> Option<NodeInfo> {
    use std::os::unix::fs::OpenOptionsExt;
    let file = std::fs::OpenOptions::new().read(true).write(true).custom_flags(libc::O_NONBLOCK).open(path).ok()?;
    let io = crate::webcam_capture::Fd(&file);
    let caps = query_caps(&io);
    let modes = if caps.as_ref().is_some_and(|c| c.2) { list_modes(&io) } else { Vec::new() };
    Some((caps, modes))
}

/// The scanner as the plugin uses it.
#[cfg(target_os = "linux")]
pub fn linux_scanner() -> LinuxScanner {
    LinuxScanner::new(SYSFS, "/dev", None, Box::new(open_node), Box::new(stable_keys))
}

// ── Linux: DSLRs through gphoto2 ─────────────────────────────────────────────

/// What a DSLR's location starts with, so the opener tells it from a V4L2 node.
pub const GPHOTO_PREFIX: &str = "gphoto2:";
/// What the key of a camera read through gphoto2 starts with.
pub const GPHOTO_KEY: &str = "gphoto2-";
/// How long `gphoto2 --auto-detect` gets before it counts as stuck.
pub const GPHOTO_DETECT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);
/// What live view sends, roughly: gphoto2 doesn't say before it starts, and the stream is decoded from its own JPEGs.
const GPHOTO_MODE: (u32, u32, f64) = (640, 426, 30.0);

pub fn is_gphoto(location: &str) -> bool {
    location.starts_with(GPHOTO_PREFIX)
}

/// (model, port) of each camera in the output of `gphoto2 --auto-detect`. Mass storage "cameras" can't do live view.
pub fn parse_auto_detect(output: &str) -> Vec<(String, String)> {
    let mut lines = output.lines().skip_while(|l| !l.trim_start().starts_with("----"));
    lines.next();
    lines.filter_map(|l| {
        let l = l.trim_end();
        let at = l.rfind(char::is_whitespace)?;
        usable_camera(l[..at].trim(), l[at..].trim())
    }).collect()
}

/// (model, port) when that is a camera live view can come from.
pub fn usable_camera(model: &str, port: &str) -> Option<(String, String)> {
    (!model.is_empty() && port.contains(':') && !model.to_lowercase().contains("mass storage")).then(|| (model.to_string(), port.to_string()))
}

/// USB vendors whose cameras do live view: Canon, Nikon, Sony, Fujifilm, Panasonic, Olympus and OM, Pentax and Ricoh, Sigma, Leica, Kodak, Casio, Samsung, GoPro.
const CAMERA_MAKERS: [&str; 16] = ["04a9", "04b0", "054c", "04cb", "04da", "07b4", "33a2", "0a17", "05ca", "25fb", "1003", "1a98", "040a", "07cf", "04e8", "2672"];

/// Whether this is a camera and not a phone or music player, which libgphoto2 lists too when they share their files over USB
/// ("USB PTP Class Camera" is its name for anything it doesn't know). `vendor` is the USB vendor id, None when sysfs doesn't know the port.
pub fn is_camera(model: &str, vendor: Option<&str>) -> bool {
    let model = model.to_lowercase();
    match vendor {
        // Samsung made cameras and makes phones, which go by MTP
        Some("04e8") => !["mtp", "galaxy", "ptp class"].iter().any(|w| model.contains(w)),
        Some(v) => CAMERA_MAKERS.contains(&v),
        None => !model.contains("ptp class"),
    }
}

/// A camera gphoto2 found, with what tells it apart from other cameras of its model ("" when sysfs doesn't know it).
#[derive(Clone, Debug, PartialEq)]
pub struct Detected {
    pub model: String,
    pub port: String,
    pub identity: String,
}

/// What stays the same for a USB camera however often it's replugged: its serial number when it has one, else the physical
/// port it's in (not the bus device number, which changes every time). Looks the "usb:001,004" port up in sysfs (/sys/bus/usb/devices).
pub fn usb_identity(port: &str, sysfs_usb: &std::path::Path) -> Option<String> {
    let folder = usb_folder(port, sysfs_usb)?;
    let serial = read(&folder.join("serial"));
    if !serial.is_empty() {
        return Some(format!("usb-{}:{}-{serial}", read(&folder.join("idVendor")), read(&folder.join("idProduct"))));
    }
    Some(format!("usb-port-{}", folder.file_name()?.to_string_lossy()))
}

/// The USB vendor id of what is on this port.
pub fn usb_vendor(port: &str, sysfs_usb: &std::path::Path) -> Option<String> {
    Some(read(&usb_folder(port, sysfs_usb)?.join("idVendor"))).filter(|v| !v.is_empty())
}

/// The sysfs folder of a "usb:001,004" port.
fn usb_folder(port: &str, sysfs_usb: &std::path::Path) -> Option<std::path::PathBuf> {
    let (bus, dev) = port.strip_prefix("usb:")?.split_once(',')?;
    let (bus, dev): (u32, u32) = (bus.trim().parse().ok()?, dev.trim().parse().ok()?);
    std::fs::read_dir(sysfs_usb).ok()?.flatten().map(|e| e.path()).find(|folder| {
        let num = |name: &str| read(&folder.join(name)).parse::<u32>().ok();
        num("busnum") == Some(bus) && num("devnum") == Some(dev)
    })
}

/// What stays the same for a camera on this port: sysfs on Linux, the device's own id (it holds the serial number) on Windows.
#[cfg(any(target_os = "linux", windows))]
fn identity_of(port: &str) -> String {
    #[cfg(windows)]
    return port.strip_prefix(crate::webcam_capture::ptp_wpd::PORT_PREFIX).map(|id| format!("wpd-{id}")).unwrap_or_default();
    #[cfg(not(windows))]
    usb_identity(port, std::path::Path::new("/sys/bus/usb/devices")).unwrap_or_default()
}

/// The webcam list entries for what gphoto2 found. A camera keeps its key when another of its model comes or goes and when it's
/// replugged, so its settings stay with it. Cameras sysfs doesn't know fall back to their model (and port, when two share one).
pub fn gphoto_devices(found: &[Detected]) -> Vec<Device> {
    let mode = Mode::new("MJPG", GPHOTO_MODE.0, GPHOTO_MODE.1, &[GPHOTO_MODE.2]);
    let mut devices: Vec<Device> = found.iter().map(|d| {
        let twins = found.iter().filter(|f| f.model == d.model).count() > 1;
        let key = if !d.identity.is_empty() { format!("{GPHOTO_KEY}{}", d.identity) }
            else if twins { format!("{GPHOTO_KEY}{}-{}", d.model, d.port) } else { format!("{GPHOTO_KEY}{}", d.model) };
        Device { key, name: crate::webcam_capture::quirks::shown_name(&d.model), location: format!("{GPHOTO_PREFIX}{}", d.port), modes: vec![mode.clone()] }
    }).collect();
    devices.sort_by(|a, b| a.key.cmp(&b.key));
    devices
}

/// The port out of a gphoto location ("usb:001,004").
pub fn gphoto_port(location: &str) -> &str {
    location.strip_prefix(GPHOTO_PREFIX).unwrap_or(location)
}

/// Whether the camera's USB node is still there ("usb:001,004" is /dev/bus/usb/001/004).
pub fn gphoto_present(location: &str, usb_root: &str) -> bool {
    let Some((bus, dev)) = gphoto_port(location).strip_prefix("usb:").and_then(|p| p.split_once(',')) else { return true };
    std::path::Path::new(usb_root).join(bus).join(dev).exists()
}

/// Runs `program --auto-detect` and gives its output. Err(true) when it isn't installed, Err(false) when it fails or takes
/// longer than the limit.
#[cfg(target_os = "linux")]
pub fn run_auto_detect(program: &str, limit: std::time::Duration) -> Result<String, bool> {
    use std::io::Read;
    let mut child = std::process::Command::new(program).arg("--auto-detect").env("LC_ALL", "C").env("LANG", "C").env_remove("LANGUAGE")
        .stdin(std::process::Stdio::null()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::null()).spawn()
        .map_err(|e| e.kind() == std::io::ErrorKind::NotFound)?;
    let mut out = child.stdout.take().ok_or(false)?;
    // Read on a thread, so a full pipe can't hold it up while the clock runs
    let reader = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = out.read_to_string(&mut s);
        s
    });
    let started = std::time::Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if started.elapsed() < limit => std::thread::sleep(std::time::Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = reader.join();
                return Err(false);
            }
        }
    };
    let text = reader.join().map_err(|_| false)?;
    if status.success() { Ok(text) } else { Err(false) }
}

#[cfg(any(target_os = "linux", windows))]
#[derive(Default)]
struct GphotoState {
    found: Vec<Detected>,
    running: bool,
    missing: bool,
    /// The USB devices (and when) the last good look saw: with the same ones plugged in there is nothing new to find.
    looked: Option<(String, std::time::Instant)>,
    /// The devices of a look made after a change: a camera just plugged in may not have been ready, so the same ones get one more look.
    probation: Option<String>,
}

/// A look at the USB bus costs a few files; asking libgphoto2 loads every camera driver and builds a list of over a thousand models.
/// So it only asks again when this changes, or after `RELOOK`.
const RELOOK: std::time::Duration = std::time::Duration::from_secs(600);

/// The USB devices that are plugged in (bus, address, vendor and product ids), or None where the system doesn't say.
#[cfg(target_os = "linux")]
fn usb_devices(root: &std::path::Path) -> Option<String> {
    let entries = match std::fs::read_dir(root) {
        Ok(entries) => entries,
        // The other buses are listed and USB isn't: this computer has none
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && root.ancestors().nth(2).is_some_and(|buses| buses.is_dir()) => return Some(String::new()),
        Err(_) => return None,
    };
    let mut found = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        // Interfaces are "1-2:1.0"; the devices are what a camera's plug shows
        if name.contains(':') {
            continue;
        }
        let read = |file: &str| std::fs::read_to_string(entry.path().join(file)).map(|t| t.trim().to_string());
        if let (Ok(bus), Ok(dev), Ok(vendor), Ok(product)) = (read("busnum"), read("devnum"), read("idVendor"), read("idProduct")) {
            found.push(format!("{bus}:{dev}:{vendor}:{product}"));
        }
    }
    found.sort();
    Some(found.join(" "))
}

/// How a scanner asks which USB devices are plugged in: a list that is the same while they are.
#[cfg(any(target_os = "linux", windows))]
type UsbLook = Box<dyn Fn() -> Option<String> + Send>;

/// The look at the USB devices a system lists in a folder (Linux's sysfs).
#[cfg(target_os = "linux")]
fn folder_look(root: std::path::PathBuf) -> UsbLook {
    Box::new(move || usb_devices(&root))
}

/// The USB devices that are plugged in on Windows: the instance ids the device manager lists as present, or None when it won't say. One call
/// that opens no device and needs no COM, so it is cheap enough to ask every few seconds.
#[cfg(windows)]
fn windows_usb_devices() -> Option<String> {
    use windows::core::w;
    use windows::Win32::Devices::DeviceAndDriverInstallation::{
        CM_Get_Device_ID_ListW, CM_Get_Device_ID_List_SizeW, CM_GETIDLIST_FILTER_ENUMERATOR, CM_GETIDLIST_FILTER_PRESENT, CR_SUCCESS,
    };
    let flags = CM_GETIDLIST_FILTER_ENUMERATOR | CM_GETIDLIST_FILTER_PRESENT;
    // A device can arrive between asking for the size and for the list, which then doesn't fit: asking again gets the new size
    for _ in 0..3 {
        let mut len = 0u32;
        // SAFETY: len is a live u32, and the filter is a NUL-terminated literal that outlives the call
        if unsafe { CM_Get_Device_ID_List_SizeW(&mut len, w!("USB"), flags) } != CR_SUCCESS {
            return None;
        }
        let mut buffer = vec![0u16; len as usize];
        // SAFETY: the buffer is as long as the size the system just gave, which it is told through the slice
        if unsafe { CM_Get_Device_ID_ListW(w!("USB"), &mut buffer, flags) } != CR_SUCCESS {
            continue;
        }
        return Some(id_list_text(&buffer));
    }
    None
}

/// The ids the device manager gives come as strings one after another, each ended by a NUL and an empty one at the end: sorted, so the
/// same devices read the same whatever order they are listed in.
#[cfg(any(windows, test))]
fn id_list_text(buffer: &[u16]) -> String {
    let mut ids: Vec<String> = buffer.split(|c| *c == 0).filter(|id| !id.is_empty()).map(String::from_utf16_lossy).collect();
    ids.sort();
    ids.join(" ")
}

/// Looks for DSLRs now and then on a thread of its own, so a slow gphoto2 never holds up the webcam rescan: scan() gives
/// what the last look found. Without gphoto2 installed it finds nothing and only checks again once a minute.
#[cfg(any(target_os = "linux", windows))]
pub struct GphotoScanner {
    program: String,
    every: std::time::Duration,
    limit: std::time::Duration,
    /// Look through libgphoto2 when it can be loaded, instead of running the command.
    library: bool,
    state: std::sync::Arc<std::sync::Mutex<GphotoState>>,
    last: Option<std::time::Instant>,
    /// The last look's thread. One that has ended isn't running whatever the state says: it crashed.
    look: Option<std::thread::JoinHandle<()>>,
    /// Called from the look's thread when it finds a different set of cameras than before.
    on_change: Option<std::sync::Arc<dyn Fn() + Send + Sync>>,
    /// How to tell which USB devices are plugged in; a look only happens when they change. None looks every time.
    usb: Option<UsbLook>,
}

#[cfg(any(target_os = "linux", windows))]
impl GphotoScanner {
    pub fn new(program: &str, every: std::time::Duration, limit: std::time::Duration) -> GphotoScanner {
        GphotoScanner { program: program.into(), every, limit, library: false, state: Default::default(), last: None, look: None, on_change: None, usb: None }
    }

    pub fn system() -> GphotoScanner {
        #[cfg(target_os = "linux")]
        let usb = Some(folder_look("/sys/bus/usb/devices".into()));
        #[cfg(windows)]
        let usb: Option<UsbLook> = Some(Box::new(windows_usb_devices));
        GphotoScanner { library: true, usb, ..GphotoScanner::new("gphoto2", std::time::Duration::from_secs(4), GPHOTO_DETECT_TIMEOUT) }
    }

    /// Has `f` called whenever a look finds a different set of cameras, so a late result isn't left until the next scan.
    pub fn on_change(mut self, f: std::sync::Arc<dyn Fn() + Send + Sync>) -> GphotoScanner {
        self.on_change = Some(f);
        self
    }

    pub fn scan(&mut self) -> Vec<Device> {
        let (missing, running) = {
            let st = self.state.lock().unwrap();
            (st.missing, st.running && self.look.as_ref().is_some_and(|t| !t.is_finished()))
        };
        let wait = if missing { std::time::Duration::from_secs(60) } else { self.every };
        if !running && self.last.is_none_or(|t| t.elapsed() >= wait) {
            self.last = Some(std::time::Instant::now());
            // Same devices as the last good look: nothing to find, and no thread, library load or command to pay for
            let devices = self.usb.as_ref().and_then(|look| look());
            // Nothing on USB is no camera, and libgphoto2 loses memory on each look when it finds no device at all
            if cfg!(target_os = "linux") && devices.as_deref() == Some("") {
                let mut st = self.state.lock().unwrap();
                (st.looked, st.probation) = (None, None);
                st.found.clear();
                return Vec::new();
            }
            let unchanged = devices.as_ref().is_some_and(|d| self.state.lock().unwrap().looked.as_ref().is_some_and(|(seen, at)| seen == d && at.elapsed() < RELOOK));
            if unchanged {
                return gphoto_devices(&self.state.lock().unwrap().found);
            }
            self.state.lock().unwrap().running = true;
            let (state, program, limit, library, on_change) = (self.state.clone(), self.program.clone(), self.limit, self.library, self.on_change.clone());
            self.look = Some(std::thread::spawn(move || {
                // Through libgphoto2 when it's there (the release carries one, so no gphoto2 command is needed), else the command
                let out = if library && crate::webcam_capture::gphoto_lib::available() {
                    crate::webcam_capture::gphoto_lib::detect().map(|found| {
                        found.iter().filter_map(|(m, p)| usable_camera(m, p)).collect::<Vec<_>>()
                    }).map_err(|_| false)
                } else {
                    #[cfg(target_os = "linux")]
                    {
                        run_auto_detect(&program, limit).map(|text| parse_auto_detect(&text))
                    }
                    // Windows always looks through its own way (PTP over Windows Portable Devices), never through a command
                    #[cfg(not(target_os = "linux"))]
                    {
                        let _ = (&program, limit);
                        Err(false)
                    }
                };
                // Windows' own way only lists cameras
                #[cfg(target_os = "linux")]
                let out = out.map(|mut found| {
                    let sysfs = std::path::Path::new("/sys/bus/usb/devices");
                    found.retain(|(model, port)| is_camera(model, usb_vendor(port, sysfs).as_deref()));
                    found
                });
                let changed = {
                    let mut st = state.lock().unwrap();
                    st.running = false;
                    let before = st.found.clone();
                    match out {
                        Ok(text) => {
                            st.missing = false;
                            // The first look settles only with a camera found: an empty one may just have come before the camera was ready
                            let settled = st.looked.as_ref().map_or(!text.is_empty() || devices.is_none(), |(seen, _)| Some(seen) == devices.as_ref())
                                || (devices.is_some() && st.probation == devices);
                            if settled {
                                st.looked = devices.map(|d| (d, std::time::Instant::now()));
                                st.probation = None;
                            } else {
                                st.probation = devices;
                            }
                            st.found = text.into_iter().map(|(model, port)| {
                                let identity = identity_of(&port);
                                Detected { model, port, identity }
                            }).collect();
                        }
                        Err(true) => {
                            st.missing = true;
                            st.looked = None;
                            st.probation = None;
                            st.found.clear();
                        }
                        // Stuck or failed once: keep what was found
                        Err(false) => {}
                    }
                    st.found != before
                };
                if changed {
                    if let Some(f) = on_change {
                        f();
                    }
                }
            }));
        }
        gphoto_devices(&self.state.lock().unwrap().found)
    }
}

// ── Who has a camera open ────────────────────────────────────────────────────

/// Linux: the name of another program that has path open, or "" (only programs of this user can be seen).
pub fn who_uses(path: &str, proc_root: &str) -> String {
    let target = std::fs::canonicalize(path).unwrap_or_else(|_| path.into());
    let own = std::process::id().to_string();
    let Ok(entries) = std::fs::read_dir(proc_root) else { return String::new() };
    for e in entries.flatten() {
        let pid = e.file_name().to_string_lossy().to_string();
        if !pid.chars().all(|c| c.is_ascii_digit()) || pid == own {
            continue;
        }
        let Ok(fds) = std::fs::read_dir(e.path().join("fd")) else { continue };
        for fd in fds.flatten() {
            if std::fs::read_link(fd.path()).is_ok_and(|l| l == target) {
                return read(&e.path().join("comm"));
            }
        }
    }
    String::new()
}

#[cfg(test)]
mod tests;
