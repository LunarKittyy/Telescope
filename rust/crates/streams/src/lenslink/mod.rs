pub mod discovery;
mod feed;
mod h264;
mod protocol;

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use telescope_core::i18n::{n_, tr};
use telescope_core::media::{Codec, OpenStop, VideoFeed};
use telescope_core::source::{ControlClient, StreamSource};
use telescope_core::{Host, Plugin, PluginInfo};

pub const PORT: u16 = 9979;
pub const PLUGIN_NAME: &str = "lenslink";
const SOURCE_ID: &str = "lenslink:camera";

/// Where the phone is: at an address, or wherever it announces itself on the network at each connection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    Address(SocketAddr),
    Discover,
}

/// How long a connection looks for an announcement, and how long it waits for more phones after the first.
const FIND_TIME: Duration = Duration::from_secs(5);
const FIND_MORE_TIME: Duration = Duration::from_millis(500);

pub struct LensLinkPlugin {
    target: Target,
}

impl LensLinkPlugin {
    pub fn new(target: Target) -> Self {
        Self { target }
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
        host.add_stream_source(Arc::new(LensLinkSource::with_target(self.target)));
    }

    fn shutdown(&mut self, host: &mut dyn Host) {
        host.remove_stream_source(SOURCE_ID);
    }
}

struct LensLinkSource {
    target: Target,
    /// The phone the last open went to.
    address: Mutex<Option<SocketAddr>>,
    /// Why the last open failed, when the phone itself has to change something.
    problem: Mutex<String>,
}

impl LensLinkSource {
    #[cfg(test)]
    fn new(address: SocketAddr) -> Self {
        Self::with_target(Target::Address(address))
    }

    fn with_target(target: Target) -> Self {
        let address = match target {
            Target::Address(address) => Some(address),
            Target::Discover => None,
        };
        Self { target, address: Mutex::new(address), problem: Mutex::new(String::new()) }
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
        let opened = self.resolve(open).and_then(|address| feed::LensLinkFeed::open(address, open));
        let problem = match &opened {
            Err(error) if error.ends_with(protocol::UNSUPPORTED) => tr("The phone needs to send H.264 in standard colour. Turn off HEVC, HDR and Log in LensLink."),
            _ => String::new(),
        };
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

#[cfg(test)]
mod fake_phone_tests;
#[cfg(test)]
mod tests;
