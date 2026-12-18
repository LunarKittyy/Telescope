//! Mobcam v1 framing, from Moblin's docs/mobcam-protocol.md: a type byte, a big-endian payload length, the payload.
//! What the document leaves out was checked against Moblin's sender (8f51698df).

use crate::socket::DeadlineSocket;
use std::io::ErrorKind;
use std::time::{Duration, Instant};
use telescope_core::json;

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
    /// The phone's JSON about itself, for the log.
    Hello(String),
    /// `record` is the avcC or hvcC box's contents.
    Config { h264: bool, width: u16, height: u16, record: Vec<u8> },
    /// `captured_ns` is on the phone's clock.
    Video { data: Vec<u8>, keyframe: bool, captured_ns: u64, arrived_ns: u64 },
    /// Audio, and types this version doesn't list.
    Skipped,
}

pub(super) fn receive(socket: &mut DeadlineSocket, progress: Option<(Instant, &str)>) -> Result<Message, String> {
    let mut header = [0; HEADER_LEN];
    match socket.read_until(&mut header[..1], progress.map(|(at, _)| at)) {
        Ok(0) => return Err("the phone closed the connection".into()),
        Ok(_) => {}
        Err(error) if error.kind() == ErrorKind::TimedOut => return Err(progress.map_or("read timed out", |(_, reason)| reason).into()),
        Err(error) => return Err(error.to_string()),
    }
    let message_at = Instant::now() + MESSAGE_TIME;
    let (deadline, timeout) = progress.filter(|(at, _)| *at < message_at).unwrap_or((message_at, "message completion deadline exceeded"));
    let mut rest = |data: &mut [u8]| read_exact(socket, data, deadline, timeout);
    rest(&mut header[1..])?;
    let kind = header[0];
    let length = u32::from_be_bytes([header[1], header[2], header[3], header[4]]) as usize;
    let limit = if matches!(kind, DEVICE_HELLO | VIDEO_CONFIG) { MAX_SETUP } else { MAX_PAYLOAD };
    if length > limit {
        return Err(format!("message of type {kind} is too long ({length} bytes)"));
    }
    match kind {
        DEVICE_HELLO | VIDEO_CONFIG => {
            let mut payload = vec![0; length];
            rest(&mut payload)?;
            if kind == DEVICE_HELLO { device_hello(&payload) } else { video_config(&payload) }
        }
        VIDEO_FRAME => {
            let (mut time, mut flags) = ([0; 8], [0]);
            let Some(picture) = length.checked_sub(time.len() + flags.len()).filter(|&left| left > 0) else {
                return Err("video frame has no picture".into());
            };
            rest(&mut time)?;
            rest(&mut flags)?;
            let mut data = vec![0; picture];
            rest(&mut data)?;
            // Microseconds, from the camera's capture time
            let captured_ns = u64::from_be_bytes(time).saturating_mul(1000);
            Ok(Message::Video { data, keyframe: flags[0] & 1 != 0, captured_ns, arrived_ns: telescope_core::time::monotonic_ns() })
        }
        _ => {
            let mut buffer = [0; 4096];
            let mut remaining = length;
            while remaining != 0 {
                let count = remaining.min(buffer.len());
                rest(&mut buffer[..count])?;
                remaining -= count;
            }
            Ok(Message::Skipped)
        }
    }
}

fn read_exact(socket: &mut DeadlineSocket, mut data: &mut [u8], deadline: Instant, timeout: &str) -> Result<(), String> {
    while !data.is_empty() {
        match socket.read_until(data, Some(deadline)) {
            Ok(0) => return Err("truncated message".into()),
            Ok(count) => data = &mut data[count..],
            Err(error) if error.kind() == ErrorKind::TimedOut => return Err(timeout.into()),
            Err(error) => return Err(error.to_string()),
        }
    }
    Ok(())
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
    Ok(Message::Hello(about.to_string()))
}

fn video_config(payload: &[u8]) -> Result<Message, String> {
    let ([codec, w0, w1, h0, h1], rest) = payload.split_first_chunk::<5>().map(|(head, rest)| (*head, rest)).ok_or("video config is too short")?;
    let record = counted(rest).ok_or("invalid video config length")?;
    Ok(Message::Config { h264: codec == 0, width: u16::from_be_bytes([w0, w1]), height: u16::from_be_bytes([h0, h1]), record: record.to_vec() })
}
