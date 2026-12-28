//! The Linux virtual camera: v4l2loopback as an output device, fed packed I420 with plain write() calls (what
//! pyvirtualcam does, minus the BGR to I420 conversion the Python app needed first), and the slots' nodes.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::os::fd::AsRawFd;
use telescope_core::i18n::{tr, Fields};

const V4L2_BUF_TYPE_VIDEO_OUTPUT: u32 = 2;
const V4L2_PIX_FMT_YUV420: u32 = u32::from_le_bytes(*b"YU12");
const V4L2_PIX_FMT_BGR24: u32 = u32::from_le_bytes(*b"BGR3");
const V4L2_FIELD_NONE: u32 = 1;
const V4L2_COLORSPACE_SRGB: u32 = 8;
const VIDIOC_S_FMT: libc::c_ulong = 0xc0d0_5605; // _IOWR('V', 5, struct v4l2_format), 208 bytes
const VIDIOC_S_PARM: libc::c_ulong = 0xc0cc_5616; // _IOWR('V', 22, struct v4l2_streamparm), 204 bytes

/// Where the kernel lists video devices; tests point it elsewhere.
pub const SYSFS: &str = "/sys/class/video4linux";
pub use telescope_core::output::V4L2_PHONE_DEV as PHONE_DEV;
/// The other node the setup makes, for OBS.
pub const OBS_DEV: &str = "/dev/video10";

#[repr(C)]
struct PixFormat {
    width: u32,
    height: u32,
    pixelformat: u32,
    field: u32,
    bytesperline: u32,
    sizeimage: u32,
    colorspace: u32,
    priv_: u32,
    flags: u32,
    ycbcr_enc: u32,
    quantization: u32,
    xfer_func: u32,
}

#[repr(C)]
struct Format {
    type_: u32,
    _pad: u32,
    pix: PixFormat,
    _rest: [u8; 200 - std::mem::size_of::<PixFormat>()],
}

#[repr(C)]
struct StreamParm {
    type_: u32,
    capability: u32,
    outputmode: u32,
    numerator: u32,
    denominator: u32,
    extendedmode: u32,
    writebuffers: u32,
    _rest: [u8; 200 - 24],
}

impl Default for Format {
    fn default() -> Format {
        let pix = PixFormat { width: 0, height: 0, pixelformat: 0, field: 0, bytesperline: 0, sizeimage: 0, colorspace: 0, priv_: 0, flags: 0, ycbcr_enc: 0, quantization: 0, xfer_func: 0 };
        Format { type_: 0, _pad: 0, pix, _rest: [0; 200 - std::mem::size_of::<PixFormat>()] }
    }
}

impl Default for StreamParm {
    fn default() -> StreamParm {
        StreamParm { type_: 0, capability: 0, outputmode: 0, numerator: 0, denominator: 0, extendedmode: 0, writebuffers: 0, _rest: [0; 200 - 24] }
    }
}

pub struct VirtualCamera {
    file: File,
    pub device: String,
    pub width: u32,
    pub height: u32,
}

/// _vcam_format: I420 needs even sizes, so an odd one goes in BGR.
pub fn takes_bgr(width: u32, height: u32) -> bool {
    !width.is_multiple_of(2) || !height.is_multiple_of(2)
}

/// (pixel format, bytes per line, bytes per frame) a camera of this size opens with.
pub fn wire_format(width: u32, height: u32) -> (u32, u32, u32) {
    if takes_bgr(width, height) {
        (V4L2_PIX_FMT_BGR24, width * 3, width * height * 3)
    } else {
        (V4L2_PIX_FMT_YUV420, width, width * height * 3 / 2)
    }
}

pub use crate::linux_setup::slot_label;

/// The first device under sysfs whose name is label, else None.
pub fn find_by_label_in(sysfs: &str, label: &str) -> Option<String> {
    let mut found: Vec<_> = std::fs::read_dir(sysfs).ok()?.flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("video")).collect();
    found.sort_by_key(|e| e.file_name());
    found.into_iter().find_map(|e| {
        let name = std::fs::read_to_string(e.path().join("name")).ok()?;
        (name.trim() == label).then(|| format!("/dev/{}", e.file_name().to_string_lossy()))
    })
}

/// The first v4l2loopback device whose name is label, else None.
pub fn find_by_label(label: &str) -> Option<String> {
    find_by_label_in(SYSFS, label)
}

/// Whether the usual node's name says it is another app's loopback (an unreadable name doesn't count against it).
fn usual_node_is_foreign(sysfs: &str) -> bool {
    let Some(node) = std::path::Path::new(PHONE_DEV).file_name() else { return false };
    match std::fs::read_to_string(format!("{sysfs}/{}/name", node.to_string_lossy())) {
        Ok(name) => !crate::linux_setup::slot_labels(0).iter().any(|l| *l == name.trim()),
        Err(_) => false,
    }
}

/// The usual node of the main camera unless it's missing or another app's loopback holds it (an unreadable name doesn't count against).
pub fn phone_dev_in(sysfs: &str) -> Option<String> {
    let node = std::path::Path::new(PHONE_DEV).file_name()?.to_string_lossy().to_string();
    if !std::path::Path::new(&format!("{sysfs}/{node}")).exists() || usual_node_is_foreign(sysfs) {
        return None;
    }
    Some(PHONE_DEV.into())
}

/// slot's /dev/video node, or None if it isn't set up (vcam.slot_device). The extra ones took whatever number was
/// free, so they're found by their label, the current one first and then the one older setups still have.
pub fn slot_device_in(sysfs: &str, slot: u32) -> Option<String> {
    if slot == 0 {
        return phone_dev_in(sysfs).or_else(|| crate::linux_setup::slot_labels(0).iter().find_map(|label| find_by_label_in(sysfs, label)));
    }
    crate::linux_setup::slot_labels(slot).iter().find_map(|label| find_by_label_in(sysfs, label))
}

/// Whether slot's camera is set up to stream to (the first one is whenever Telescope is).
pub fn slot_ready_in(sysfs: &str, slot: u32) -> bool {
    slot == 0 || slot_device_in(sysfs, slot).is_some()
}

/// Whether the main camera is there: at the usual node (usual_node_exists) unless that is another app's loopback, or hand-made under another number and found by its label.
pub fn main_camera_ready_in(sysfs: &str, usual_node_exists: bool) -> bool {
    (usual_node_exists && !usual_node_is_foreign(sysfs)) || slot_device_in(sysfs, 0).is_some()
}

/// The size device is held at while a reader still has buffers ("YU12:1280x720@30" in sysfs), else None.
/// v4l2loopback silently ignores a new writer asking for another size, so the next writer has to use this one.
pub fn locked_size_in(sysfs: &str, device: &str) -> Option<(u32, u32)> {
    let node = std::path::Path::new(device).file_name()?.to_string_lossy().to_string();
    let text = std::fs::read_to_string(format!("{sysfs}/{node}/format")).ok()?;
    parse_format(text.trim())
}

fn parse_format(text: &str) -> Option<(u32, u32)> {
    let size = text.split_once(':')?.1.split('@').next()?;
    let (w, h) = size.split_once('x')?;
    Some((w.parse().ok()?, h.parse().ok()?))
}

/// Other processes with device open, by pid (the camera watch's fallback for drivers without the usage event).
pub fn camera_holders(device: &str, own_pid: u32, proc_root: &str) -> Vec<u32> {
    use std::os::unix::fs::{FileTypeExt, MetadataExt};
    let Ok(rdev) = std::fs::metadata(device).map(|m| m.rdev()) else { return Vec::new() };
    let Ok(entries) = std::fs::read_dir(proc_root) else { return Vec::new() };
    let mut found = Vec::new();
    for entry in entries.flatten() {
        let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else { continue };
        if pid == own_pid {
            continue;
        }
        let Ok(fds) = std::fs::read_dir(entry.path().join("fd")) else { continue };
        for fd in fds.flatten() {
            let Ok(st) = std::fs::metadata(fd.path()) else { continue };
            if st.rdev() == rdev && st.file_type().is_char_device() {
                found.push(pid);
                break;
            }
        }
    }
    found
}

/// The number and name of each v4l2loopback camera, lowest number first.
pub fn loopbacks_in(sysfs: &str) -> Vec<(u32, String)> {
    let mut found: Vec<(u32, String)> = std::fs::read_dir(sysfs).into_iter().flatten().flatten().filter(|e| e.path().join("max_openers").exists()).filter_map(|e| {
        let number = e.file_name().to_string_lossy().strip_prefix("video")?.parse().ok()?;
        Some((number, std::fs::read_to_string(e.path().join("name")).ok()?.trim().to_string()))
    }).collect();
    found.sort();
    found
}

/// Whether own_pid has one of these cameras open, and the names of the other programs that do.
pub fn users_at(devices: &[String], own_pid: u32, proc_root: &str) -> (bool, Vec<String>) {
    let pids: std::collections::BTreeSet<u32> = devices.iter().flat_map(|d| camera_holders(d, 0, proc_root)).collect();
    let mut names: Vec<String> = pids.iter().filter(|pid| **pid != own_pid)
        .filter_map(|pid| Some(std::fs::read_to_string(format!("{proc_root}/{pid}/comm")).ok()?.trim().to_string()))
        .map(|name| if is_obs(&name) { "OBS".into() } else { name }).collect();
    names.sort();
    names.dedup();
    (pids.contains(&own_pid), names)
}

/// How often to look for OBS at the camera.
const OBS_SCAN: std::time::Duration = std::time::Duration::from_secs(4);

/// Whether a program's name in /proc is OBS's.
fn is_obs(comm: &str) -> bool {
    matches!(comm, "obs" | ".obs-wrapped")
}

/// Whether OBS and no other app has device open. Only looks through what processes hold once one called OBS runs, so it's cheap without it.
fn obs_alone(device: &str, own_pid: u32, proc_root: &str) -> bool {
    let is_obs = |pid: &str| std::fs::read_to_string(format!("{proc_root}/{pid}/comm")).is_ok_and(|name| self::is_obs(name.trim()));
    let Ok(entries) = std::fs::read_dir(proc_root) else { return false };
    if !entries.flatten().any(|e| e.file_name().to_str().is_some_and(|pid| pid.bytes().all(|b| b.is_ascii_digit()) && is_obs(pid))) {
        return false;
    }
    let holders = camera_holders(device, own_pid, proc_root);
    !holders.is_empty() && holders.iter().all(|pid| is_obs(&pid.to_string()))
}

/// Looks every few seconds, on a thread of its own, whether OBS alone reads a camera; it ends with the camera.
pub(crate) struct ObsWatch {
    alone: std::sync::Arc<std::sync::atomic::AtomicBool>,
    _open: std::sync::mpsc::Sender<()>,
}

impl ObsWatch {
    pub fn start(device: &str) -> Option<ObsWatch> {
        let alone = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (open, closed) = std::sync::mpsc::channel::<()>();
        let (device, tell) = (device.to_string(), alone.clone());
        std::thread::Builder::new().name("obs-watch".into()).spawn(move || loop {
            let now = obs_alone(&device, std::process::id(), "/proc");
            if tell.swap(now, std::sync::atomic::Ordering::Relaxed) != now {
                log::info!("{device}: colours in {}", if now { "BT.709, only OBS reads it" } else { "BT.601" });
            }
            if closed.recv_timeout(OBS_SCAN) == Err(std::sync::mpsc::RecvTimeoutError::Disconnected) {
                return;
            }
        }).inspect_err(|e| log::warn!("Can't watch for OBS: {e}")).ok()?;
        Some(ObsWatch { alone, _open: open })
    }

    /// One that says what a test tells it to.
    #[cfg(test)]
    pub fn told(alone: std::sync::Arc<std::sync::atomic::AtomicBool>) -> ObsWatch {
        ObsWatch { alone, _open: std::sync::mpsc::channel().0 }
    }

    pub fn alone(&self) -> bool {
        self.alone.load(std::sync::atomic::Ordering::Relaxed)
    }
}

fn fourcc(code: u32) -> String {
    String::from_utf8_lossy(&code.to_le_bytes()).trim_end().to_string()
}

/// Whether the driver took the format asked for (width, height, pixel format, bytes per line). An app holding the device,
/// or a loopback with keep_format, leaves its own, and writing frames in ours to it would show as corrupt pictures.
fn check_format(device: &str, want: (u32, u32, u32, u32), got: &PixFormat) -> std::io::Result<()> {
    let (width, height, pixelformat, bytesperline) = want;
    let fail = |text: String| Err(std::io::Error::other(text));
    if got.width != width || got.height != height {
        let (w, h) = (got.width.to_string(), got.height.to_string());
        return fail(tr("{device} is held at {width}x{height} by an app reading it").field("device", device).field("width", w).field("height", h));
    }
    if got.pixelformat != pixelformat || got.bytesperline != bytesperline {
        return fail(tr("The virtual camera {device} is set to {format}, which Telescope can't write. Close the apps using it, or reload v4l2loopback without keep_format.")
            .field("device", device).field("format", fourcc(got.pixelformat)));
    }
    Ok(())
}

impl VirtualCamera {
    pub fn open(device: &str, width: u32, height: u32, fps: u32) -> std::io::Result<VirtualCamera> {
        let file = OpenOptions::new().read(true).write(true).open(device)?;
        let (pixelformat, bytesperline, sizeimage) = wire_format(width, height);
        let mut fmt = Format { type_: V4L2_BUF_TYPE_VIDEO_OUTPUT, ..Default::default() };
        fmt.pix = PixFormat {
            width, height, pixelformat, field: V4L2_FIELD_NONE, bytesperline,
            sizeimage, colorspace: V4L2_COLORSPACE_SRGB, priv_: 0, flags: 0, ycbcr_enc: 0, quantization: 0, xfer_func: 0,
        };
        // SAFETY: VIDIOC_S_FMT reads and writes a struct v4l2_format, whose size and layout Format has (asserted below)
        if unsafe { libc::ioctl(file.as_raw_fd(), VIDIOC_S_FMT, &mut fmt) } < 0 {
            return Err(std::io::Error::last_os_error());
        }
        let mut parm = StreamParm { type_: V4L2_BUF_TYPE_VIDEO_OUTPUT, numerator: 1, denominator: fps, ..Default::default() };
        // Only a hint for readers; fine if refused
        // SAFETY: VIDIOC_S_PARM reads and writes a struct v4l2_streamparm, which StreamParm matches in size
        unsafe { libc::ioctl(file.as_raw_fd(), VIDIOC_S_PARM, &mut parm) };
        check_format(device, (width, height, pixelformat, bytesperline), &fmt.pix)?;
        Ok(VirtualCamera { file, device: device.to_string(), width, height })
    }

    /// Writes one frame in the camera's wire_format.
    pub fn send(&mut self, frame: &[u8]) -> std::io::Result<()> {
        self.file.write_all(frame)
    }

    /// A camera writing to file, without the driver.
    #[cfg(test)]
    pub(crate) fn on_file(file: File, width: u32, height: u32) -> VirtualCamera {
        VirtualCamera { file, device: "/dev/video-test".into(), width, height }
    }
}

const _: () = assert!(std::mem::size_of::<Format>() == 208);
const _: () = assert!(std::mem::size_of::<StreamParm>() == 204);

#[cfg(test)]
mod tests {
    use super::*;

    fn sysfs(nodes: &[(&str, &str, &str)]) -> std::path::PathBuf {
        let dir = telescope_core::testing::scratch_dir("vcam-sysfs");
        for (node, name, format) in nodes {
            std::fs::create_dir_all(dir.join(node)).unwrap();
            std::fs::write(dir.join(node).join("name"), format!("{name}\n")).unwrap();
            std::fs::write(dir.join(node).join("format"), format).unwrap();
        }
        dir
    }

    #[test]
    fn extra_slots_are_found_by_their_label() {
        let dir = sysfs(&[("video11", "Telescope", ""), ("video20", "Telescope #3", ""), ("video21", "Other", "")]);
        let root = dir.to_string_lossy();
        assert_eq!(slot_device_in(&root, 0).as_deref(), Some(PHONE_DEV));
        assert_eq!(slot_device_in(&root, 2).as_deref(), Some("/dev/video20"));
        assert_eq!(slot_device_in(&root, 1), None);
        assert!(slot_ready_in(&root, 2) && !slot_ready_in(&root, 1) && slot_ready_in(&root, 0));
        let Err(why) = crate::open_node(slot_device_in(&root, 1), 1, 4, 4, 30, false) else { panic!("an unset slot opened") };
        assert!(why.contains("Telescope #2"), "{why}");
        assert_eq!(slot_label(0), "Telescope");
        assert_eq!(slot_label(3), "Telescope #4");
    }

    #[test]
    fn the_main_camera_is_not_another_apps_loopback() {
        let foreign = sysfs(&[("video11", "Elgato Virtual Camera", "")]);
        assert_eq!(slot_device_in(&foreign.to_string_lossy(), 0), None);
        let moved = sysfs(&[("video11", "Other", ""), ("video30", "Telescope", "")]);
        assert_eq!(slot_device_in(&moved.to_string_lossy(), 0).as_deref(), Some("/dev/video30"));
        let old = sysfs(&[("video11", "Phone Camera", "")]);
        assert_eq!(slot_device_in(&old.to_string_lossy(), 0).as_deref(), Some(PHONE_DEV));
    }

    #[test]
    fn a_main_camera_on_another_node_still_counts_as_there() {
        let hand_made = sysfs(&[("video30", "Telescope", "")]);
        assert!(main_camera_ready_in(&hand_made.to_string_lossy(), false));
        let none = sysfs(&[("video30", "Other", "")]);
        assert!(!main_camera_ready_in(&none.to_string_lossy(), false));
        assert!(main_camera_ready_in(&none.to_string_lossy(), true));
    }

    #[test]
    fn another_apps_loopback_at_the_usual_node_is_not_the_main_camera() {
        let foreign = sysfs(&[("video11", "Elgato Virtual Camera", "")]);
        assert!(!main_camera_ready_in(&foreign.to_string_lossy(), true));
        let both = sysfs(&[("video11", "Other", ""), ("video30", "Telescope", "")]);
        assert!(main_camera_ready_in(&both.to_string_lossy(), true));
        let unreadable = sysfs(&[]);
        assert!(main_camera_ready_in(&unreadable.to_string_lossy(), true), "no name to read: the usual node counts");
    }

    #[test]
    fn a_hand_made_main_camera_is_found_when_the_usual_node_is_missing() {
        let hand_made = sysfs(&[("video30", "Telescope", "")]);
        assert_eq!(slot_device_in(&hand_made.to_string_lossy(), 0).as_deref(), Some("/dev/video30"));
        assert_eq!(phone_dev_in(&hand_made.to_string_lossy()), None);
    }

    #[test]
    fn extra_slots_are_found_under_either_name() {
        let dir = sysfs(&[("video20", "Phone Camera 3", ""), ("video21", "Telescope #4", ""), ("video22", "Phone Camera 2", ""), ("video23", "Telescope #2", "")]);
        let root = dir.to_string_lossy();
        assert_eq!(slot_device_in(&root, 2).as_deref(), Some("/dev/video20"));
        assert_eq!(slot_device_in(&root, 3).as_deref(), Some("/dev/video21"));
        assert_eq!(slot_device_in(&root, 1).as_deref(), Some("/dev/video23"), "the new name wins over the old one");
        let old_only = sysfs(&[("video20", "Phone Camera 2", "")]);
        assert_eq!(slot_device_in(&old_only.to_string_lossy(), 1).as_deref(), Some("/dev/video20"));
    }

    // The Linux half
    #[test]
    fn another_slot_opens_its_own_device() {
        let dir = sysfs(&[("video9942", "Telescope #3", "")]);
        let device = slot_device_in(&dir.to_string_lossy(), 2);
        assert_eq!(device.as_deref(), Some("/dev/video9942"));
        let Err(why) = crate::open_node(device, 2, 4, 4, 30, false) else { panic!("no such device here") };
        assert!(why.starts_with("/dev/video9942:"), "{why}");
    }

    #[test]
    fn locked_size_reads_the_drivers_format() {
        for (text, size) in [("YU12:1280x720@30", Some((1280, 720))), ("", None), ("garbage", None), ("YU12:axb@30", None)] {
            let dir = sysfs(&[("video11", "Telescope", text)]);
            assert_eq!(locked_size_in(&dir.to_string_lossy(), "/dev/video11"), size, "{text}");
        }
        assert_eq!(locked_size_in("/nonexistent", "/dev/video11"), None);
    }

    fn pix(width: u32, height: u32, pixelformat: u32, bytesperline: u32) -> PixFormat {
        PixFormat { width, height, pixelformat, field: 1, bytesperline, sizeimage: 0, colorspace: 0, priv_: 0, flags: 0,
                    ycbcr_enc: 0, quantization: 0, xfer_func: 0 }
    }

    #[test]
    fn a_device_kept_in_another_pixel_format_is_refused() {
        let (yuyv, want) = (u32::from_le_bytes(*b"YUYV"), (4, 2, V4L2_PIX_FMT_YUV420, 4));
        assert!(check_format("/dev/video11", want, &pix(4, 2, V4L2_PIX_FMT_YUV420, 4)).is_ok());
        let why = check_format("/dev/video11", want, &pix(4, 2, yuyv, 8)).unwrap_err().to_string();
        assert!(why.contains("/dev/video11") && why.contains("YUYV"), "{why}");
        assert!(check_format("/dev/video11", want, &pix(4, 2, V4L2_PIX_FMT_YUV420, 8)).is_err());
        let why = check_format("/dev/video11", want, &pix(8, 4, V4L2_PIX_FMT_YUV420, 8)).unwrap_err().to_string();
        assert!(why.contains("8x4"), "{why}");
    }

    #[test]
    fn only_loopback_cameras_are_listed_by_number() {
        let dir = sysfs(&[("video11", "Telescope", ""), ("video2", "OBS Virtual Camera", ""), ("video0", "Webcam", "")]);
        for node in ["video11", "video2"] {
            std::fs::write(dir.join(node).join("max_openers"), "10\n").unwrap();
        }
        assert_eq!(loopbacks_in(&dir.to_string_lossy()), [(2, "OBS Virtual Camera".to_string()), (11, "Telescope".to_string())]);
    }

    #[test]
    fn the_programs_at_a_camera_are_named_once_and_telescope_apart() {
        let proc = telescope_core::testing::scratch_dir("vcam-users-proc");
        for (pid, name) in [("1", "telescope"), ("20", "obs"), ("21", ".obs-wrapped"), ("30", "zoom")] {
            std::fs::create_dir_all(proc.join(pid).join("fd")).unwrap();
            std::fs::write(proc.join(pid).join("comm"), format!("{name}\n")).unwrap();
            std::os::unix::fs::symlink("/dev/null", proc.join(pid).join("fd").join("5")).unwrap();
        }
        assert_eq!(users_at(&["/dev/null".into()], 1, &proc.to_string_lossy()), (true, vec!["OBS".to_string(), "zoom".to_string()]));
    }

    #[test]
    fn obs_alone_at_the_camera_is_told_from_obs_with_company() {
        let proc = telescope_core::testing::scratch_dir("vcam-obs-proc");
        let root = proc.to_string_lossy().to_string();
        let run = |pid: &str, name: &str, holds: bool| {
            std::fs::create_dir_all(proc.join(pid).join("fd")).unwrap();
            std::fs::write(proc.join(pid).join("comm"), format!("{name}\n")).unwrap();
            if holds {
                std::os::unix::fs::symlink("/dev/null", proc.join(pid).join("fd").join("5")).unwrap();
            }
        };
        run("10", "firefox", false);
        assert!(!obs_alone("/dev/null", 1, &root), "nobody reads it");
        run("20", "obs", false);
        assert!(!obs_alone("/dev/null", 1, &root), "OBS runs without the camera");
        run("30", ".obs-wrapped", true);
        run("1", "telescope", true);
        assert!(obs_alone("/dev/null", 1, &root), "Telescope itself doesn't count");
        run("40", "zoom", true);
        assert!(!obs_alone("/dev/null", 1, &root), "another app reads BT.601");
    }

    #[test]
    fn camera_holders_skips_this_process() {
        let me = std::process::id();
        assert!(!camera_holders("/dev/null", me, "/proc").contains(&me));
        assert!(camera_holders("/nonexistent/device", me, "/proc").is_empty());
    }
}
