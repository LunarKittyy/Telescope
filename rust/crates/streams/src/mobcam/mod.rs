//! Moblin's Mobcam stream as a source. The phone listens on a port, on its loopback address only, so it is reached over
//! the cable through usbmuxd. There's no usbmuxd client here yet: the address is where a forward to that port listens.

mod avcc;
mod feed;
mod protocol;

use crate::socket::DeadlineSocket;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use telescope_core::i18n::{n_, tr};
use telescope_core::media::{Codec, OpenStop, VideoFeed};
use telescope_core::source::{ControlClient, StreamSource};
use telescope_core::{Host, Plugin, PluginInfo};

/// Moblin's default; it listens on whichever port its `mobcam://localhost:PORT` stream URL names.
pub const PORT: u16 = 7790;
pub const PLUGIN_NAME: &str = "mobcam";
const SOURCE_ID: &str = "mobcam:camera";
const CONNECT_TIME: Duration = Duration::from_secs(3);

pub struct MobcamPlugin {
    address: SocketAddr,
}

impl MobcamPlugin {
    pub fn new(address: SocketAddr) -> Self {
        Self { address }
    }
}

impl Plugin for MobcamPlugin {
    fn info(&self) -> PluginInfo {
        PluginInfo {
            name: PLUGIN_NAME.into(),
            title: n_("Moblin Mobcam").into(),
            about: n_("Stream from the Moblin app on an iPhone.").into(),
            when_off: n_("Moblin Mobcam is removed from the device picker.").into(),
            category: "streaming".into(),
            icon: "video".into(),
            lab: true,
            ..PluginInfo::default()
        }
    }

    fn setup(&mut self, host: &mut dyn Host) {
        host.add_stream_source(Arc::new(MobcamSource::new(self.address)));
    }

    fn shutdown(&mut self, host: &mut dyn Host) {
        host.remove_stream_source(SOURCE_ID);
    }
}

struct MobcamSource {
    address: SocketAddr,
    /// Why the last open failed, when the phone itself has to change something.
    problem: Mutex<String>,
}

impl MobcamSource {
    fn new(address: SocketAddr) -> Self {
        Self { address, problem: Mutex::new(String::new()) }
    }

    /// A connection to the phone's port. A cable transport goes here; the feed only needs the connected socket.
    fn connect(&self, open: &OpenStop) -> Result<DeadlineSocket, String> {
        DeadlineSocket::connect(self.address, Instant::now() + CONNECT_TIME, open)
            .map_err(|error| if open.stopped() { "Mobcam: stopped".into() } else { format!("Mobcam: TCP connect failed: {error}") })
    }
}

impl StreamSource for MobcamSource {
    fn id(&self) -> String {
        SOURCE_ID.into()
    }

    fn name(&self) -> String {
        tr("Moblin Mobcam")
    }

    fn url(&self) -> String {
        format!("mobcam://{}", self.address)
    }

    fn prepare(&self, _interactive: bool) -> bool {
        true
    }

    fn open_feed(&self) -> Result<(Codec, Box<dyn VideoFeed>), String> {
        self.open_feed_stoppable(&OpenStop::default())
    }

    fn open_feed_stoppable(&self, open: &OpenStop) -> Result<(Codec, Box<dyn VideoFeed>), String> {
        let opened = self.connect(open).and_then(|socket| feed::MobcamFeed::open(socket, open));
        let problem = match &opened {
            Err(error) if error.ends_with(feed::UNSUPPORTED) => tr("The phone needs to send H.264. Set the codec to H.264 in Moblin."),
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
        tr("Go live in Moblin with the Mobcam stream")
    }
}

#[cfg(test)]
mod fake_phone;
#[cfg(test)]
mod tests;
