use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};
use telescope_core::frame::Frame;
use telescope_core::media::{DecodeOptions, Decoder, FeedEnd, FeedStopper, Packet, Scaler};

struct NoScaler;

impl Scaler for NoScaler {
    fn rgb(&mut self, _frame: &Frame, _w: u32, _h: u32) -> Vec<u8> {
        Vec::new()
    }
}

struct NoStop;

impl FeedStopper for NoStop {
    fn stop(&self) {}
}

struct EmptyFeed;

impl VideoFeed for EmptyFeed {
    fn read(&mut self) -> Result<Packet, FeedEnd> {
        Err(FeedEnd::Closed)
    }
    fn stopper(&self) -> Box<dyn FeedStopper> {
        Box::new(NoStop)
    }
}

/// Answers each open with the next scripted result and counts them.
pub(super) struct Scripted {
    answers: Mutex<Vec<Result<(), NetworkError>>>,
    opens: AtomicUsize,
    last: Mutex<Option<NetworkStream>>,
    /// An FFmpeg built without SRT.
    no_srt: bool,
}

impl Scripted {
    pub(super) fn new(answers: Vec<Result<(), NetworkError>>) -> Arc<Self> {
        Arc::new(Self { answers: Mutex::new(answers), opens: AtomicUsize::new(0), last: Mutex::new(None), no_srt: false })
    }

    pub(super) fn without_srt() -> Arc<Self> {
        let mut media = Self::new(vec![]);
        Arc::get_mut(&mut media).unwrap().no_srt = true;
        media
    }
}

impl Media for Scripted {
    fn decoder(&self, _codec: Codec, _options: &DecodeOptions) -> Result<Box<dyn Decoder>, String> {
        Err("no".into())
    }
    fn scaler(&self) -> Box<dyn Scaler> {
        Box::new(NoScaler)
    }
    fn reads_srt(&self) -> bool {
        !self.no_srt
    }
    fn open_network_stream(&self, stream: &NetworkStream, _open: &OpenStop, _notes: &NetworkNotes) -> Result<(Codec, Box<dyn VideoFeed>), NetworkError> {
        self.opens.fetch_add(1, Ordering::SeqCst);
        *self.last.lock().unwrap() = Some(stream.clone());
        self.answers.lock().unwrap().remove(0).map(|()| (Codec::H265, Box::new(EmptyFeed) as Box<dyn VideoFeed>))
    }
}

fn source(media: &Arc<Scripted>, stream: NetworkStream) -> NetworkSource {
    NetworkSource::new(media.clone(), stream)
}

#[test]
fn nothing_is_opened_until_a_feed_is_asked_for() {
    let media = Scripted::new(vec![]);
    let source = source(&media, NetworkStream::SrtListen { port: 9000 });
    assert!(source.prepare(false));
    assert_eq!(media.opens.load(Ordering::SeqCst), 0);
}

#[test]
fn a_listening_source_says_what_port_it_waits_on() {
    for (stream, text) in [
        (NetworkStream::SrtListen { port: 9000 }, "Waiting for the app to send SRT to port 9000"),
        (NetworkStream::RtmpListen { port: 1935 }, "Waiting for the app to send RTMP to port 1935"),
        (NetworkStream::Rtsp { url: "rtsp://10.0.0.2/live".into() }, "Connecting to the camera"),
    ] {
        let media = Scripted::new(vec![Ok(())]);
        let said = Arc::new(Mutex::new(Vec::new()));
        let log = said.clone();
        let open = OpenStop::with_waiting(move |text| log.lock().unwrap().push(text.to_string()));
        let (codec, _) = source(&media, stream.clone()).open_feed_stoppable(&open).ok().unwrap();
        assert_eq!(codec, Codec::H265);
        assert_eq!(*said.lock().unwrap(), [text]);
        assert_eq!(media.last.lock().unwrap().as_ref(), Some(&stream));
    }
}

#[test]
fn a_codec_telescope_cant_read_is_said_so_on_the_card_until_one_opens() {
    let media = Scripted::new(vec![Err(NetworkError::Unsupported("av1".into())), Ok(())]);
    let source = source(&media, NetworkStream::RtmpListen { port: 1935 });
    assert_eq!(source.waiting_text(), "");
    assert!(source.open_feed().err().unwrap().contains("av1"));
    assert!(source.waiting_text().contains("AV1") && source.waiting_text().contains("H.264"), "{}", source.waiting_text());
    assert!(matches!(source.open_feed(), Ok((Codec::H265, _))));
    assert_eq!(source.waiting_text(), "");
}

#[test]
fn a_stream_with_only_sound_is_said_so_on_the_card() {
    let source = source(&Scripted::new(vec![Err(NetworkError::NoVideo)]), NetworkStream::RtmpListen { port: 1935 });
    assert!(source.open_feed().is_err());
    assert_eq!(source.waiting_text(), "That stream has no video.");
}

#[test]
fn failures_and_stops_come_back_as_errors_the_worker_can_retry() {
    let media = Scripted::new(vec![Err(NetworkError::Failed("connection refused".into())), Err(NetworkError::Stopped)]);
    let source = source(&media, NetworkStream::Rtsp { url: "rtsp://10.0.0.2/live".into() });
    assert_eq!(source.open_feed().err().unwrap(), "Network stream: connection refused");
    assert!(source.waiting_text().contains("still streaming"), "a camera that can't be reached says what to check: {}", source.waiting_text());
    assert_eq!(source.open_feed().err().unwrap(), "Network stream: stopped");
    assert_eq!(source.waiting_text(), "");
}

#[test]
fn what_others_see_has_no_password_and_there_are_no_camera_controls() {
    let media = Scripted::new(vec![]);
    let source = source(&media, NetworkStream::Rtsp { url: "rtsp://admin:hunter2@10.0.0.2:8554/live?token=abc".into() });
    assert_eq!(source.url(), "rtsp://10.0.0.2:8554/live");
    assert_eq!(source.id(), "network:stream");
    assert!(source.control_client().is_none());
    assert!(source.lost_hint().contains("still streaming"));
    let listening = self::source(&media, NetworkStream::SrtListen { port: 1 });
    assert_eq!(listening.lost_hint(), "Start streaming from the app");
}

#[test]
fn a_picture_that_grew_too_large_is_said_so_on_the_card_until_it_is_cleared() {
    let source = source(&Scripted::new(vec![]), NetworkStream::SrtListen { port: 9000 });
    source.notes.too_large(8192, 4320);
    let text = source.waiting_text();
    assert!(text.contains("8192") && text.contains("4320") && text.contains("resolution"), "{text}");
    source.notes.clear();
    assert_eq!(source.waiting_text(), "");
}

#[test]
fn a_camera_that_turned_down_the_login_says_so_and_names_the_fix() {
    let media = Scripted::new(vec![Err(NetworkError::WrongLogin)]);
    let source = source(&media, NetworkStream::Rtsp { url: "rtsp://admin:nope@10.0.0.2/live".into() });
    assert!(source.open_feed().err().unwrap().contains("refused the user name or password"));
    assert_eq!(source.waiting_text(), "The camera turned down the user name or password. Check them in the stream address.");
}

#[test]
fn a_port_another_program_uses_says_which_port_and_what_to_do() {
    for (stream, port) in [(NetworkStream::RtmpListen { port: 1935 }, 1935), (NetworkStream::SrtListen { port: 9000 }, 9000)] {
        let source = source(&Scripted::new(vec![Err(NetworkError::PortInUse(port))]), stream);
        assert!(source.open_feed().err().unwrap().contains(&port.to_string()));
        assert_eq!(source.waiting_text(), format!("Port {port} is already used by another program. Close it or pick another port."));
    }
}

#[test]
fn an_srt_stream_says_when_this_computer_cant_receive_it_and_waits_for_nobody() {
    let media = Scripted::without_srt();
    let source = source(&media, NetworkStream::SrtListen { port: 9000 });
    assert!(source.open_feed().err().unwrap().contains("no SRT"));
    assert_eq!(source.waiting_text(), "This computer's version of Telescope can't receive SRT. Add an RTMP stream instead.");
    assert_eq!(media.opens.load(Ordering::SeqCst), 0);
}

#[test]
fn a_source_starts_at_30_fps_and_keeps_the_rate_its_feed_found() {
    struct Rated(telescope_core::frame_rate::SharedRate);
    struct Nothing;
    impl FeedStopper for Nothing {
        fn stop(&self) {}
    }
    impl VideoFeed for Rated {
        fn read(&mut self) -> Result<Packet, FeedEnd> {
            Err(FeedEnd::Closed)
        }
        fn stopper(&self) -> Box<dyn FeedStopper> {
            Box::new(Nothing)
        }
        fn frame_rate(&self) -> Option<telescope_core::frame_rate::SharedRate> {
            Some(self.0.clone())
        }
    }
    let source = source(&Scripted::new(vec![]), NetworkStream::SrtListen { port: 9000 });
    assert_eq!(source.fps(), 30);
    let cell = telescope_core::frame_rate::SharedRate::default();
    source.rate.remember(&Rated(cell.clone()));
    assert_eq!(source.fps(), 30, "nothing found yet");
    cell.store(25, Ordering::Relaxed);
    assert_eq!(source.fps(), 25);
}
