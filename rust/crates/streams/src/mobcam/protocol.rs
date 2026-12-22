//! Mobcam v1 framing, from Moblin's docs/mobcam-protocol.md: a type byte, a big-endian payload length, the payload.
//! What the document leaves out was checked against Moblin's sender (8f51698df).

use crate::socket::DeadlineSocket;
use std::time::{Duration, Instant};
use telescope_core::h264::Standard;
use telescope_core::json;
use telescope_core::names::clean_name;

const HEADER_LEN: usize = 5;
// Moblin's own receiver takes up to 100 MiB; a picture is far smaller, and these bound what we allocate.
const MAX_PAYLOAD: usize = 16 * 1024 * 1024;
const MAX_SETUP: usize = 64 * 1024;
const MESSAGE_TIME: Duration = Duration::from_secs(3);

const HELLO: u8 = 1;
const DEVICE_HELLO: u8 = 2;
const VIDEO_CONFIG: u8 = 3;
const VIDEO_FRAME: u8 = 4;
const VERSION: u8 = 1;

/// The one message the computer sends, which the phone expects within five seconds.
pub(super) const CLIENT_HELLO: [u8; 6] = [HELLO, 0, 0, 0, 1, VERSION];

pub(super) enum Message {
    /// The app's version, for the log. Its JSON has the phone's name too, which stays out.
    Hello(String),
    /// `standard` is None for a codec Telescope doesn't know; `record` is the avcC or hvcC box's contents.
    Config { standard: Option<Standard>, width: u16, height: u16, record: Vec<u8> },
    /// `captured_ns` is on the phone's clock.
    Video { data: Vec<u8>, keyframe: bool, captured_ns: u64, arrived_ns: u64 },
    /// Audio, and types this version doesn't list.
    Skipped,
}

pub(super) fn receive(socket: &mut DeadlineSocket, progress: Option<(Instant, &str)>) -> Result<Message, String> {
    let (header, mut body) = socket.message::<HEADER_LEN>(progress, MESSAGE_TIME)?;
    let kind = header[0];
    let length = u32::from_be_bytes([header[1], header[2], header[3], header[4]]) as usize;
    let limit = if matches!(kind, DEVICE_HELLO | VIDEO_CONFIG) { MAX_SETUP } else { MAX_PAYLOAD };
    if length > limit {
        return Err(format!("message of type {kind} is too long ({length} bytes)"));
    }
    match kind {
        DEVICE_HELLO | VIDEO_CONFIG => {
            let payload = body.take(length)?;
            if kind == DEVICE_HELLO { device_hello(&payload) } else { video_config(&payload) }
        }
        VIDEO_FRAME => {
            let (mut time, mut flags) = ([0; 8], [0]);
            let Some(picture) = length.checked_sub(time.len() + flags.len()).filter(|&left| left > 0) else {
                return Err("video frame has no picture".into());
            };
            body.read(&mut time)?;
            body.read(&mut flags)?;
            let data = body.take(picture)?;
            // Microseconds, from the camera's capture time
            let captured_ns = u64::from_be_bytes(time).saturating_mul(1000);
            Ok(Message::Video { data, keyframe: flags[0] & 1 != 0, captured_ns, arrived_ns: telescope_core::time::monotonic_ns() })
        }
        _ => {
            body.skip(length)?;
            Ok(Message::Skipped)
        }
    }
}

/// The rest of a payload after a `u32` length, which has to fill it exactly.
fn counted(data: &[u8]) -> Option<&[u8]> {
    let (length, rest) = data.split_first_chunk::<4>()?;
    (u32::from_be_bytes(*length) as usize == rest.len()).then_some(rest)
}

fn device_hello(payload: &[u8]) -> Result<Message, String> {
    let (&version, rest) = payload.split_first().ok_or("empty hello")?;
    if version != VERSION {
        return Err(format!("the phone speaks Mobcam version {version}, not {VERSION}"));
    }
    let about = counted(rest).and_then(|bytes| json::from_wire(bytes).ok()).ok_or("invalid hello")?;
    Ok(Message::Hello(about["version"].as_str().map(clean_name).unwrap_or_default()))
}

fn video_config(payload: &[u8]) -> Result<Message, String> {
    let ([codec, w0, w1, h0, h1], rest) = payload.split_first_chunk::<5>().map(|(head, rest)| (*head, rest)).ok_or("video config is too short")?;
    let record = counted(rest).ok_or("invalid video config length")?;
    let standard = [Standard::H264, Standard::H265].get(usize::from(codec)).copied();
    Ok(Message::Config { standard, width: u16::from_be_bytes([w0, w1]), height: u16::from_be_bytes([h0, h1]), record: record.to_vec() })
}
