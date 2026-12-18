pub mod discovery;
mod feed;
mod h264;
mod mic;
mod protocol;

use crate::socket::DeadlineSocket;
use crate::usbmux;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use telescope_core::audio::SourceAudio;
use telescope_core::i18n::{n_, tr};
use telescope_core::media::{Codec, OpenStop, VideoFeed};
use telescope_core::source::{ControlClient, StreamSource};
use telescope_core::{Host, Plugin, PluginInfo};

pub const PORT: u16 = 9979;
pub const PLUGIN_NAME: &str = "lenslink";
const SOURCE_ID: &str = "lenslink:camera";

/// Where the phone is: at an address, wherever it announces itself on the network at each connection, or on the end of a USB cable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    Address(SocketAddr),
    Discover,
    Usb,
}

/// How long a connection looks for an announcement, and how long it waits for more phones after the first.
const FIND_TIME: Duration = Duration::from_secs(5);
const FIND_MORE_TIME: Duration = Duration::from_millis(500);
const CONNECT_TIME: Duration = Duration::from_secs(3);

pub struct LensLinkPlugin {
    target: Target,
    mic: Arc<mic::Mic>,
}

impl LensLinkPlugin {
    pub fn new(target: Target) -> Self {
        Self { target, mic: Arc::new(mic::Mic::new(target == Target::Usb)) }
    }

    /// The phone's mic, for the Microphone plugin.
    pub fn mics(&self) -> Arc<dyn SourceAudio> {
        Arc::new(mic::Mics(self.mic.clone()))
    }
}

impl Plugin for LensLinkPlugin {
    fn info(&self) -> PluginInfo {
        PluginInfo {
            name: PLUGIN_NAME.into(),
            title: n_("LensLink Camera").into(),
            about: n_("Stream from the LensLink camera on your phone.").into(),
            when_off: n_("LensLink Camera is removed from the device picker.").into(),
            category: "streaming".into(),
            icon: "video".into(),
            lab: true,
            ..PluginInfo::default()
        }
    }

    fn setup(&mut self, host: &mut dyn Host) {
        host.add_stream_source(Arc::new(LensLinkSource::with_target(self.target, self.mic.clone())));
    }

    fn shutdown(&mut self, host: &mut dyn Host) {
        host.remove_stream_source(SOURCE_ID);
    }
}

struct LensLinkSource {
    target: Target,
    mic: Arc<mic::Mic>,
    /// What reaches the phone over its cable.
    usb: usbmux::Daemon,
    /// The phone the last open went to over the network.
    address: Mutex<Option<SocketAddr>>,
    /// Why the last open failed, when the phone itself has to change something.
    problem: Mutex<String>,
}

impl LensLinkSource {
    #[cfg(test)]
    fn new(address: SocketAddr) -> Self {
        Self::with_target(Target::Address(address), Arc::new(mic::Mic::new(false)))
    }

    #[cfg(test)]
    fn over_usb(daemon: usbmux::Daemon) -> Self {
        Self { usb: daemon, ..Self::with_target(Target::Usb, Arc::new(mic::Mic::new(true))) }
    }

    fn with_target(target: Target, mic: Arc<mic::Mic>) -> Self {
        let address = match target {
            Target::Address(address) => Some(address),
            Target::Discover | Target::Usb => None,
        };
        Self { target, mic, usb: usbmux::Daemon::system(), address: Mutex::new(address), problem: Mutex::new(String::new()) }
    }

    /// A connection to the phone's port, over its cable or the network. A cable that doesn't get through sets `problem`.
    fn connect(&self, open: &OpenStop, problem: &mut String) -> Result<DeadlineSocket, String> {
        let failed = |reason: String| if open.stopped() { "LensLink: stopped".into() } else { format!("LensLink: {reason}") };
        if self.target == Target::Usb {
            return usbmux::connect(&self.usb, PORT, Instant::now() + CONNECT_TIME, open).map_err(|error| {
                *problem = usb_problem(&error);
                failed(error.to_string())
            });
        }
        let address = self.resolve(open)?;
        DeadlineSocket::connect(address, Instant::now() + CONNECT_TIME, open).map_err(|error| failed(format!("TCP connect failed: {error}")))
    }

    /// The phone to connect to, looked for on the network when the target says so.
    fn resolve(&self, open: &OpenStop) -> Result<SocketAddr, String> {
        if let Target::Address(address) = self.target {
            return Ok(address);
        }
        let found = discovery::find(open, FIND_TIME, FIND_MORE_TIME);
        let events = telescope_core::diagnostics::events();
        for phone in &found {
            events.add("INFO", &format!("LensLink: found {} at {}", phone.name, phone.address));
        }
        let Some(first) = found.first() else {
            return Err(if open.stopped() { "LensLink: stopped" } else { "LensLink: no phone found on the network" }.into());
        };
        let address = SocketAddr::new(first.address.into(), PORT);
        *self.address.lock().unwrap_or_else(|e| e.into_inner()) = Some(address);
        Ok(address)
    }
}

impl StreamSource for LensLinkSource {
    fn id(&self) -> String {
        SOURCE_ID.into()
    }

    fn name(&self) -> String {
        tr("LensLink Camera")
    }

    fn url(&self) -> String {
        match *self.address.lock().unwrap_or_else(|e| e.into_inner()) {
            Some(address) => format!("lenslink://{address}"),
            None if self.target == Target::Usb => "lenslink://usb".into(),
            None => "lenslink://auto".into(),
        }
    }

    fn prepare(&self, _interactive: bool) -> bool {
        true
    }

    fn open_feed(&self) -> Result<(Codec, Box<dyn VideoFeed>), String> {
        self.open_feed_stoppable(&OpenStop::default())
    }

    fn open_feed_stoppable(&self, open: &OpenStop) -> Result<(Codec, Box<dyn VideoFeed>), String> {
        let mut problem = String::new();
        let opened = self.connect(open, &mut problem).and_then(|socket| feed::LensLinkFeed::open(socket, open, &self.mic));
        if matches!(&opened, Err(error) if error.ends_with(protocol::UNSUPPORTED)) {
            problem = tr("The phone needs to send H.264 in standard colour. Turn off HEVC, HDR and Log in LensLink.");
        }
        *self.problem.lock().unwrap_or_else(|e| e.into_inner()) = problem;
        Ok((Codec::H264, Box::new(opened?)))
    }

    fn control_client(&self) -> Option<Box<dyn ControlClient>> {
        None
    }

    fn fps(&self) -> u32 {
        30
    }

    fn waiting_text(&self) -> String {
        self.problem.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn lost_hint(&self) -> String {
        tr("Start the camera in LensLink")
    }
}

/// What to do when the cable doesn't get through.
fn usb_problem(error: &usbmux::Error) -> String {
    match error {
        // Linux only starts usbmuxd while an iPhone is plugged in, so a missing daemon may just be a missing cable
        usbmux::Error::Daemon(_) if cfg!(windows) => tr("Plug in the iPhone. If it already is, check that iTunes or the Apple Devices app is installed."),
        usbmux::Error::Daemon(_) => tr("Plug in the iPhone. If it already is, check that usbmuxd is installed."),
        usbmux::Error::NoDevice => tr("Plug in the iPhone with a USB cable. Unlock it and tap Trust."),
        usbmux::Error::Refused => tr("Open LensLink on the iPhone."),
        usbmux::Error::Failed(_) => String::new(),
    }
}

#[cfg(test)]
mod fake_phone_tests;
#[cfg(test)]
mod tests;
