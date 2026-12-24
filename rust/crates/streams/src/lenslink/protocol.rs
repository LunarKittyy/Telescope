//! LensLink v1 framing from docs/PROTOCOL.md.

use std::time::{Duration, Instant};
use telescope_core::socket::DeadlineSocket;
use telescope_core::{h264, json, Value};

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
    Ping,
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
            4 => Kind::Ping,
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
    /// `name` is the phone's own, the one it announces itself by. `armed`: it takes start_stream while it's in standby.
    Hello { standby: bool, armed: bool, name: String },
    /// `usable` is whether the picture is H.264 in standard colour, which is all this source shows.
    Config { usable: bool, fps: Option<f64> },
    Video { data: Vec<u8>, keyframe: bool, arrived_ns: u64 },
    State(Value),
    /// The phone's microphone, 48 kHz stereo s16le.
    Audio(Vec<u8>),
    /// The phone is still there; one sends this about every 2 s, though it needn't.
    Ping,
    Skipped,
}

pub(super) fn receive(
    socket: &mut DeadlineSocket,
    progress: Option<(Instant, &str)>,
) -> Result<Message, String> {
    let (bytes, mut body) = socket.message(progress, PACKET_TIME)?;
    let header = Header::parse(bytes)?;
    if header.kind == Kind::Skip {
        body.skip(header.len)?;
        return Ok(Message::Skipped);
    }
    let data = body.take(header.len)?;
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
        Kind::Ping => Ok(Message::Ping),
        Kind::Skip => unreachable!(),
    }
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
    // Apps from before arming always took it
    let armed = value.get("armed") != Some(&Value::Bool(false));
    Ok(Message::Hello { standby, armed, name: telescope_core::names::clean_name(value["name"].as_str().unwrap_or_default()) })
}

fn config(value: &Value) -> Result<Message, String> {
    if !camera(value) {
        return Err("expected a camera VIDEO_CONFIG".into());
    }
    let width = value["width"].as_u64().unwrap_or(0);
    let height = value["height"].as_u64().unwrap_or(0);
    let usable = value["codec"].as_str() == Some("h264") && value.get("color").is_none_or(|color| color.as_str() == Some("sdr"));
    if usable && h264::check_size(width, height).is_err() {
        return Err(format!("invalid VIDEO_CONFIG dimensions {width}x{height}"));
    }
    Ok(Message::Config { usable, fps: value["fps"].as_f64() })
}

/// The open error for another phone at the address of the one that was added.
pub(super) const OTHER_PHONE: &str = "another phone answered at the last known address";

/// A name without the number Bonjour adds when it's taken ("iPhone (2)").
fn unnumbered(name: &str) -> &str {
    name.strip_suffix(')').and_then(|n| n.rsplit_once(" (")).filter(|(_, n)| n.parse::<u32>().is_ok()).map_or(name, |(base, _)| base)
}

/// Whether the phone that calls itself `name` is another one than was added as `announced`. A device type or no name tells nothing.
pub(super) fn other_phone(announced: &str, name: &str) -> bool {
    if matches!(unnumbered(name), "" | "iPhone" | "iPad" | "iPod touch") {
        return false;
    }
    // Bonjour cuts a name after 63 bytes
    ![announced, unnumbered(announced)].into_iter().any(|a| a == name || a.len() > 50 && name.starts_with(a))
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
