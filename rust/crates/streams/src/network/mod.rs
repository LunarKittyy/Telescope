//! One stream source for the standard protocols other camera apps and IP cameras speak: RTSP (Telescope pulls from the phone
//! or camera), SRT and RTMP (the app sends to Telescope, which listens only while this source is in use). FFmpeg does the
//! reading (telescope-media) and this side holds what people type, the texts and the status.

mod address;

pub use address::{parse_port, parse_rtsp};

use std::sync::{Arc, Mutex};
use telescope_core::i18n::{n_, tr, Fields};
use telescope_core::media::{Codec, Media, NetworkError, NetworkNotes, NetworkStream, OpenStop, VideoFeed};
use telescope_core::source::{ControlClient, StreamSource};
use telescope_core::{Host, Plugin, PluginInfo};

pub const PLUGIN_NAME: &str = "network-stream";
const SOURCE_ID: &str = "network:stream";

pub struct NetworkStreamPlugin {
    media: Arc<dyn Media>,
    stream: NetworkStream,
}

impl NetworkStreamPlugin {
    pub fn new(media: Arc<dyn Media>, stream: NetworkStream) -> Self {
        Self { media, stream }
    }
}

impl Plugin for NetworkStreamPlugin {
    fn info(&self) -> PluginInfo {
        PluginInfo {
            name: PLUGIN_NAME.into(),
            title: n_("Network stream").into(),
            about: n_("Take H.264 video from an app or camera over RTSP, SRT or RTMP.").into(),
            when_off: n_("Network stream is removed from the source picker.").into(),
            category: "streaming".into(),
            icon: "video".into(),
            lab: true,
            ..PluginInfo::default()
        }
    }

    fn setup(&mut self, host: &mut dyn Host) {
        host.add_stream_source(Arc::new(NetworkSource::new(self.media.clone(), self.stream.clone())));
    }

    fn shutdown(&mut self, host: &mut dyn Host) {
        host.remove_stream_source(SOURCE_ID);
    }
}

struct NetworkSource {
    media: Arc<dyn Media>,
    stream: NetworkStream,
    /// Why the last open failed, when the sender itself has to change something.
    problem: Mutex<String>,
    /// A picture the stream refused for its size, at the open or later while it ran.
    notes: NetworkNotes,
}

impl NetworkSource {
    fn new(media: Arc<dyn Media>, stream: NetworkStream) -> Self {
        Self { media, stream, problem: Mutex::new(String::new()), notes: NetworkNotes::default() }
    }

    /// What to tell the person once an open has failed and Telescope waits to try again.
    fn not_started(&self) -> String {
        match &self.stream {
            NetworkStream::Rtsp { .. } => tr("Can't reach the camera. Check that the app is still streaming."),
            _ => tr("Couldn't start reading the app's stream. Check its settings."),
        }
    }

    fn waiting_for(&self) -> String {
        match &self.stream {
            NetworkStream::Rtsp { .. } => tr("Connecting to the camera"),
            NetworkStream::SrtListen { port } => tr("Waiting for the app to send SRT to port {port}").field("port", port),
            NetworkStream::RtmpListen { port } => tr("Waiting for the app to send RTMP to port {port}").field("port", port),
        }
    }
}

impl StreamSource for NetworkSource {
    fn id(&self) -> String {
        SOURCE_ID.into()
    }

    fn name(&self) -> String {
        tr("Network stream")
    }

    fn url(&self) -> String {
        address::shown(&self.stream)
    }

    fn prepare(&self, _interactive: bool) -> bool {
        true
    }

    fn open_feed(&self) -> Result<(Codec, Box<dyn VideoFeed>), String> {
        self.open_feed_stoppable(&OpenStop::default())
    }

    fn open_feed_stoppable(&self, open: &OpenStop) -> Result<(Codec, Box<dyn VideoFeed>), String> {
        open.report_waiting(&self.waiting_for());
        let opened = self.media.open_network_stream(&self.stream, open, &self.notes);
        let problem = match &opened {
            Err(NetworkError::Unsupported(codec)) => tr("Telescope reads H.264 here, 8-bit. The app is sending {codec}. Switch it to H.264 in its settings.").field("codec", codec),
            Err(NetworkError::Failed(_)) => self.not_started(),
            _ => String::new(),
        };
        *self.problem.lock().unwrap_or_else(|e| e.into_inner()) = problem;
        match opened {
            Ok(feed) => Ok((Codec::H264, feed)),
            Err(NetworkError::Stopped) => Err("Network stream: stopped".into()),
            Err(NetworkError::Unsupported(codec)) => Err(format!("Network stream: unsupported video ({codec})")),
            Err(NetworkError::Failed(why)) => Err(format!("Network stream: {why}")),
        }
    }

    fn control_client(&self) -> Option<Box<dyn ControlClient>> {
        None
    }

    fn fps(&self) -> u32 {
        30
    }

    fn waiting_text(&self) -> String {
        if let Some((width, height)) = self.notes.refused_size() {
            return tr("The app is sending a picture of {width} by {height}, which is larger than Telescope takes. Lower the resolution in its settings.").field("width", width).field("height", height);
        }
        self.problem.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn lost_hint(&self) -> String {
        match &self.stream {
            NetworkStream::Rtsp { .. } => tr("Check that the app or camera is still streaming and on the same network"),
            _ => tr("Start streaming from the app"),
        }
    }
}

#[cfg(test)]
mod tests;
