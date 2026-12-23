//! What the Microphone plugin needs from this computer: whether the
//! virtual mic can exist here, setting it up and removing it, and the output the worker writes to.

use telescope_core::i18n::Fields;
use crate::virtual_mic;
use crate::worker::{Asking, OpenSink};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use telescope_core::audio::{MicDevice, MicDevices};
use telescope_core::i18n::tr;

/// A problem's action that runs the backend's install() instead of opening a link.
pub const INSTALL: &str = "install";

/// (text, (button label, url or INSTALL)) when this computer can't have the mic.
pub type Problem = (String, Option<(String, String)>);

pub trait MicBackend: Send + Sync {
    /// What apps list the mic as.
    fn pick_name(&self) -> String;
    fn problem(&self) -> Option<Problem>;
    /// Sets the virtual mic up; "" when ready, else why not. Blocking.
    fn prepare(&self) -> String;
    fn open_sink(&self) -> OpenSink;
    /// Blocking.
    fn teardown(&self);
    /// Fetches what's missing and opens its setup; "" once it's open. Blocking.
    fn install(&self) -> String {
        String::new()
    }
    /// Telescope is closing: a setup still being fetched is dropped and isn't opened any more.
    fn closing(&self) {}
}

/// devices: what adds microphones to PipeWire, None where there's no such thing.
pub fn default_backend(devices: Option<Arc<dyn MicDevices>>) -> Arc<dyn MicBackend> {
    if cfg!(windows) { Arc::new(WindowsMic::default()) } else { Arc::new(LinuxMic { devices, ..LinuxMic::default() }) }
}

type RunFn = Arc<dyn Fn(&[String]) -> (bool, String) + Send + Sync>;

pub struct LinuxMic {
    modules: Arc<Mutex<Vec<u32>>>,
    run: RunFn,
    /// The pipe's path when it isn't the usual one (tests).
    fifo: Option<std::path::PathBuf>,
    devices: Option<Arc<dyn MicDevices>>,
    /// The microphone in PipeWire, in place of the pipe source.
    device: Arc<Mutex<Added>>,
}

impl Default for LinuxMic {
    fn default() -> Self {
        LinuxMic::with(Arc::new(virtual_mic::run), None)
    }
}

impl LinuxMic {
    pub fn with(run: RunFn, fifo: Option<std::path::PathBuf>) -> LinuxMic {
        LinuxMic { modules: Arc::default(), run, fifo, devices: None, device: Arc::default() }
    }

    pub fn with_devices(mut self, devices: Arc<dyn MicDevices>) -> LinuxMic {
        self.devices = Some(devices);
        self
    }
}

/// A microphone that's gone this soon, before anything recorded from it, was never any good: a restarted PipeWire leaves one that worked.
const GONE_SOON: Duration = Duration::from_secs(10);
/// After this many of those in a row the pipe source takes over until the microphone is switched off and on.
const GONE_SOON_MOST: u32 = 2;

/// The microphone added to PipeWire.
#[derive(Default)]
struct Added {
    device: Option<(Arc<dyn MicDevice>, Instant)>,
    gone_soon: u32,
}

/// A microphone right in PipeWire, when that's what plays this computer's sound: one that's still there, or a new one.
fn ensure_device(added: &Mutex<Added>, devices: Option<&dyn MicDevices>, run: &RunFn) -> Option<Arc<dyn MicDevice>> {
    let mut added = added.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((there, _)) = added.device.as_ref().filter(|(d, _)| d.alive()) {
        return Some(there.clone());
    }
    if let Some((gone, since)) = added.device.take() {
        added.gone_soon = if gone.used() || since.elapsed() >= GONE_SOON { 0 } else { added.gone_soon + 1 };
        if added.gone_soon == GONE_SOON_MOST {
            log::warn!("PipeWire keeps letting go of the microphone; using its pipe source, which is later");
        }
    }
    if added.gone_soon >= GONE_SOON_MOST {
        return None;
    }
    let devices = devices?;
    if !virtual_mic::on_pipewire(&**run) {
        return None;
    }
    virtual_mic::remove_stale_source(&**run);
    match devices.add(virtual_mic::source(), virtual_mic::source_name()) {
        Ok(new) => {
            added.device = Some((new.clone(), Instant::now()));
            return Some(new);
        }
        Err(e) => log::warn!("No microphone right in PipeWire ({e}); using its pipe source, which is later"),
    }
    None
}

/// The source exists: the modules set up earlier are still loaded, else it's set up again (a restarted sound server
/// takes them with it). "" when ready, else why not.
fn ensure_source(modules: &Mutex<Vec<u32>>, run: &RunFn, fifo: &Option<std::path::PathBuf>) -> String {
    let mut modules = modules.lock().unwrap_or_else(|e| e.into_inner());
    if !modules.is_empty() && virtual_mic::modules_loaded(&modules, &**run) {
        return String::new();
    }
    let (ids, err) = virtual_mic::linux_setup(&**run, fifo.clone());
    // A failed setup (pactl list down) found nothing to unload: keep the ids we know so mic-off still unloads them
    if err.is_empty() || !ids.is_empty() {
        *modules = ids;
    }
    err
}

impl MicBackend for LinuxMic {
    fn pick_name(&self) -> String {
        virtual_mic::source_name().into()
    }

    fn problem(&self) -> Option<Problem> {
        let missing = virtual_mic::linux_tools_missing(&virtual_mic::which);
        if missing.is_empty() {
            return None;
        }
        // LINUX_TOOLS is one tool, so the list never needs an "and"
        Some((tr("{tools} required. It's in pulseaudio-utils, which works on PipeWire too.").field("tools", missing.join(", ")), None))
    }

    fn prepare(&self) -> String {
        if ensure_device(&self.device, self.devices.as_deref(), &self.run).is_some() {
            return String::new();
        }
        ensure_source(&self.modules, &self.run, &self.fifo)
    }

    fn open_sink(&self) -> OpenSink {
        #[cfg(unix)]
        {
            let (modules, run, fifo) = (self.modules.clone(), self.run.clone(), self.fifo.clone());
            let (device, devices) = (self.device.clone(), self.devices.clone());
            Arc::new(move || {
                if let Some(device) = ensure_device(&device, devices.as_deref(), &run) {
                    return Ok(Box::new(Asking(device)) as Box<dyn crate::worker::MicSink>);
                }
                let path = fifo.clone().map(Ok).unwrap_or_else(virtual_mic::fifo_path).map_err(|e| e.to_string())?;
                let open = || crate::sink::FifoSink::open(&path).map(|s| Box::new(s) as Box<dyn crate::worker::MicSink>);
                if let Ok(sink) = open() {
                    return Ok(sink);
                }
                // The reader is gone: if the sound server restarted, its source went with it
                let err = ensure_source(&modules, &run, &fifo);
                if !err.is_empty() {
                    return Err(err);
                }
                open().map_err(|e| e.to_string())
            })
        }
        #[cfg(not(unix))]
        {
            Arc::new(|| Err("no pipe source here".to_string()))
        }
    }

    fn teardown(&self) {
        *self.device.lock().unwrap_or_else(|e| e.into_inner()) = Added::default();
        let ids = std::mem::take(&mut *self.modules.lock().unwrap_or_else(|e| e.into_inner()));
        virtual_mic::linux_teardown(&ids, &*self.run);
    }
}

pub type Devices = Box<dyn Fn() -> Vec<(String, u32)> + Send + Sync>;
pub type Installer = Box<dyn Fn() -> Result<std::path::PathBuf, String> + Send + Sync>;
pub type Opener = Box<dyn Fn(&std::path::Path) -> String + Send + Sync>;

pub struct WindowsMic {
    /// The setup was opened once: closed without installing, it can be opened again.
    pub setup_opened: AtomicBool,
    closing: Arc<AtomicBool>,
    /// Every output device with its channels.
    devices: Devices,
    download: Installer,
    run_setup: Opener,
}

impl Default for WindowsMic {
    fn default() -> Self {
        WindowsMic::fetching(std::env::temp_dir(), Arc::new(crate::vb_cable::web))
    }
}

#[cfg(windows)]
fn system_devices() -> Vec<(String, u32)> {
    crate::sink::output_devices()
}

#[cfg(not(windows))]
fn system_devices() -> Vec<(String, u32)> {
    Vec::new()
}

impl WindowsMic {
    /// One that fetches VB-Cable's setup into a folder in temp, and stops when Telescope closes.
    pub fn fetching(temp: std::path::PathBuf, fetch: crate::vb_cable::Fetch) -> WindowsMic {
        let closing = Arc::new(AtomicBool::new(false));
        let stop = closing.clone();
        let mic = WindowsMic::new(
            Box::new(system_devices),
            Box::new(move || crate::vb_cable::download_vb_cable(None, &temp, fetch.clone(), &Default::default(), &stop)),
            Box::new(|setup| crate::vb_cable::run_vb_cable_setup(setup, &crate::vb_cable::start_as_admin, &Default::default())),
        );
        WindowsMic { closing, ..mic }
    }

    pub fn new(devices: Devices, download: Installer, run_setup: Opener) -> WindowsMic {
        WindowsMic { setup_opened: AtomicBool::new(false), closing: Arc::default(), devices, download, run_setup }
    }
}

impl MicBackend for WindowsMic {
    fn pick_name(&self) -> String {
        virtual_mic::VB_CABLE_RECORD.into()
    }

    fn problem(&self) -> Option<Problem> {
        if virtual_mic::find_vb_cable(&(self.devices)()).is_some() {
            return None;
        }
        if self.setup_opened.load(Ordering::SeqCst) {
            return Some((tr("Restart the computer once VB-Cable's setup has finished, then switch this off and on."),
                         Some((tr("Open setup again"), INSTALL.into()))));
        }
        Some((tr("VB-Audio Virtual Cable required. It's a free virtual audio cable by VB-Audio."), Some((tr("Install VB-Cable"), INSTALL.into()))))
    }

    fn install(&self) -> String {
        let err = match (self.download)() {
            _ if self.closing.load(Ordering::SeqCst) => return String::new(),
            Ok(setup) => (self.run_setup)(&setup),
            Err(e) => e,
        };
        self.setup_opened.store(err.is_empty(), Ordering::SeqCst);
        err
    }

    fn closing(&self) {
        self.closing.store(true, Ordering::SeqCst);
    }

    fn prepare(&self) -> String {
        String::new()
    }

    fn open_sink(&self) -> OpenSink {
        #[cfg(windows)]
        {
            // Each try looks VB-Cable up again by name, so a shifted device list can't land on the speakers
            Arc::new(|| crate::sink::CableMic::open().map(|mic| Box::new(Asking(Arc::new(mic))) as Box<dyn crate::worker::MicSink>))
        }
        #[cfg(not(windows))]
        {
            Arc::new(|| Err("VB-Cable is only on Windows".to_string()))
        }
    }

    fn teardown(&self) {}
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::OpenOptionsExt;

    /// A sound server that keeps its loaded modules and makes the FIFO a pipe-source would read.
    struct Server {
        loaded: Mutex<Vec<u32>>,
        next: Mutex<u32>,
        loads: Mutex<u32>,
        fifo: std::path::PathBuf,
        reader: Mutex<Option<std::fs::File>>,
        /// `pactl list` fails while set.
        list_down: std::sync::atomic::AtomicBool,
        /// What `pactl info` calls the server.
        name: Mutex<&'static str>,
    }

    /// PipeWire handing out microphones that stay until `gone`.
    #[derive(Default)]
    struct PipeWire {
        added: Mutex<Vec<Arc<Device>>>,
        refuses: AtomicBool,
        /// Takes microphones and lets go of them right away.
        drops: AtomicBool,
    }

    #[derive(Default)]
    struct Device {
        gone: AtomicBool,
        used: AtomicBool,
    }

    impl MicDevice for Device {
        fn fill_from(&self, _fill: Option<telescope_core::audio::FillMic>) {}
        fn alive(&self) -> bool {
            !self.gone.load(Ordering::SeqCst)
        }
        fn used(&self) -> bool {
            self.used.load(Ordering::SeqCst)
        }
    }

    impl MicDevices for PipeWire {
        fn add(&self, name: &str, label: &str) -> Result<Arc<dyn MicDevice>, String> {
            assert_eq!((name, label), (virtual_mic::source(), virtual_mic::source_name()));
            if self.refuses.load(Ordering::SeqCst) {
                return Err("no".into());
            }
            let device = Arc::new(Device { gone: AtomicBool::new(self.drops.load(Ordering::SeqCst)), ..Device::default() });
            self.added.lock().unwrap().push(device.clone());
            Ok(device)
        }
    }

    impl Server {
        fn new(name: &str) -> Arc<Server> {
            let dir = std::env::temp_dir().join(format!("telescope-backend-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Arc::new(Server { loaded: Mutex::default(), next: Mutex::new(40), loads: Mutex::default(), fifo: dir.join("mic.fifo"), reader: Mutex::default(), list_down: Default::default(), name: Mutex::new("pulseaudio") })
        }

        fn run(&self, cmd: &[String]) -> (bool, String) {
            match cmd[1].as_str() {
                "info" => (true, format!("Server String: x\nServer Name: {}\n", self.name.lock().unwrap())),
                "list" if self.list_down.load(std::sync::atomic::Ordering::SeqCst) => (false, String::new()),
                "list" => (true, self.loaded.lock().unwrap().iter()
                    .map(|id| format!("{id}\tmodule-pipe-source\tsource_name=telescope_mic file=x")).collect::<Vec<_>>().join("\n")),
                "load-module" => {
                    let id = {
                        let mut next = self.next.lock().unwrap();
                        *next += 1;
                        *next
                    };
                    self.loaded.lock().unwrap().push(id);
                    *self.loads.lock().unwrap() += 1;
                    let c = std::ffi::CString::new(self.fifo.as_os_str().as_bytes()).unwrap();
                    // Fails when the last load's pipe is still there, which the open below then takes
                    // SAFETY: a valid C string
                    unsafe { libc::mkfifo(c.as_ptr(), 0o600) };
                    let reader = std::fs::OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK).open(&self.fifo).unwrap();
                    *self.reader.lock().unwrap() = Some(reader);
                    (true, id.to_string())
                }
                _ => (true, String::new()),
            }
        }

        /// The sound server restarting: everything it loaded is gone, and so is the pipe's reader.
        fn restart(&self) {
            self.loaded.lock().unwrap().clear();
            self.reader.lock().unwrap().take();
            let _ = std::fs::remove_file(&self.fifo);
        }

        fn mic(self: &Arc<Self>) -> LinuxMic {
            let s = self.clone();
            LinuxMic::with(Arc::new(move |c| s.run(c)), Some(self.fifo.clone()))
        }
    }

    #[test]
    fn prepare_sets_up_again_after_the_sound_server_restarted() {
        let server = Server::new("prepare");
        let mic = server.mic();
        assert_eq!(mic.prepare(), "");
        assert_eq!(mic.prepare(), "");
        assert_eq!(*server.loads.lock().unwrap(), 1); // still loaded: nothing to redo
        server.restart();
        assert_eq!(mic.prepare(), "");
        assert_eq!(*server.loads.lock().unwrap(), 2);
        assert_eq!(*server.loaded.lock().unwrap(), vec![42]);
    }

    #[test]
    fn the_output_sets_the_source_up_again_when_its_pipe_is_gone() {
        let server = Server::new("sink");
        let mic = server.mic();
        let open = mic.open_sink();
        assert_eq!(mic.prepare(), "");
        assert!(open().is_ok());
        server.restart();
        assert!(open().is_ok());
        assert_eq!(*server.loads.lock().unwrap(), 2);
    }

    #[test]
    fn on_pipewire_the_microphone_is_right_in_it_and_comes_back_after_a_restart() {
        let (server, pipewire) = (Server::new("device"), Arc::new(PipeWire::default()));
        *server.name.lock().unwrap() = "PulseAudio (on PipeWire 1.4.7)";
        let mic = server.mic().with_devices(pipewire.clone());
        let open = mic.open_sink();
        assert_eq!(mic.prepare(), "");
        assert!(open().unwrap().device().is_some());
        assert_eq!(pipewire.added.lock().unwrap().len(), 1, "the one that's there is used again");
        pipewire.added.lock().unwrap()[0].gone.store(true, Ordering::SeqCst);
        assert!(open().unwrap().device().is_some());
        assert_eq!(pipewire.added.lock().unwrap().len(), 2);
        assert_eq!(*server.loads.lock().unwrap(), 0, "no pipe source next to it");
        mic.teardown();
        assert_eq!(Arc::strong_count(&pipewire.added.lock().unwrap()[1]), 1, "mic off takes it away");
    }

    #[test]
    fn a_pipewire_that_keeps_dropping_the_microphone_gets_the_pipe_source_until_it_is_switched_off_and_on() {
        let (server, pipewire) = (Server::new("drops"), Arc::new(PipeWire::default()));
        *server.name.lock().unwrap() = "PulseAudio (on PipeWire 1.4.7)";
        pipewire.drops.store(true, Ordering::SeqCst);
        let mic = server.mic().with_devices(pipewire.clone());
        let open = mic.open_sink();
        let quick: Vec<bool> = (0..6).map(|_| open().unwrap().device().is_some()).collect();
        assert_eq!(quick, [true, true, false, false, false, false]);
        mic.teardown();
        pipewire.drops.store(false, Ordering::SeqCst);
        assert!(open().unwrap().device().is_some());
    }

    #[test]
    fn pipewire_restarting_again_and_again_still_gets_the_quick_microphone() {
        let (server, pipewire) = (Server::new("restarts"), Arc::new(PipeWire::default()));
        *server.name.lock().unwrap() = "PulseAudio (on PipeWire 1.4.7)";
        let mic = server.mic().with_devices(pipewire.clone());
        let open = mic.open_sink();
        for _ in 0..6 {
            assert!(open().unwrap().device().is_some());
            let device = pipewire.added.lock().unwrap().last().unwrap().clone();
            device.used.store(true, Ordering::SeqCst); // an app recorded from it, even if only for a moment
            device.gone.store(true, Ordering::SeqCst);
        }
    }

    #[test]
    fn pulseaudio_and_a_pipewire_that_refuses_get_the_pipe_source() {
        let (server, pipewire) = (Server::new("nodevice"), Arc::new(PipeWire::default()));
        let mic = server.mic().with_devices(pipewire.clone());
        assert_eq!(mic.prepare(), "");
        assert!(mic.open_sink()().unwrap().device().is_none());
        assert!(pipewire.added.lock().unwrap().is_empty());
        *server.name.lock().unwrap() = "PulseAudio (on PipeWire 1.4.7)";
        pipewire.refuses.store(true, Ordering::SeqCst);
        assert!(mic.open_sink()().unwrap().device().is_none());
        assert_eq!(*server.loads.lock().unwrap(), 1);
    }

    #[test]
    fn a_failed_listing_keeps_the_known_modules_so_mic_off_unloads_them() {
        let server = Server::new("listdown");
        let mic = server.mic();
        assert_eq!(mic.prepare(), "");
        server.list_down.store(true, std::sync::atomic::Ordering::SeqCst);
        assert_ne!(mic.prepare(), "");
        assert_eq!(*mic.modules.lock().unwrap(), vec![41]);
    }
}
