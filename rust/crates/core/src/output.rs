//! Virtual cameras: v4l2loopback slots on Linux, the Windows 11 camera's shared memory and UnityCapture. The outputs crate implements these.

use crate::frame::{Frame, PixelFormat};
use crate::start::Look;
use serde::{Deserialize, Serialize};

/// How many virtual cameras streams can go to at once.
pub const MAX_SLOTS: u32 = 4;

/// How many cameras can stream at once. Those past the virtual cameras go out in the joined picture or through a plugin that sends streams on.
pub const MAX_STREAMS: u32 = 9;

/// Whether a stream's slot is no virtual camera. Each such stream has a number of its own.
pub fn goes_nowhere(slot: u32) -> bool {
    slot >= MAX_SLOTS
}

/// One virtual camera that's set up. Slot 0 is the one apps list as Telescope.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Slot {
    pub slot: u32,
    /// As apps list it ("Telescope", "Telescope #2").
    pub name: String,
    /// Where it lives (/dev/video0, Global\TelescopeCamera0).
    pub device: String,
}

/// An open virtual camera taking frames of one size.
pub trait VideoOutput: Send {
    /// The frame has to be the size it was opened at, in a format from formats().
    fn send(&mut self, frame: &Frame) -> Result<(), String>;
    /// `send` for the first frame after the steps that hide things ran on the last one: a camera that drops frames to keep to its reader's rate (the Windows 11 camera) writes it anyway, or the reader would go on showing the clear picture until the next frame.
    fn send_now(&mut self, frame: &Frame) -> Result<(), String> {
        self.send(frame)
    }
    /// Goes with the next frame sent, which an output writes inside `Leave::let_out` once it is converted, on whatever thread that is: a slow one mustn't let a clear picture out after hiding stopped waiting for it.
    fn goes_with(&mut self, _leave: crate::media::Leave) {}
    fn size(&self) -> (u32, u32);
    /// The size to fit frames to now, when an app reading the camera has taken another one than it was opened at.
    fn fit_size(&mut self) -> Option<(u32, u32)> {
        None
    }
    fn device(&self) -> String;
    /// Whether an app is reading it right now, when that can be told (camera_watched).
    fn watched(&self) -> Option<bool> {
        None
    }
    /// Its slot now goes to another kind of camera (one installed or updated while it was open), so whoever holds it
    /// should open it again (vcam.camera_changed).
    fn outdated(&self) -> bool {
        false
    }
}

/// The start animation opening onto a stream's first pictures, on a camera whose wait screen drew it until then.
pub trait Opening: Send {
    /// `frame` as it is seen now, None once nothing covers it any more. Only for a frame that may be seen.
    fn over(&mut self, frame: &Frame) -> Option<Frame>;
}

/// A job holding a virtual camera from a thread of its own (vcam._Held): start and stop from any thread. It lets go
/// while a Released is alive and takes the camera back after, if it's still wanted.
pub trait Held: Send + Sync {
    fn start(&self);
    fn stop(&self);
    fn running(&self) -> bool;
    /// For a camera's watch (Outputs::watch_slot): whether its "nobody reads" can be trusted right now, as watch_reliable says for the main camera's.
    fn certain(&self) -> bool {
        false
    }
}

/// Which wait screen a camera shows.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Shown {
    /// The person's own picture or animation, which goes before one of ours.
    pub image: Option<String>,
    /// One of ours by its id (start::wait::SCREENS), None for the logo and name.
    pub screen: Option<String>,
    /// Someone's line on one of ours, "" for none.
    pub words: String,
}

impl Shown {
    /// The one of ours that is drawn, None for a picture and for the logo and name.
    pub fn drawn(&self) -> Option<&'static crate::start::wait::Screen> {
        self.screen.as_deref().filter(|_| self.image.is_none()).and_then(crate::start::wait::screen)
    }
}

/// What the virtual camera shows while nothing streams to it (vcam.WaitScreen).
pub trait WaitScreen: Held {
    /// Hold the camera at width x height showing this, flipped left to right if mirror. Asked for the same again it does nothing.
    fn show(&self, width: u32, height: u32, what: &Shown, mirror: bool);
    /// An app reads the camera: send often enough to look alive.
    fn set_watched(&self, watched: bool);
    /// A stream is about to open the camera. One that draws that stream's start holds it until then or until the start comes to nothing; stop() lets it go in any case.
    fn make_way(&self) {
        self.stop();
    }
}

/// While alive, everything holding the virtual cameras while idle has let go (vcam.device_released), so a driver can
/// be reloaded. Dropping it gives them back.
pub struct Released(Option<Box<dyn FnOnce() + Send>>);

impl Released {
    pub fn new(resume: impl FnOnce() + Send + 'static) -> Released {
        Released(Some(Box::new(resume)))
    }
    /// Nothing to give back.
    pub fn none() -> Released {
        Released(None)
    }
}

impl Drop for Released {
    fn drop(&mut self) {
        if let Some(resume) = self.0.take() {
            resume();
        }
    }
}

/// What a root operation for the cameras came to (platform.linux.PrivResult, or Windows' install).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetupResult {
    pub ok: bool,
    /// Shown as it is (already translated), "" when there's nothing to say.
    pub message: String,
    /// The line to run in a terminal instead, when no password prompt could be shown or the USB rule couldn't be written.
    pub command: Option<String>,
}

/// Root operations on the virtual cameras: one password prompt (or Windows' admin prompt) each. Blocking: run them
/// off the UI thread.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "do")]
pub enum SetupAction {
    /// Linux: load v4l2loopback with Telescope's settings, with persist at every boot too and with extras the extra cameras too.
    Load { persist: bool, extras: bool },
    /// Linux: unload and load it again.
    Reload,
    /// Linux: unload it.
    Unload,
    /// Linux: write or remove the files that load it at boot.
    Persist { on: bool },
    /// Set up the extra cameras that aren't ready yet (Linux adds them to the running module, Windows installs the
    /// camera with every slot).
    AddSlots,
    /// Take the extra cameras away again (Linux; Windows reinstalls with one camera).
    RemoveSlots,
    /// Windows: install the camera (the Windows 11 one where it can, else UnityCapture) with devices cameras; reset
    /// goes back to fewer.
    Install { devices: u32, reset: bool },
    /// Linux: write or remove the rule that lets Telescope open a phone in USB accessory mode, and nothing else.
    UsbRule { on: bool },
    /// Linux: unload the cameras, remove their boot files and the USB rule, whichever of them are there, behind one prompt.
    RemoveAll,
}

/// SetupResult::message when the person said no at the password prompt. Compared, never shown, so it stays as it is.
pub const SETUP_CANCELLED: &str = "Cancelled.";
/// Slot 0's node, as the Linux setup makes it.
pub const V4L2_PHONE_DEV: &str = "/dev/video11";

/// How far the virtual camera is set up on this computer, for the setup checks.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetupStatus {
    /// Linux: the v4l2loopback package is there (loaded or not).
    pub installed: bool,
    /// Linux: the module is loaded; Windows: a camera is registered.
    pub loaded: bool,
    /// Slot 0's camera exists, so a stream can go to it.
    pub ready: bool,
    /// Linux: the module is loaded without that camera and it can't be now, since the driver has to load again for it and an app uses a camera.
    #[serde(default)]
    pub taken: bool,
    /// Linux: there's a camera at the node Telescope sets up for OBS.
    #[serde(default)]
    pub obs_node: bool,
    /// Linux: Telescope's boot-time files exist.
    pub persisted: bool,
    /// Linux: the udev rule that lets Telescope use the USB cable without adb is in place. Separate from the cameras.
    #[serde(default)]
    pub usb_rule: bool,
    /// Windows: a newer Windows 11 camera is ready to replace the installed one.
    pub outdated: bool,
    /// Windows: the camera apps see is the Windows 11 one.
    pub windows_camera: bool,
    /// Windows: the name UnityCapture is registered under ("" when it isn't).
    #[serde(default)]
    pub registered_name: String,
    /// Windows: UnityCapture is registered from the app's own folder, which an older Telescope did.
    #[serde(default)]
    pub in_app_folder: bool,
    /// Windows: browsers can't tell the extra UnityCapture cameras from the main one, as an older Telescope set them up.
    #[serde(default)]
    pub paths_shared: bool,
    /// Windows: the Windows 11 camera could be installed here.
    #[serde(default)]
    pub installable: bool,
    /// Windows: UnityCapture's DLLs are downloaded already.
    #[serde(default)]
    pub driver_files: bool,
    /// Linux: why Secure Boot won't load the module ("" when it will, "unsigned", "not_enrolled" or "pending" a restart).
    #[serde(default)]
    pub secure_boot: String,
    /// Linux: the command that enrols the module's signing key with Secure Boot ("" when there's none to give).
    #[serde(default)]
    pub enrol_command: String,
    /// Linux: the command that installs the module on this distro ("" where the docs don't cover it).
    #[serde(default)]
    pub install_command: String,
}

pub trait Outputs: Send + Sync {
    /// The virtual cameras that are set up now.
    fn slots(&self) -> Vec<Slot>;
    /// The formats send() takes, preferred first.
    fn formats(&self) -> Vec<PixelFormat>;
    fn open(&self, slot: u32, width: u32, height: u32, fps: u32) -> Result<Box<dyn VideoOutput>, String>;
    /// Whether this system has virtual cameras at all. Where it doesn't, streams only show in the preview and nothing is set up.
    fn available(&self) -> bool {
        true
    }
    /// How many cameras streams can go to at once (vcam.MAX_SLOTS).
    fn max_slots(&self) -> u32 {
        4
    }
    /// What apps list slot's camera as, set up or not (vcam.slot_label).
    fn slot_label(&self, slot: u32) -> String {
        if slot == 0 { "Telescope".into() } else { format!("Telescope #{}", slot + 1) }
    }
    /// Whether slot's camera is set up to stream to; the first one always is (vcam.slot_ready).
    fn slot_ready(&self, slot: u32) -> bool {
        slot == 0 || self.slots().iter().any(|s| s.slot == slot)
    }
    /// The size slot's camera is stuck at while an app still reads it, which whoever opens it next has to use
    /// (vcam.locked_size).
    fn locked_size(&self, _slot: u32) -> Option<(u32, u32)> {
        None
    }
    /// Reports whether an app reads the main camera, on a thread of its own, only when that changes
    /// (vcam.CameraWatch). Start it to begin.
    fn watch(&self, _on_change: Box<dyn Fn(bool) + Send + Sync>) -> Option<Box<dyn Held>> {
        None
    }
    /// watch for slot's camera: the extra cameras' wait screens move (an animation) only while an app reads their camera. None when this system can't tell for that slot.
    fn watch_slot(&self, slot: u32, on_change: Box<dyn Fn(bool) + Send + Sync>) -> Option<Box<dyn Held>> {
        if slot == 0 { self.watch(on_change) } else { None }
    }
    /// Whether the watch can tell for sure that nobody reads the camera (v4l2loopback usage events, the Windows 11 camera's heartbeat), so
    /// that "not watched" is safe to act on. False for the /proc fallback, UnityCapture and anything unknown.
    fn watch_reliable(&self) -> bool {
        false
    }
    /// The wait screen for slot's camera (vcam.WaitScreen). Not running until shown.
    fn wait_screen(&self, _slot: u32) -> Option<Box<dyn WaitScreen>> {
        None
    }
    /// How far a start someone asked for has come (telescope_core::start's steps), for apps reading slot's camera to see: 1 begins it with that look (None: nothing is shown), 0 says it came to nothing.
    fn start_step(&self, _slot: u32, _look: Option<&'static Look>, _step: usize) {}
    /// Asked once slot's camera is open for a stream: what that start opens with, if one is under way.
    fn opening(&self, _slot: u32) -> Option<Box<dyn Opening>> {
        None
    }
    /// A plain black picture held on the main camera, for when the Wait screen plugin is off: None where apps can open the camera without anything writing to it.
    fn blank_screen(&self) -> Option<Box<dyn WaitScreen>> {
        None
    }
    /// Everything holding the cameras while idle lets go until the Released is dropped (vcam.device_released).
    fn release_devices(&self) -> Released {
        Released::none()
    }
    /// How far the camera is set up. Can be slow (it may run lsmod or read the registry): not on the UI thread.
    fn setup_status(&self) -> SetupStatus {
        SetupStatus { ready: !self.slots().is_empty(), ..SetupStatus::default() }
    }
    /// Runs a root operation behind one password or admin prompt. Blocking.
    fn set_up(&self, _action: SetupAction, _progress: &dyn Fn(&str)) -> SetupResult {
        SetupResult { ok: false, message: "Not in this build yet".into(), command: None }
    }
}
