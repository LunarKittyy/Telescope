//! Virtual cameras behind core's Outputs trait: v4l2loopback slots on Linux, the Windows 11 camera's shared
//! memory and UnityCapture on Windows, the wait screen that holds them while idle and the watch that tells whether an
//! app reads them. Also the Stream output card and the Webcam source, which the shell gets as plugins.

pub mod bt709;
pub mod convert;
pub mod drawn;
pub mod held;
pub mod linux_setup;
pub mod mf;
pub mod shared_region;
#[cfg(target_os = "linux")]
pub mod pipewire;
#[cfg(target_os = "linux")]
mod pipewire_camera;
pub mod spout;
pub(crate) mod scan_pace;
pub mod spout_send;
pub mod spout_shared;
pub mod start_show;
pub mod stream_output;
pub mod unitycapture;
pub mod wait_screen;
pub mod wait_screen_plugin;
pub mod watch;
pub mod webcam;
pub mod webcam_capture;
pub mod webcam_controls;
pub mod webcam_hold;
pub mod webcams;
pub mod webcams_win;
pub mod wincam;
pub mod wininstall;

#[cfg(test)]
mod ui_check;

#[cfg(target_os = "linux")]
pub mod v4l2;
#[cfg(windows)]
pub mod win;

use held::Gate;
use std::sync::{Arc, OnceLock};
use std::time::Duration;
#[cfg(any(not(windows), test))]
use telescope_core::frame::Frame;
use telescope_core::frame::PixelFormat;
#[cfg(target_os = "linux")]
use telescope_core::media::Leave;
use telescope_core::output::{Outputs, Released, SetupAction, SetupResult, SetupStatus, Slot, VideoOutput};

/// Virtual cameras streams can go to at once: the usual one and up to three more.
pub const MAX_SLOTS: u32 = 4;
/// Seconds before trying a camera that wouldn't open again.
pub const RETRY_OPEN: Duration = Duration::from_secs(3);
/// Old-driver fallback: how often to look for readers in /proc.
pub const PROC_SCAN_PERIOD: Duration = Duration::from_secs(5);
/// Windows 11 camera: how often the watch looks at it.
pub const MF_WATCH_PERIOD: Duration = Duration::from_millis(500);

/// Everything holding the cameras while idle, for a driver reload.
fn gate() -> &'static Arc<Gate> {
    static GATE: OnceLock<Arc<Gate>> = OnceLock::new();
    GATE.get_or_init(Arc::default)
}

/// What apps list slot's camera as on this system.
pub fn slot_label(slot: u32) -> String {
    #[cfg(target_os = "linux")]
    return v4l2::slot_label(slot);
    #[cfg(not(target_os = "linux"))]
    wincam::slot_label(slot)
}

/// The virtual cameras on this computer. device: use this one as slot 0 instead of /dev/video11.
#[derive(Default)]
pub struct VirtualCameras {
    pub device: Option<String>,
    /// Leave the camera alone while nothing streams to it: no wait screen and no watch of who reads it (a dev copy next to the real app).
    pub hands_off_when_idle: bool,
    /// Whether the watch's last answer can be trusted to mean nobody reads (watch::WatchDeps::reliable).
    watch_reliable: Arc<std::sync::atomic::AtomicBool>,
    /// The start animations going on the cameras.
    starts: start_show::Starts,
}

#[cfg(target_os = "linux")]
struct V4l2 {
    camera: v4l2::VirtualCamera,
    /// Says when OBS alone reads the camera, which takes every camera's picture for BT.709.
    obs: Option<v4l2::ObsWatch>,
    /// The picture in BT.709, kept for its allocation.
    bt709: Vec<u8>,
    /// The same pictures for the camera's PipeWire source.
    pipewire: Option<pipewire_camera::Feed>,
    /// Whether the next frame may still leave when it is written, and when that source gets to it (VideoOutput::goes_with).
    leave: Option<Leave>,
}

#[cfg(target_os = "linux")]
impl VideoOutput for V4l2 {
    fn send(&mut self, frame: &Frame) -> Result<(), String> {
        let leave = self.leave.take();
        let converted;
        let frame = match frame.format {
            PixelFormat::Rgba => {
                converted = convert::rgb_to_i420(&frame.data, frame.width, frame.height, 4, false);
                &converted
            }
            _ => frame,
        };
        let camera = &mut self.camera;
        if frame.format != PixelFormat::I420 || (frame.width, frame.height) != (camera.width, camera.height) {
            return Err(format!("{} takes I420 at {}x{}", camera.device, camera.width, camera.height));
        }
        let wrote = if v4l2::takes_bgr(frame.width, frame.height) {
            let bgr = convert::i420_to_bgr(frame);
            Leave::let_out(leave.as_ref(), || camera.send(&bgr))
        } else if self.obs.as_ref().is_some_and(v4l2::ObsWatch::alone) {
            bt709::planes_into(frame, &mut self.bt709);
            Leave::let_out(leave.as_ref(), || camera.send(&self.bt709))
        } else if let Some(there) = frame.surface() {
            // Straight from where the card put it, or from a copy when it can't be read there
            let mut wrote = None;
            there.read(&mut |bytes| wrote = Some(Leave::let_out(leave.as_ref(), || camera.send(bytes))));
            wrote.unwrap_or_else(|| {
                let copy = there.ram();
                Leave::let_out(leave.as_ref(), || camera.send(&copy.data))
            })
        } else {
            Leave::let_out(leave.as_ref(), || camera.send(&frame.data))
        };
        // Something began hiding while it was made ready: the hidden one comes next
        let Some(wrote) = wrote else { return Ok(()) };
        wrote.map_err(|e| format!("{}: {e}", camera.device))?;
        if let Some(feed) = &self.pipewire {
            feed.offer(frame, leave);
        }
        Ok(())
    }

    fn goes_with(&mut self, leave: Leave) {
        self.leave = Some(leave);
    }

    fn size(&self) -> (u32, u32) {
        (self.camera.width, self.camera.height)
    }

    fn device(&self) -> String {
        self.camera.device.clone()
    }
}

impl VirtualCameras {
    /// watch_slot, with what says whether its answer can be trusted.
    fn watch_with(&self, slot: u32, on_change: Box<dyn Fn(bool) + Send + Sync>, reliable: Arc<std::sync::atomic::AtomicBool>) -> Option<Box<dyn telescope_core::output::Held>> {
        if self.hands_off_when_idle {
            return None;
        }
        #[cfg(target_os = "linux")]
        let device: Arc<dyn Fn() -> String + Send + Sync> = {
            // An extra camera that isn't set up has nothing to watch
            if slot != 0 && self.node(slot).is_none() {
                return None;
            }
            let preset = self.device.clone();
            // Looked up at every open: a camera can come back under another number
            Arc::new(move || watched_node(v4l2::SYSFS, preset.as_deref(), slot))
        };
        #[cfg(not(target_os = "linux"))]
        let device: Arc<dyn Fn() -> String + Send + Sync> = Arc::new(String::new);
        let holder_device = device.clone();
        let deps = watch::WatchDeps {
            device,
            retry_open: RETRY_OPEN,
            proc_scan: PROC_SCAN_PERIOD,
            #[cfg(target_os = "linux")]
            holders: Arc::new(move || v4l2::camera_holders(&holder_device(), std::process::id(), "/proc")),
            #[cfg(not(target_os = "linux"))]
            holders: Arc::new(move || { let _ = &holder_device; Vec::new() }),
            #[cfg(target_os = "linux")]
            elsewhere: Arc::new(move || pipewire_camera::is_read(slot)),
            #[cfg(not(target_os = "linux"))]
            elsewhere: Arc::new(|| false),
            #[cfg(windows)]
            use_mf: Arc::new(move || wincam::use_mf(&wincam::System, slot)),
            #[cfg(not(windows))]
            use_mf: Arc::new(|| false),
            #[cfg(windows)]
            mf_open: Arc::new(move || mf::open_shared(slot)),
            #[cfg(not(windows))]
            mf_open: Arc::new(|| None),
            mf_period: MF_WATCH_PERIOD,
            linger: mf::WATCH_LINGER,
            #[cfg(windows)]
            uc_want: Arc::new(move || {
                let num = wincam::uc_filter_for(&wincam::System, &wininstall::unitycapture_dir(), slot)?;
                let event = win::Event::open(&wincam::uc_object_name("Want", num), win::SYNCHRONIZE)?;
                Some(Box::new(watch::WinWant(event, num)) as Box<dyn watch::WantEvent>)
            }),
            #[cfg(not(windows))]
            uc_want: Arc::new(|| None),
            reliable,
        };
        let watcher = watch::Watcher::new(on_change, deps);
        Some(Box::new(watch::CameraWatch(held::Held::new(watcher, gate()))))
    }

    /// slot's /dev/video node on Linux, if it's set up.
    #[cfg(target_os = "linux")]
    fn node(&self, slot: u32) -> Option<String> {
        node_for(self.device.as_deref(), slot)
    }
}

/// slot's /dev/video node given the main camera's configured one (VirtualCameras::node, which a watch repeats later on its own).
#[cfg(target_os = "linux")]
fn node_for(preset: Option<&str>, slot: u32) -> Option<String> {
    node_in(v4l2::SYSFS, preset, slot)
}

#[cfg(target_os = "linux")]
fn node_in(sysfs: &str, preset: Option<&str>, slot: u32) -> Option<String> {
    if slot == 0 {
        if let Some(d) = preset {
            return Some(d.to_string());
        }
        // The usual node unless another app's loopback holds it, else found under its label
        return v4l2::slot_device_in(sysfs, 0).filter(|d| std::path::Path::new(d).exists());
    }
    v4l2::slot_device_in(sysfs, slot)
}

/// The device a camera watch opens: slot's node, or nothing until it is there (never another app's device at the usual path).
#[cfg(target_os = "linux")]
fn watched_node(sysfs: &str, preset: Option<&str>, slot: u32) -> String {
    node_in(sysfs, preset, slot).unwrap_or_default()
}

/// Open slot's camera on this system (vcam.open_camera).
#[cfg(target_os = "linux")]
fn open_slot(cams: &VirtualCameras, slot: u32, width: u32, height: u32, fps: u32) -> Result<Box<dyn VideoOutput>, String> {
    // A dev copy stays out of the real app's way: a second source would carry the same name
    open_node(cams.node(slot), slot, width, height, fps, !cams.hands_off_when_idle)
}

/// Open device for slot, which isn't set up without one.
#[cfg(target_os = "linux")]
fn open_node(device: Option<String>, slot: u32, width: u32, height: u32, fps: u32, publish: bool) -> Result<Box<dyn VideoOutput>, String> {
    let Some(device) = device else {
        return Err(format!("{} isn't set up", slot_label(slot)));
    };
    v4l2::VirtualCamera::open(&device, width, height, fps)
        .map(|camera| {
            let pipewire = publish.then(|| pipewire_camera::Feed::join(slot, slot_label(slot), &device));
            let obs = v4l2::ObsWatch::start(&device);
            Box::new(V4l2 { camera, obs, bt709: Vec::new(), pipewire, leave: None }) as Box<dyn VideoOutput>
        })
        .map_err(|e| open_error(&device, &e))
}

/// What the banner says when device doesn't open.
#[cfg(target_os = "linux")]
fn open_error(device: &str, e: &std::io::Error) -> String {
    use telescope_core::i18n::Fields;
    match e.raw_os_error() {
        // The desktop gives the cameras only to whoever is signed in at the computer itself, the group works from anywhere
        Some(libc::EACCES) => telescope_core::i18n::tr("You don't have permission to use {device}. Run {command} in a terminal, then restart the computer.")
            .field("device", device).field("command", "sudo usermod -aG video $USER"),
        Some(libc::EBUSY) => telescope_core::i18n::tr("Another app is already sending its picture to {device}. Close that app or stop its camera.").field("device", device),
        Some(_) => format!("{device}: {e}"),
        None => e.to_string(),
    }
}

#[cfg(windows)]
fn open_slot(_cams: &VirtualCameras, slot: u32, width: u32, height: u32, _fps: u32) -> Result<Box<dyn VideoOutput>, String> {
    let shared = || Box::new(move || mf::open_shared(slot)) as mf::Opener;
    open_windows(Arc::new(wincam::System), &wininstall::unitycapture_dir(), slot, width, height, shared, |num| Box::new(unitycapture::Shared::new(num)))
}

/// Windows: slot's camera, the Windows 11 one where it's set up, else UnityCapture. Either kind counts as outdated once
/// the slot goes to the other (vcam.camera_changed). shared reaches the former's memory, filter the latter's number.
#[cfg(any(windows, test))]
fn open_windows(
    reg: Arc<dyn wincam::Registry>, uc_dir: &std::path::Path, slot: u32, width: u32, height: u32, shared: impl FnOnce() -> mf::Opener,
    filter: impl FnOnce(u32) -> Box<dyn unitycapture::Target>,
) -> Result<Box<dyn VideoOutput>, String> {
    let label = wincam::slot_label(slot);
    let to_mf = {
        let reg = reg.clone();
        move || wincam::use_mf(reg.as_ref(), slot)
    };
    if to_mf() {
        return Ok(Box::new(mf::MfCamera::new(width, height, label, shared(), Box::new(to_mf))));
    }
    // Registered before it was named Telescope: the main camera takes Telescope's own filter, never another app's
    let num = wincam::uc_filter_for(reg.as_ref(), uc_dir, slot).ok_or_else(|| format!("{label} isn't set up"))?;
    Ok(Box::new(unitycapture::UcCamera::new(width, height, label, filter(num), Box::new(to_mf))))
}

/// Windows: the size slot's camera is stuck at, which only the Windows 11 camera has (vcam._mf_locked_size).
#[cfg(any(windows, test))]
fn locked_size_on(reg: &dyn wincam::Registry, slot: u32, open: impl FnOnce() -> Option<mf::SharedView>) -> Option<(u32, u32)> {
    if !wincam::use_mf(reg, slot) {
        return None;
    }
    open()?.reader_size()
}

#[cfg(not(any(target_os = "linux", windows)))]
fn open_slot(_cams: &VirtualCameras, _slot: u32, width: u32, height: u32, _fps: u32) -> Result<Box<dyn VideoOutput>, String> {
    Ok(Box::new(PreviewOnly { size: (width, height) }))
}

/// Stands in where there is no virtual camera: frames go nowhere, which keeps a stream running for the preview and the effects.
#[cfg(not(any(target_os = "linux", windows)))]
struct PreviewOnly {
    size: (u32, u32),
}

#[cfg(not(any(target_os = "linux", windows)))]
impl VideoOutput for PreviewOnly {
    fn send(&mut self, _frame: &Frame) -> Result<(), String> {
        Ok(())
    }

    fn size(&self) -> (u32, u32) {
        self.size
    }

    /// The status bar's "Streaming ... to ...".
    fn device(&self) -> String {
        telescope_core::i18n::tr("the preview only")
    }
}

impl Outputs for VirtualCameras {
    fn available(&self) -> bool {
        cfg!(any(target_os = "linux", windows))
    }

    fn slots(&self) -> Vec<Slot> {
        (0..MAX_SLOTS).filter_map(|slot| {
            #[cfg(target_os = "linux")]
            let device = self.node(slot).filter(|d| std::path::Path::new(d).exists())?;
            #[cfg(windows)]
            let device = (wincam::slot_ready(&wincam::System, slot) && (slot > 0 || wincam::use_mf(&wincam::System, 0)
                || !wincam::uc_names(&wincam::System).is_empty())).then(|| format!("{}{slot}", mf::SHARED_NAME))?;
            #[cfg(not(any(target_os = "linux", windows)))]
            let device: String = None?;
            Some(Slot { slot, name: slot_label(slot), device })
        }).collect()
    }

    fn formats(&self) -> Vec<PixelFormat> {
        vec![PixelFormat::I420]
    }

    fn open(&self, slot: u32, width: u32, height: u32, fps: u32) -> Result<Box<dyn VideoOutput>, String> {
        if let Some(start) = self.starts.on(slot) {
            start.make_room();
        }
        open_slot(self, slot, width, height, fps)
    }

    fn start_step(&self, slot: u32, look: Option<&'static telescope_core::start::Look>, step: usize) {
        if let Some(start) = self.starts.on(slot) {
            start.step(look, step);
        }
    }

    fn opening(&self, slot: u32) -> Option<Box<dyn telescope_core::output::Opening>> {
        Some(Box::new(self.starts.on(slot)?.opens()?))
    }

    fn max_slots(&self) -> u32 {
        MAX_SLOTS
    }

    fn slot_label(&self, slot: u32) -> String {
        slot_label(slot)
    }

    fn slot_ready(&self, slot: u32) -> bool {
        if slot == 0 {
            return true;
        }
        #[cfg(target_os = "linux")]
        return v4l2::slot_ready_in(v4l2::SYSFS, slot);
        #[cfg(windows)]
        return wincam::slot_ready(&wincam::System, slot);
        #[cfg(not(any(target_os = "linux", windows)))]
        false
    }

    fn locked_size(&self, slot: u32) -> Option<(u32, u32)> {
        #[cfg(target_os = "linux")]
        return v4l2::locked_size_in(v4l2::SYSFS, &self.node(slot)?);
        #[cfg(windows)]
        return locked_size_on(&wincam::System, slot, || mf::open_shared(slot));
        #[cfg(not(any(target_os = "linux", windows)))]
        {
            let _ = slot;
            None
        }
    }

    fn watch(&self, on_change: Box<dyn Fn(bool) + Send + Sync>) -> Option<Box<dyn telescope_core::output::Held>> {
        self.watch_with(0, on_change, self.watch_reliable.clone())
    }

    fn watch_slot(&self, slot: u32, on_change: Box<dyn Fn(bool) + Send + Sync>) -> Option<Box<dyn telescope_core::output::Held>> {
        // What the main camera's watch can vouch for is what the stream's idle stop goes by: any other watch's is its own
        self.watch_with(slot, on_change, Arc::default())
    }

    fn watch_reliable(&self) -> bool {
        self.watch_reliable.load(std::sync::atomic::Ordering::SeqCst)
    }

    fn wait_screen(&self, slot: u32) -> Option<Box<dyn telescope_core::output::WaitScreen>> {
        if self.hands_off_when_idle {
            return None;
        }
        Some(Box::new(wait_screen::WaitScreen::new(self.screen_deps(slot), gate())))
    }

    // v4l2loopback (exclusive_caps) offers a camera only while something writes to it. Windows' cameras are there without.
    fn blank_screen(&self) -> Option<Box<dyn telescope_core::output::WaitScreen>> {
        if !cfg!(target_os = "linux") || self.hands_off_when_idle {
            return None;
        }
        let deps = wait_screen::Deps { loader: wait_screen::black_loader(), ..self.screen_deps(0) };
        Some(Box::new(wait_screen::WaitScreen::new(deps, gate())))
    }

    fn release_devices(&self) -> Released {
        gate().release()
    }

    #[allow(clippy::needless_return)] // the other platforms' blocks follow it
    fn setup_status(&self) -> SetupStatus {
        #[cfg(target_os = "linux")]
        {
            let setup = linux_setup::Setup { sys: &linux_setup::Real };
            let loaded = setup.module_loaded();
            let installed = setup.module_installed();
            // A loaded module got past Secure Boot already
            let secure_boot = if installed && !loaded { setup.secure_boot() } else { linux_setup::SecureBoot::Fine };
            let enrol_command = match &secure_boot {
                linux_setup::SecureBoot::NotEnrolled { command } => command.clone(),
                _ => String::new(),
            };
            let ready = v4l2::main_camera_ready_in(v4l2::SYSFS, setup.devices_ready());
            return SetupStatus { installed, loaded, ready, taken: loaded && !ready && setup.taken(), obs_node: std::path::Path::new(linux_setup::OBS_DEV).exists(), persisted: setup.persisted(), usb_rule: setup.usb_rule_installed(),
                                 secure_boot: secure_boot.name().into(), enrol_command,
                                 install_command: if installed { String::new() } else { setup.install_command() }, ..SetupStatus::default() };
        }
        #[cfg(windows)]
        {
            return wincam::setup_status(&wincam::System, &wininstall::unitycapture_dir(), &wininstall::mf_camera_dir());
        }
        #[cfg(not(any(target_os = "linux", windows)))]
        SetupStatus::default()
    }

    #[allow(clippy::needless_return)] // the other platforms' blocks follow it
    fn set_up(&self, action: SetupAction, _progress: &dyn Fn(&str)) -> SetupResult {
        #[cfg(target_os = "linux")]
        {
            let setup = linux_setup::Setup { sys: &linux_setup::Real };
            // Without a way to add one the module is loaded again, which takes every camera to be free
            let let_go = || (setup.module_loaded() && !setup.can_add()).then(|| self.release_devices());
            return match action {
                SetupAction::Load { persist, extras } => {
                    let _released = let_go();
                    setup.install(persist, extras)
                }
                SetupAction::Reload => {
                    let _released = self.release_devices();
                    setup.reload()
                }
                SetupAction::Unload => {
                    let _released = self.release_devices();
                    setup.unload()
                }
                SetupAction::Persist { on: true } => setup.persist_enable((1..MAX_SLOTS).any(|n| self.slot_ready(n))),
                SetupAction::Persist { on: false } => setup.persist_disable(),
                SetupAction::AddSlots => {
                    let missing: Vec<u32> = (1..MAX_SLOTS).filter(|n| !self.slot_ready(*n)).collect();
                    let _released = let_go();
                    setup.add_devices(&missing)
                }
                SetupAction::RemoveSlots => {
                    let devices: Vec<String> = (1..MAX_SLOTS).filter_map(|n| self.node(n)).collect();
                    let _released = self.release_devices();
                    setup.remove_devices(&devices)
                }
                SetupAction::UsbRule { on } => setup.set_usb_rule(on),
                SetupAction::RemoveAll => {
                    let _released = self.release_devices();
                    setup.remove_all()
                }
                SetupAction::Install { .. } => SetupResult { ok: false, message: "Linux sets up v4l2loopback instead".into(), command: None },
            };
        }
        #[cfg(windows)]
        {
            return install_for(action, || self.release_devices(), |devices, reset| {
                wininstall::install_camera(&wininstall::Windows, devices, reset, _progress)
            });
        }
        #[cfg(not(any(target_os = "linux", windows)))]
        {
            let _ = action;
            SetupResult { ok: false, message: "Installing the camera from here isn't in this build yet".into(), command: None }
        }
    }
}

impl VirtualCameras {
    /// The wait screen's ties to slot's camera.
    pub fn screen_deps(&self, slot: u32) -> wait_screen::Deps {
        let (one, other) = (VirtualCameras { device: self.device.clone(), ..VirtualCameras::default() }, VirtualCameras { device: self.device.clone(), ..VirtualCameras::default() });
        let open = Arc::new(move |slot, w, h, fps| open_slot(&one, slot, w, h, fps));
        let start = self.starts.on(slot).cloned().unwrap_or_default();
        wait_screen::Deps { start, ..screen_deps_on(slot, open, Arc::new(move |slot| other.locked_size(slot))) }
    }
}

/// Opens a slot's camera at width x height, fps.
type OpenSlot = Arc<dyn Fn(u32, u32, u32, u32) -> Result<Box<dyn VideoOutput>, String> + Send + Sync>;
/// The size an app still reading a slot's camera holds it at.
type LockedSlot = Arc<dyn Fn(u32) -> Option<(u32, u32)> + Send + Sync>;

fn screen_deps_on(slot: u32, open: OpenSlot, locked: LockedSlot) -> wait_screen::Deps {
    wait_screen::Deps {
        open_camera: Arc::new(move |w, h, fps, _fmt| open(slot, w, h, fps)),
        loader: wait_screen::default_loader(),
        locked: Arc::new(move || locked(slot)),
        filter_probe: filter_probe(slot),
        i420: true,
        pace: wait_screen::Pace::default(),
        start: Arc::default(),
    }
}

/// Windows: a setup action through install(devices, reset). Removing cameras lets go of them for the whole install.
#[cfg(any(windows, test))]
fn install_for(action: SetupAction, release: impl FnOnce() -> Released, install: impl FnOnce(u32, bool) -> (bool, String)) -> SetupResult {
    let (devices, reset, _released) = match action {
        SetupAction::Install { devices, reset } => (devices, reset, None),
        SetupAction::AddSlots => (MAX_SLOTS, false, None),
        SetupAction::RemoveSlots => (1, true, Some(release())),
        _ => return SetupResult { ok: false, message: "Windows installs the camera instead".into(), command: None },
    };
    let (ok, message) = install(devices.max(1), reset);
    SetupResult { ok, message, command: None }
}

/// Windows: what tells the wait screen an app has opened slot's camera, so it sends right away, or None.
fn filter_probe(slot: u32) -> Option<wait_screen::FilterProbe> {
    #[cfg(windows)]
    {
        Some(match wincam::filter_probe_for(&wincam::System, slot)? {
            wincam::FilterProbe::Shared => Arc::new(move || {
                Some(Box::new(move || mf::open_shared(slot).is_some()) as Box<dyn Fn() -> bool + Send>)
            }),
            // An app's filter makes the mutex when it opens the camera; until then every send goes nowhere
            wincam::FilterProbe::Image => Arc::new(move || {
                let num = wincam::uc_filter_for(&wincam::System, &wininstall::unitycapture_dir(), slot)?;
                let name = wincam::uc_object_name("Mutx", num);
                Some(Box::new(move || win::Mutex::open(&name).is_some()) as Box<dyn Fn() -> bool + Send>)
            }),
        })
    }
    #[cfg(not(windows))]
    {
        let _ = slot;
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mf::tests::Opener as MfMemory;
    use crate::wincam::tests::FakeRegistry;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Mutex;
    use telescope_core::output::{Held as _, WaitScreen as _};

    struct Nothing(Arc<AtomicBool>);

    impl VideoOutput for Nothing {
        fn send(&mut self, _frame: &Frame) -> Result<(), String> {
            self.0.store(true, Ordering::SeqCst);
            Ok(())
        }
        fn size(&self) -> (u32, u32) {
            (8, 8)
        }
        fn device(&self) -> String {
            String::new()
        }
    }

    #[test]
    fn a_wait_screen_on_an_extra_camera_opens_that_one() {
        let (opened, asked) = (Arc::new(Mutex::new(Vec::new())), Arc::new(Mutex::new(Vec::new())));
        let sent = Arc::new(AtomicBool::new(false));
        let (o, a, s) = (opened.clone(), asked.clone(), sent.clone());
        let open: OpenSlot = Arc::new(move |slot, _, _, _| {
            o.lock().unwrap().push(slot);
            Ok(Box::new(Nothing(s.clone())) as Box<dyn VideoOutput>)
        });
        let deps = screen_deps_on(2, open, Arc::new(move |slot| {
            a.lock().unwrap().push(slot);
            None
        }));
        let screen = wait_screen::WaitScreen::new(deps, &Arc::new(Gate::default()));
        screen.show(64, 36, &Default::default(), false);
        wait_until(|| sent.load(Ordering::SeqCst));
        screen.stop();
        assert_eq!((opened.lock().unwrap()[0], asked.lock().unwrap()[0]), (2, 2));
    }

    fn wait_until(what: impl Fn() -> bool) {
        let until = std::time::Instant::now() + Duration::from_secs(30);
        while !what() {
            assert!(std::time::Instant::now() < until, "timed out");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Nowhere for UnityCapture's frames to go, but it says when it's let go of.
    struct NoFilter(Arc<AtomicBool>);

    impl unitycapture::Target for NoFilter {
        fn send(&mut self, _rgba: &[u8], _width: u32, _height: u32) -> Result<(), String> {
            Ok(())
        }
    }

    impl Drop for NoFilter {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }

    fn windows_camera(reg: &Arc<FakeRegistry>, slot: u32, shared: &MfMemory, closed: &Arc<AtomicBool>) -> Box<dyn VideoOutput> {
        let closed = closed.clone();
        let reg: Arc<dyn wincam::Registry> = reg.clone();
        open_windows(reg, std::path::Path::new(""), slot, 8, 4, || shared.opener(), |_num| Box::new(NoFilter(closed))).ok().unwrap()
    }

    #[test]
    fn windows_opens_the_windows_11_camera_where_it_is_set_up() {
        let reg = Arc::new(FakeRegistry::default().with_mf(&[0, 2]));
        let shared = MfMemory::new(Some(crate::mf::tests::reading(8, 4)));
        let mut cam = windows_camera(&reg, 2, &shared, &Arc::default());
        assert_eq!(cam.device(), "Telescope #3");
        cam.send(&convert::grey(8, 4, 0)).unwrap();
        assert_eq!(shared.header().counter, 2, "frames reach the Windows 11 camera's memory");
        assert!(wincam::slot_ready(reg.as_ref(), 2) && !wincam::slot_ready(reg.as_ref(), 1));
        assert_eq!(wincam::filter_probe_for(reg.as_ref(), 1), None);
        assert_eq!(wincam::filter_probe_for(reg.as_ref(), 2), Some(wincam::FilterProbe::Shared));
        assert_eq!(wincam::filter_probe_for(&FakeRegistry::uc(&[(0, "Telescope")]), 0), Some(wincam::FilterProbe::Image));
    }

    #[test]
    fn an_extra_unitycapture_camera_is_watched_through_its_own_filter() {
        let reg = FakeRegistry::uc(&[(0, "Telescope"), (2, "Telescope #2")]);
        assert_eq!(wincam::filter_probe_for(&reg, 1), Some(wincam::FilterProbe::Image));
        assert_eq!(wincam::filter_probe_for(&reg, 2), None, "no filter of that name to watch");
        // The objects the watcher and the probe open are the numbered ones the writer streams to
        let num = wincam::uc_filter_for(&reg, std::path::Path::new(""), 1).unwrap();
        assert_eq!(wincam::uc_object_name("Want", num), "UnityCapture_Want2");
    }

    const UC_DIR: &str = r"C:\app\unitycapture";

    /// open_windows on UnityCapture, with the camera number it picked.
    fn opened_number(reg: FakeRegistry, slot: u32) -> Result<(u32, String), String> {
        let (number, picked) = (Arc::new(Mutex::new(None)), Arc::default());
        let (shared, seen) = (MfMemory::new(None), number.clone());
        let cam = open_windows(Arc::new(reg), std::path::Path::new(UC_DIR), slot, 8, 4, || shared.opener(), move |num| {
            *seen.lock().unwrap() = Some(num);
            Box::new(NoFilter(picked))
        })?;
        let num = number.lock().unwrap().expect("a filter");
        Ok((num, cam.device()))
    }

    #[test]
    fn windows_opens_the_camera_named_telescope_or_any_older_registration() {
        assert_eq!(opened_number(FakeRegistry::uc(&[(0, "OBS"), (3, "Telescope")]), 0), Ok((3, "Telescope".to_string())));
        let legacy = FakeRegistry::uc(&[(2, "Unity Video Capture"), (5, "Other")]).with_uc_dll(2, &std::path::Path::new(UC_DIR).join(wincam::UC_DLL_64));
        assert_eq!(opened_number(legacy, 0), Ok((2, "Telescope".to_string())), "registered before it had the name");
        let theirs = FakeRegistry::uc(&[(0, "Unity Video Capture")]).with_uc_dll(0, std::path::Path::new(r"C:\Other\UnityCaptureFilter64.dll"));
        assert_eq!(opened_number(theirs, 0), Err("Telescope isn't set up".to_string()), "another app's filter is not ours");
        assert!(opened_number(FakeRegistry::uc(&[(0, "Unity Video Capture")]), 0).is_err(), "an unverified one is not ours either");
        assert!(opened_number(FakeRegistry::uc(&[]), 0).is_err());
    }

    #[test]
    fn another_slot_opens_its_own_camera() {
        assert_eq!(opened_number(FakeRegistry::uc(&[(0, "Telescope"), (4, "Telescope #3")]), 2), Ok((4, "Telescope #3".to_string())));
        let Err(why) = opened_number(FakeRegistry::uc(&[(0, "Telescope")]), 2) else { panic!("a slot with no registration opened") };
        assert_eq!(why, "Telescope #3 isn't set up", "only the main camera takes any older one");
    }

    #[cfg(not(any(target_os = "linux", windows)))]
    #[test]
    fn without_virtual_cameras_a_stream_still_has_somewhere_to_go() {
        let cameras = VirtualCameras::default();
        assert!(!cameras.available() && cameras.slots().is_empty());
        let mut out = cameras.open(0, 640, 480, 30).expect("a stand-in");
        assert_eq!(out.size(), (640, 480));
        assert_eq!(out.send(&Frame::new(640, 480, PixelFormat::I420, vec![0; 640 * 480 * 3 / 2])), Ok(()));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_watch_never_falls_back_to_another_apps_device_at_the_usual_node() {
        let dir = telescope_core::testing::scratch_dir("vcam-watch-sysfs");
        std::fs::create_dir_all(dir.join("video11")).unwrap();
        std::fs::write(dir.join("video11").join("name"), "Elgato Virtual Camera\n").unwrap();
        let sysfs = dir.to_string_lossy();
        assert_eq!(watched_node(&sysfs, None, 0), "");
        assert_eq!(watched_node(&sysfs, Some("/dev/video30"), 0), "/dev/video30");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_camera_that_is_taken_or_not_allowed_says_what_to_do() {
        let says = |code: i32| open_error("/dev/video11", &std::io::Error::from_raw_os_error(code));
        assert_eq!(says(libc::EACCES), "You don't have permission to use /dev/video11. Run sudo usermod -aG video $USER in a terminal, then restart the computer.");
        assert_eq!(says(libc::EBUSY), "Another app is already sending its picture to /dev/video11. Close that app or stop its camera.");
        assert!(says(libc::ENODEV).starts_with("/dev/video11: "), "{}", says(libc::ENODEV));
    }

    #[cfg(target_os = "linux")]
    fn written(width: u32, height: u32, frame: &Frame) -> Vec<u8> {
        let path = telescope_core::testing::scratch_dir("vcam-wire").join("frame");
        let file = std::fs::File::create(&path).unwrap();
        V4l2 { camera: v4l2::VirtualCamera::on_file(file, width, height), obs: None, bt709: Vec::new(), pipewire: None, leave: None }.send(frame).unwrap();
        std::fs::read(&path).unwrap()
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_picture_that_something_hides_while_it_is_made_ready_is_never_written() {
        use telescope_core::media::FrameSlot as _;
        let path = telescope_core::testing::scratch_dir("vcam-leave").join("frame");
        let wrote = || std::fs::metadata(&path).unwrap().len();
        // Each way a picture can be written: as it is, in BT.709 for OBS, and from where the card put it
        for (bt709, on_card) in [(false, false), (true, false), (false, true)] {
            let file = std::fs::File::create(&path).unwrap();
            let obs = v4l2::ObsWatch::told(Arc::new(AtomicBool::new(bt709)));
            let mut camera = V4l2 { camera: v4l2::VirtualCamera::on_file(file, 8, 4), obs: Some(obs), bt709: Vec::new(), pipewire: None, leave: None };
            let picture = Frame::new(8, 4, PixelFormat::I420, vec![100; 48]);
            let picture = if on_card { Frame::from_surface(8, 4, PixelFormat::I420, Arc::new(OnCard(picture.data.to_vec()))) } else { picture };
            let slot = Arc::new(telescope_core::testing::HidingSlot::default());
            camera.goes_with(slot.leave(1).unwrap());
            slot.hide_from(2);
            camera.send(&picture).unwrap();
            assert_eq!(wrote(), 0, "BT.709 {bt709}, on the card {on_card}: it went out clear");
            // What stands in for it comes without a leave, and nothing is left over that keeps it in
            camera.send_now(&picture).unwrap();
            assert_eq!(wrote(), 48);
            camera.goes_with(slot.leave(2).unwrap());
            camera.send(&picture).unwrap();
            assert_eq!(wrote(), 96);
        }
    }

    /// A picture that is still where the card put it: only `read` may touch it.
    #[cfg(target_os = "linux")]
    #[derive(Debug)]
    struct OnCard(Vec<u8>);

    #[cfg(target_os = "linux")]
    impl telescope_core::frame::DecodedSurface for OnCard {
        fn ram(&self) -> &Frame {
            panic!("the picture was copied off the card first")
        }

        fn as_any(&self) -> &dyn std::any::Any {
            self
        }

        fn read(&self, with: &mut dyn FnMut(&[u8])) -> bool {
            with(&self.0);
            true
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_picture_on_the_card_and_one_in_memory_reach_the_camera_in_the_same_colours_as_obs_comes_and_goes() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let (w, h) = (66, 34);
        let size = PixelFormat::I420.size(w, h);
        let picture = |n: usize| Frame::new(w, h, PixelFormat::I420, (0..size).map(|i| 16 + ((i * 37 + i / 66 * 11 + n * 53) % 220) as u8).collect::<Vec<u8>>());
        let folder = telescope_core::testing::scratch_dir("vcam-obs");
        let path = |name: &str| folder.join(name);
        let alone = Arc::new(AtomicBool::new(false));
        let camera = |name: &str| V4l2 {
            camera: v4l2::VirtualCamera::on_file(std::fs::File::create(path(name)).unwrap(), w, h),
            obs: Some(v4l2::ObsWatch::told(alone.clone())), bt709: Vec::new(), pipewire: None, leave: None,
        };
        let (mut straight, mut usual) = (camera("card"), camera("memory"));
        let mut want = Vec::new();
        let obs = [false, true, true, false, true, false, false];
        for (n, &reads) in obs.iter().enumerate() {
            alone.store(reads, Ordering::Relaxed);
            let frame = picture(n);
            straight.send(&Frame::from_surface(w, h, PixelFormat::I420, Arc::new(OnCard(frame.data.to_vec())))).unwrap();
            usual.send(&frame).unwrap();
            let mut converted = Vec::new();
            bt709::planes_into(&frame, &mut converted);
            assert_ne!(converted, *frame.data);
            want.push(if reads { converted } else { frame.data.to_vec() });
        }
        let wrote = ["card", "memory"].map(|name| std::fs::read(path(name)).unwrap());
        // Every picture arrives whole and once, each in one matrix from its first byte to its last
        for (way, wrote) in ["card", "memory"].iter().zip(&wrote) {
            assert_eq!(wrote.len(), size * obs.len(), "{way}");
            for (n, (got, want)) in wrote.chunks(size).zip(&want).enumerate() {
                assert!(got == want.as_slice(), "{way}: picture {n} with OBS alone {}", obs[n]);
            }
        }
    }

    #[test]
    fn the_virtual_camera_opens_in_its_own_format() {
        assert_eq!(VirtualCameras::default().formats(), [PixelFormat::I420], "what the stream hands over");
        #[cfg(target_os = "linux")]
        {
            let fourcc = |(format, line, frame): (u32, u32, u32)| (format.to_le_bytes(), line, frame);
            assert_eq!(fourcc(v4l2::wire_format(4, 4)), (*b"YU12", 4, 24));
            assert_eq!(fourcc(v4l2::wire_format(5, 4)), (*b"BGR3", 15, 60), "I420 needs even sizes");
            assert_eq!(fourcc(v4l2::wire_format(4, 3)), (*b"BGR3", 12, 36));
            // What's handed over is what the camera opened for
            let even = convert::grey(4, 4, 200);
            assert_eq!(written(4, 4, &even), *even.data);
            let odd = written(5, 4, &convert::grey(5, 4, 235));
            assert_eq!(odd.len(), 60);
            assert!(odd.iter().all(|&c| c > 250), "white stays white in BGR: {:?}", &odd[..6]);
            let mut blue = convert::grey(5, 4, 41);
            let luma = 5 * 4;
            let chroma = blue.data.len() - luma;
            blue.data_mut()[luma..luma + chroma / 2].fill(240);
            blue.data_mut()[luma + chroma / 2..].fill(110);
            let pixel = written(5, 4, &blue);
            assert!(pixel[0] > 240 && pixel[1] < 15 && pixel[2] < 15, "blue comes first: {:?}", &pixel[..3]);
        }
        // Windows' two cameras take the same frames and turn them into what they need themselves
        let (reg, shared) = (Arc::new(FakeRegistry::uc(&[(0, "Telescope")])), MfMemory::new(None));
        windows_camera(&reg, 0, &shared, &Arc::default()).send(&convert::grey(8, 4, 0)).unwrap();
    }

    #[test]
    fn a_camera_is_outdated_once_its_slot_goes_to_the_other_kind() {
        let reg = Arc::new(FakeRegistry::uc(&[(0, "Telescope"), (1, "Telescope #2")]).with_mf(&[0]));
        let shared = MfMemory::new(None);
        let (mf_cam, uc_cam) = (windows_camera(&reg, 0, &shared, &Arc::default()), windows_camera(&reg, 1, &shared, &Arc::default()));
        assert!(!mf_cam.outdated() && !uc_cam.outdated());
        let moved = FakeRegistry::default().with_mf(&[1]);
        reg.take_cameras_from(&moved);
        assert!(mf_cam.outdated(), "slot 0 left the Windows 11 camera");
        assert!(uc_cam.outdated(), "slot 1 moved to it");
        // Linux has one kind of camera, so its cameras keep the trait's answer
        assert!(!Nothing(Arc::default()).outdated());
    }

    #[test]
    fn the_wait_screen_moves_to_a_camera_installed_while_it_runs() {
        let reg = Arc::new(FakeRegistry { build: wincam::MF_MIN_BUILD, ..FakeRegistry::uc(&[(0, "Telescope")]) });
        let attempts = Arc::new(Mutex::new(0));
        let closed: Arc<AtomicBool> = Arc::default();
        let (r, a, c) = (reg.clone(), attempts.clone(), closed.clone());
        let shared = MfMemory::new(None);
        let open: OpenSlot = Arc::new(move |slot, _, _, _| {
            *a.lock().unwrap() += 1;
            Ok(windows_camera(&r, slot, &shared, &c))
        });
        let mut deps = screen_deps_on(0, open, Arc::new(|_| None));
        deps.pace = wait_screen::Pace { idle: Duration::from_millis(20), ..wait_screen::Pace::default() };
        let screen = wait_screen::WaitScreen::new(deps, &Arc::new(Gate::default()));
        screen.show(8, 8, &Default::default(), false);
        wait_until(|| *attempts.lock().unwrap() > 0);
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(*attempts.lock().unwrap(), 1, "the same kind: kept");
        reg.take_cameras_from(&FakeRegistry::default().with_mf(&[0]));
        wait_until(|| *attempts.lock().unwrap() >= 2);
        screen.stop();
        assert!(closed.load(Ordering::SeqCst));
    }

    // The Windows 11 camera has the size its reader picked, UnityCapture none
    #[test]
    fn only_the_windows_11_camera_has_a_locked_size_on_windows() {
        let reader = || MfMemory::new(Some(crate::mf::tests::reading(8, 4))).opener()();
        assert_eq!(locked_size_on(&FakeRegistry::uc(&[(0, "Telescope")]), 0, reader), None);
        let reg = FakeRegistry::default().with_mf(&[0]);
        assert_eq!(locked_size_on(&reg, 0, reader), Some((8, 4)));
        assert_eq!(locked_size_on(&reg, 0, || None), None);
    }

    // Removing extra cameras: with vcam.device_released() around install_camera
    #[test]
    fn removing_extra_cameras_keeps_them_let_go_until_the_install_is_done() {
        let resumed = Arc::new(AtomicBool::new(false));
        let r = resumed.clone();
        let result = install_for(SetupAction::RemoveSlots, move || Released::new(move || r.store(true, Ordering::SeqCst)), |devices, reset| {
            assert_eq!((devices, reset), (1, true));
            assert!(!resumed.load(Ordering::SeqCst), "the held cameras came back before the installer ran");
            (true, "done".into())
        });
        assert!(result.ok && resumed.load(Ordering::SeqCst));
    }

    #[test]
    fn slots_are_labelled_the_way_apps_list_them() {
        let cams = VirtualCameras::default();
        assert_eq!(cams.max_slots(), 4);
        #[cfg(target_os = "linux")]
        assert_eq!((cams.slot_label(0), cams.slot_label(1)), ("Telescope".to_string(), "Telescope #2".to_string()));
        assert!(cams.slot_ready(0));
    }
}
