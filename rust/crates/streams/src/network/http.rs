//! Opening an http(s) address: what the server sends is told from its first bytes, since the address and the Content-Type are often wrong.
//! JPEGs (a multipart/x-mixed-replace stream, or one per request, which is polled) are read here. A playlist goes to `hls` and
//! everything else to FFmpeg. Reconnecting with a growing pause is the stream worker's job when a feed ends.

use super::client::{Body, Client, HttpError};
use super::hls;
use super::multipart::{boundary_of, Multipart, PartError, MAX_PART};
use super::playlist::Playlist;
use std::io::Read;
use std::time::{Duration, Instant};
use telescope_core::frame_rate::{FrameRate, SharedRate};
use telescope_core::media::{ByteStream, Container, FeedEnd, FeedStopper, Pace, Packet, Piece, StreamBytes, VideoFeed};
use url::Url;

/// A snapshot address is asked again this often (5 pictures a second).
const SNAPSHOT_EVERY: Duration = Duration::from_millis(200);
/// Failed snapshot requests in a row that end the feed.
const SNAPSHOT_FAILS: u32 = 3;
/// Parts in a row that aren't JPEG before the stream counts as not MJPEG at all.
const MAX_NOT_JPEG: u32 = 20;
/// The most one picture may take to arrive.
const PICTURE_TIME: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 20 });
/// The most looked at to tell what an answer is: a few packets of MPEG-TS, or the top of a web page.
const HEAD: usize = 1024;

/// What an address turned out to hold.
pub enum Opened {
    Pictures(Box<dyn VideoFeed>),
    /// One picture per request, asked for again and again.
    Still(Box<dyn VideoFeed>),
    Video(ByteStream),
}

/// What an answer's first bytes are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Jpeg,
    /// A multipart stream whose Content-Type doesn't say so.
    Multipart,
    Playlist,
    Video(Container),
    Unread(&'static str),
    WebPage,
    Unknown,
}

fn is_ts(head: &[u8]) -> bool {
    // It may start in the middle of a packet
    (0..188).any(|at| [0, 188, 376].iter().all(|packet| head.get(at + packet) == Some(&0x47)))
}

fn kind_of(head: &[u8]) -> Kind {
    let text = head.trim_ascii_start();
    let is_tag = |name: &[u8]| text.get(..name.len()).is_some_and(|start| start.eq_ignore_ascii_case(name));
    let contains = |what: &[u8]| head.windows(what.len()).any(|w| w == what);
    if is_jpeg(head) {
        return Kind::Jpeg;
    }
    if Playlist::starts(head) {
        return Kind::Playlist;
    }
    if head.starts_with(b"FLV\x01") {
        return Kind::Video(Container::Flv);
    }
    if matches!(head.get(4..8), Some(b"ftyp" | b"styp" | b"moov" | b"moof" | b"sidx" | b"mdat" | b"free" | b"skip" | b"emsg" | b"prft")) {
        return Kind::Video(Container::Mp4);
    }
    if head.starts_with(&[0x1a, 0x45, 0xdf, 0xa3]) {
        return Kind::Video(Container::Matroska);
    }
    if let Some(nal) = head.strip_prefix(&[0, 0, 0, 1]).or_else(|| head.strip_prefix(&[0, 0, 1])) {
        // The first unit's header: parameter sets, a delimiter, extra information or a keyframe in H.264, VPS, SPS, PPS or a delimiter in H.265
        return match nal.first() {
            Some(0x40 | 0x42 | 0x44 | 0x46) => Kind::Video(Container::H265),
            Some(header) if matches!(header & 0x9f, 5..=9) => Kind::Video(Container::H264),
            _ => Kind::Unknown,
        };
    }
    if is_ts(head) {
        return Kind::Video(Container::MpegTs);
    }
    if text.starts_with(b"--") && contains(b"\n") {
        return Kind::Multipart;
    }
    if contains(b"<MPD") {
        return Kind::Unread("DASH");
    }
    if is_tag(b"<!doctype html") || is_tag(b"<html") || is_tag(b"<head") {
        return Kind::WebPage;
    }
    Kind::Unknown
}

/// The start of an answer, as much as it takes to know what it is, and that.
fn look(body: &mut impl Read) -> Result<(Vec<u8>, Kind), HttpError> {
    let mut head = Vec::new();
    loop {
        let mut chunk = [0; HEAD];
        let got = body.read(&mut chunk[..HEAD - head.len()]).map_err(|e| HttpError::Unreachable(e.to_string()))?;
        head.extend_from_slice(&chunk[..got]);
        let kind = kind_of(&head);
        if kind != Kind::Unknown || got == 0 || head.len() == HEAD {
            return Ok((head, kind));
        }
    }
}

/// A Content-Type as the log and the card may show it: its type alone, short and plain.
fn shown_type(content_type: &str) -> String {
    content_type.split(';').next().unwrap_or("").trim().chars().filter(|c| c.is_ascii_graphic()).take(40).collect()
}

/// Opens an address and tells what to read it with. `wanted` is the size the picture is for.
pub fn open(client: &Client, url: &Url, wanted: (u32, u32)) -> Result<Opened, HttpError> {
    let mut answer = client.get(url, None)?;
    answer.body.by = Some(Instant::now() + PICTURE_TIME);
    let multipart = boundary_of(&answer.content_type);
    // Those are read as they come, and the first part may take a while
    let (head, kind) = if multipart.is_ok() { (Vec::new(), Kind::Multipart) } else { look(&mut answer.body).map_err(|e| client.failed(e))? };
    answer.body.put_back(head);
    let stop = std::sync::Arc::new(client.stopper());
    match kind {
        Kind::Multipart => {
            let parts = Multipart::new(answer.body, multipart.unwrap_or(None));
            Ok(Opened::Pictures(Box::new(StreamFeed { parts, client: client.clone(), not_jpeg: 0, rate: FrameRate::default() })))
        }
        Kind::Jpeg => {
            let first = read_picture(answer.body).map_err(|e| client.failed(e))?;
            let mut rate = FrameRate::default();
            // Asked at this rate, so the stream needn't wait to measure it
            rate.stated(1.0 / SNAPSHOT_EVERY.as_secs_f64());
            Ok(Opened::Still(Box::new(SnapshotFeed { client: client.clone(), url: url.clone(), first: Some(first), last: Instant::now(), fails: 0, rate })))
        }
        Kind::Playlist => {
            let pace = Pace::default();
            let (video, sound) = hls::open(client, answer, wanted, &pace).map_err(|e| client.failed(e))?;
            Ok(Opened::Video(ByteStream { video: Box::new(video), sound: sound.map(|s| Box::new(s) as Box<dyn StreamBytes>), pace: Some(pace), stop }))
        }
        Kind::Video(_) if answer.is_file => Err(client.failed(HttpError::Recording)),
        Kind::Video(container) => {
            answer.body.by = None;
            Ok(Opened::Video(ByteStream { video: Box::new(Direct { body: answer.body, piece: Some(Piece { container, round: 0 }), _client: client.clone() }), sound: None, pace: None, stop }))
        }
        Kind::Unread(what) => Err(client.failed(HttpError::Unread(what))),
        Kind::WebPage => Err(client.failed(HttpError::WebPage)),
        // A board's page often comes packed, which hides its first tag
        Kind::Unknown if shown_type(&answer.content_type).eq_ignore_ascii_case("text/html") => Err(client.failed(HttpError::WebPage)),
        Kind::Unknown => Err(client.failed(HttpError::NotVideo(shown_type(&answer.content_type)))),
    }
}

/// A stream that is one long answer.
struct Direct {
    body: Body,
    piece: Option<Piece>,
    /// Keeps a camera's controls connected while its video is read.
    _client: Client,
}

impl Read for Direct {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.body.read(buf)
    }
}

impl StreamBytes for Direct {
    fn next_piece(&mut self) -> Option<Piece> {
        self.piece.take()
    }
}

fn is_jpeg(data: &[u8]) -> bool {
    data.starts_with(&[0xff, 0xd8])
}

fn packet(data: Vec<u8>) -> Packet {
    Packet { data, time_ns: telescope_core::time::monotonic_ns() }
}

/// One whole JPEG off a snapshot answer, refused past the size cap.
fn read_picture(body: impl Read) -> Result<Vec<u8>, HttpError> {
    let mut data = Vec::new();
    body.take(MAX_PART as u64 + 1).read_to_end(&mut data).map_err(|e| HttpError::Unreachable(e.to_string()))?;
    if data.len() > MAX_PART {
        return Err(HttpError::Unreachable("a picture is larger than Telescope takes".into()));
    }
    if !is_jpeg(&data) {
        return Err(HttpError::NotVideo("image/jpeg".into()));
    }
    Ok(data)
}

struct StreamFeed {
    parts: Multipart<Body>,
    client: Client,
    /// Parts in a row that didn't start like a JPEG.
    not_jpeg: u32,
    /// The camera states no rate, so it's what the pictures' times show.
    rate: FrameRate,
}

impl VideoFeed for StreamFeed {
    fn read(&mut self) -> Result<Packet, FeedEnd> {
        loop {
            let ended = |client: &Client, otherwise: FeedEnd| if client.stopped() { FeedEnd::Stopped } else { otherwise };
            self.parts.source_mut().by = Some(Instant::now() + PICTURE_TIME);
            match self.parts.next_part() {
                Ok(Some(part)) if is_jpeg(&part) => {
                    self.not_jpeg = 0;
                    let packet = packet(part);
                    self.rate.frame(packet.time_ns);
                    return Ok(packet);
                }
                Ok(Some(_)) => {
                    self.not_jpeg += 1;
                    if self.not_jpeg >= MAX_NOT_JPEG {
                        return Err(FeedEnd::Error("the stream's parts aren't JPEG".into()));
                    }
                }
                Ok(None) => return Err(ended(&self.client, FeedEnd::Closed)),
                Err(PartError::Io(e)) => return Err(ended(&self.client, FeedEnd::Error(e.to_string()))),
                Err(PartError::Bad(why)) => return Err(ended(&self.client, FeedEnd::Error(why.into()))),
            }
            if self.client.stopped() {
                return Err(FeedEnd::Stopped);
            }
        }
    }

    fn stopper(&self) -> Box<dyn FeedStopper> {
        Box::new(self.client.stopper())
    }

    fn frame_rate(&self) -> Option<SharedRate> {
        Some(self.rate.shared())
    }

    // Every JPEG stands alone
    fn is_keyframe(&self, _data: &[u8]) -> bool {
        true
    }
}

/// A snapshot address polled for a picture at a time.
struct SnapshotFeed {
    client: Client,
    url: Url,
    /// The picture the first answer already held.
    first: Option<Vec<u8>>,
    last: Instant,
    fails: u32,
    rate: FrameRate,
}

impl SnapshotFeed {
    fn fetch(&self) -> Result<Vec<u8>, HttpError> {
        let mut answer = self.client.get(&self.url, None)?;
        answer.body.by = Some(Instant::now() + PICTURE_TIME);
        read_picture(answer.body)
    }
}

impl VideoFeed for SnapshotFeed {
    fn read(&mut self) -> Result<Packet, FeedEnd> {
        if let Some(first) = self.first.take() {
            return Ok(packet(first));
        }
        loop {
            self.client.wait(SNAPSHOT_EVERY.saturating_sub(self.last.elapsed())).map_err(|_| FeedEnd::Stopped)?;
            self.last = Instant::now();
            match self.fetch() {
                Ok(data) => {
                    self.fails = 0;
                    let packet = packet(data);
                    self.rate.frame(packet.time_ns);
                    return Ok(packet);
                }
                Err(_) if self.client.stopped() => return Err(FeedEnd::Stopped),
                Err(e) => {
                    self.fails += 1;
                    if self.fails >= SNAPSHOT_FAILS {
                        return Err(FeedEnd::Error(e.to_string()));
                    }
                }
            }
        }
    }

    fn stopper(&self) -> Box<dyn FeedStopper> {
        Box::new(self.client.stopper())
    }

    fn frame_rate(&self) -> Option<SharedRate> {
        Some(self.rate.shared())
    }

    fn is_keyframe(&self, _data: &[u8]) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ts(from: usize) -> Vec<u8> {
        let mut data = [&[0x47u8][..], &[0; 187]].concat().repeat(5);
        data.drain(..from);
        data
    }

    #[test]
    fn an_answer_is_known_by_its_first_bytes() {
        for (head, want) in [
            (&[0xff, 0xd8, 0xff][..], Kind::Jpeg), (b"\r\n--frame\r\nContent-Type: image/jpeg", Kind::Multipart), (b"\xef\xbb\xbf#EXTM3U\n", Kind::Playlist), (b"#EXTM3U8", Kind::Playlist),
            (&ts(0), Kind::Video(Container::MpegTs)), (&ts(100), Kind::Video(Container::MpegTs)), (b"FLV\x01\x05", Kind::Video(Container::Flv)),
            (b"\0\0\0\x1cftypiso5", Kind::Video(Container::Mp4)), (&[0, 0, 0, 1, 0x67, 0x42], Kind::Video(Container::H264)), (&[0, 0, 1, 0x09, 0xf0], Kind::Video(Container::H264)),
            (&[0, 0, 0, 1, 0x40, 1], Kind::Video(Container::H265)), (&[0x1a, 0x45, 0xdf, 0xa3, 1], Kind::Video(Container::Matroska)), (b"<?xml version=\"1.0\"?>\n<MPD type=\"dynamic\">", Kind::Unread("DASH")),
            (b"\n<!DOCTYPE html><html>", Kind::WebPage), (b"RIFF", Kind::Unknown), (b"", Kind::Unknown), (&[0x47; 100], Kind::Unknown),
        ] {
            assert_eq!(kind_of(head), want, "{:?}", &head[..head.len().min(12)]);
        }
    }
}
