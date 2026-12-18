//! LensLink v1 framing from docs/PROTOCOL.md.

use std::io::ErrorKind;
use std::time::{Duration, Instant};
use crate::socket::DeadlineSocket;
use telescope_core::{json, Value};

const HEADER_LEN: usize = 20;
const MAX_PAYLOAD: usize = 16 * 1024 * 1024;
const MAX_JSON: usize = 64 * 1024;
// A tenth of a second of the phone's mic is under 20 KiB
const MAX_AUDIO: usize = 1024 * 1024;
const PACKET_TIME: Duration = Duration::from_secs(3);

#[derive(Debug, PartialEq, Eq)]
enum Kind {
    Hello,
    Config,
    Video,
    State,
    Audio,
    Skip,
}

struct Header {
    kind: Kind,
    keyframe: bool,
    _pts_ns: u64,
    len: usize,
}

impl Header {
    fn parse(bytes: [u8; HEADER_LEN]) -> Result<Self, String> {
        if &bytes[..4] != b"OBSC" {
            return Err("invalid packet magic".into());
        }
        if bytes[4] != 1 {
            return Err("unsupported protocol version".into());
        }
        let len = u32::from_be_bytes(bytes[16..20].try_into().unwrap()) as usize;
        if len > MAX_PAYLOAD {
            return Err("packet payload exceeds 16 MiB".into());
        }
        let kind = match bytes[5] {
            1 => Kind::Hello,
            2 => Kind::Config,
            3 => Kind::Video,
            8 => Kind::State,
            // Type 9 is a 16 kHz timing reference for lip sync, never to be played
            10 => Kind::Audio,
            _ => Kind::Skip,
        };
        if matches!(bytes[5], 1 | 2 | 7 | 8 | 12) && len > MAX_JSON {
            return Err("JSON payload exceeds 64 KiB".into());
        }
        if kind == Kind::Audio && len > MAX_AUDIO {
            return Err("audio payload exceeds 1 MiB".into());
        }
        let flags = u16::from_be_bytes(bytes[6..8].try_into().unwrap());
        if flags & !1 != 0 || (flags != 0 && kind != Kind::Video) {
            return Err("invalid packet flags".into());
        }
        if matches!(bytes[5], 4 | 5) && len != 0 || bytes[5] == 6 && len != 8 {
            return Err("invalid keep-alive or time-sync payload length".into());
        }
        Ok(Self {
            kind,
            keyframe: flags == 1,
            _pts_ns: u64::from_be_bytes(bytes[8..16].try_into().unwrap()),
            len,
        })
    }
}

pub(super) enum Message {
    Hello { standby: bool },
    /// `usable` is whether the picture is H.264 in standard colour, which is all this source shows.
    Config { usable: bool },
    Video { data: Vec<u8>, keyframe: bool, arrived_ns: u64 },
    State(Value),
    /// The phone's microphone, 48 kHz stereo s16le.
    Audio(Vec<u8>),
    Skipped,
}

pub(super) fn receive(
    socket: &mut DeadlineSocket,
    progress: Option<(Instant, &str)>,
) -> Result<Message, String> {
    let mut bytes = [0; HEADER_LEN];
    match socket.read_until(&mut bytes[..1], progress.map(|(at, _)| at)) {
        Ok(0) => return Err("peer closed the connection".into()),
        Ok(_) => {}
        Err(error) if error.kind() == ErrorKind::TimedOut => return Err(progress.map_or("read timed out", |(_, reason)| reason).into()),
        Err(error) => return Err(error.to_string()),
    }
    let packet_at = Instant::now() + PACKET_TIME;
    let (deadline, timeout) = progress.filter(|(at, _)| *at < packet_at)
        .unwrap_or((packet_at, "packet completion deadline exceeded"));
    read_rest(socket, &mut bytes[1..], deadline, timeout, "header")?;
    let header = Header::parse(bytes)?;
    if header.kind == Kind::Skip {
        let mut buffer = [0; 4096];
        let mut remaining = header.len;
        while remaining != 0 {
            let count = remaining.min(buffer.len());
            read_rest(socket, &mut buffer[..count], deadline, timeout, "payload")?;
            remaining -= count;
        }
        return Ok(Message::Skipped);
    }
    let mut data = vec![0; header.len];
    read_rest(socket, &mut data, deadline, timeout, "payload")?;
    match header.kind {
        Kind::Hello => hello(&object(&data, "HELLO")?),
        Kind::Config => config(&object(&data, "VIDEO_CONFIG")?),
        Kind::Video => Ok(Message::Video {
            data,
            keyframe: header.keyframe,
            arrived_ns: telescope_core::time::monotonic_ns(),
        }),
        Kind::State => Ok(Message::State(object(&data, "STATE")?)),
        Kind::Audio => Ok(Message::Audio(data)),
        Kind::Skip => unreachable!(),
    }
}

fn read_rest(
    socket: &mut DeadlineSocket,
    mut data: &mut [u8],
    deadline: Instant,
    timeout: &str,
    part: &str,
) -> Result<(), String> {
    while !data.is_empty() {
        match socket.read_until(data, Some(deadline)) {
            Ok(0) => return Err(format!("truncated packet {part}")),
            Ok(count) => data = &mut data[count..],
            Err(error) if error.kind() == ErrorKind::TimedOut => return Err(timeout.into()),
            Err(error) => return Err(error.to_string()),
        }
    }
    Ok(())
}

fn object(data: &[u8], kind: &str) -> Result<Value, String> {
    let value = json::from_wire(data).map_err(|error| format!("invalid {kind} JSON: {error}"))?;
    if !value.is_object() {
        return Err(format!("{kind} must be a JSON object"));
    }
    Ok(value)
}

fn camera(value: &Value) -> bool {
    value.get("kind").is_none_or(|kind| kind.as_str() == Some("camera"))
}

fn hello(value: &Value) -> Result<Message, String> {
    if !camera(value) || value["protocol"].as_u64() != Some(1) {
        return Err("expected a LensLink v1 camera HELLO".into());
    }
    let standby = match value.get("standby") {
        None => false,
        Some(value) => value.as_bool().ok_or("invalid HELLO standby value")?,
    };
    Ok(Message::Hello { standby })
}

fn config(value: &Value) -> Result<Message, String> {
    if !camera(value) {
        return Err("expected a camera VIDEO_CONFIG".into());
    }
    let width = value["width"].as_u64().unwrap_or(0);
    let height = value["height"].as_u64().unwrap_or(0);
    let usable = value["codec"].as_str() == Some("h264") && value.get("color").is_none_or(|color| color.as_str() == Some("sdr"));
    if usable && !valid_dimensions(width, height) {
        return Err(format!("invalid VIDEO_CONFIG dimensions {width}x{height}"));
    }
    Ok(Message::Config { usable })
}

/// The open error for a codec or colour mode that isn't H.264 SDR.
pub(super) const UNSUPPORTED: &str = "expected an H.264 SDR camera VIDEO_CONFIG";

const CONTROL: u8 = 7;

/// What to ask a phone for, given its STATE, to get H.264 in standard colour. None when it already sends that or can't.
/// Colour goes in only when the phone lists colours, and a phone in HLG or Log lists only HEVC until it is back in standard colour.
pub(super) fn format_request(state: &Value) -> Option<Value> {
    let lists = |key: &str, name: &str| state.get(key).and_then(Value::as_array).map(|list| list.iter().any(|item| item.as_str() == Some(name)));
    let wide_colour = state["hdr"].as_bool() == Some(true) || state["color"].as_str() == Some("log");
    let sdr = lists("colors", "sdr") == Some(true);
    if state["codec"].as_str() == Some("h264") && !wide_colour {
        return None;
    }
    if lists("codecs", "h264") != Some(true) && !(wide_colour && sdr) {
        return None;
    }
    let mut command = telescope_core::json!({ "cmd": "set_format", "codec": "h264" });
    if sdr {
        command["color"] = "sdr".into();
    }
    Some(command)
}

/// One CONTROL packet carrying a JSON command.
pub(super) fn control_packet(command: &Value) -> Vec<u8> {
    let payload = command.to_string().into_bytes();
    let mut bytes = b"OBSC".to_vec();
    bytes.extend_from_slice(&[1, CONTROL, 0, 0]);
    bytes.extend_from_slice(&telescope_core::time::monotonic_ns().to_be_bytes());
    bytes.extend_from_slice(&u32::try_from(payload.len()).unwrap_or(0).to_be_bytes());
    bytes.extend_from_slice(&payload);
    bytes
}

pub(super) fn send(socket: &mut DeadlineSocket, command: &Value) -> Result<(), String> {
    socket.write_all(&control_packet(command), Instant::now() + PACKET_TIME).map_err(|error| format!("sending a command failed: {error}"))
}

pub(super) fn valid_dimensions(width: u64, height: u64) -> bool {
    (1..=4096).contains(&width) && (1..=4096).contains(&height) && width * height <= 4096 * 2304
}
