mod feed;
mod h264;
mod protocol;

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use telescope_core::i18n::{n_, tr};
use telescope_core::media::{Codec, OpenStop, VideoFeed};
use telescope_core::source::{ControlClient, StreamSource};
use telescope_core::{Host, Plugin, PluginInfo};

pub const PORT: u16 = 9979;
pub const PLUGIN_NAME: &str = "lenslink";
const SOURCE_ID: &str = "lenslink:camera";

pub struct LensLinkPlugin {
    address: SocketAddr,
}

impl LensLinkPlugin {
    pub fn new(address: SocketAddr) -> Self {
        Self { address }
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
        host.add_stream_source(Arc::new(LensLinkSource::new(self.address)));
    }

    fn shutdown(&mut self, host: &mut dyn Host) {
        host.remove_stream_source(SOURCE_ID);
    }
}

struct LensLinkSource {
    address: SocketAddr,
    /// Why the last open failed, when the phone itself has to change something.
    problem: Mutex<String>,
}

impl LensLinkSource {
    fn new(address: SocketAddr) -> Self {
        Self { address, problem: Mutex::new(String::new()) }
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
        format!("lenslink://{}", self.address)
    }

    fn prepare(&self, _interactive: bool) -> bool {
        true
    }

    fn open_feed(&self) -> Result<(Codec, Box<dyn VideoFeed>), String> {
        self.open_feed_stoppable(&OpenStop::default())
    }

    fn open_feed_stoppable(&self, open: &OpenStop) -> Result<(Codec, Box<dyn VideoFeed>), String> {
        let opened = feed::LensLinkFeed::open(self.address, open);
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
mod tests;
