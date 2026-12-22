//! The scrcpy server's documented wire format and text output. Releases change it, which ties VERSION to the vendored server.

use std::io::Read;
use telescope_core::h264;
use telescope_core::i18n::tr;

/// The server release in crates/streams/scrcpy/. It refuses a client that names another.
pub const VERSION: &str = "5.1";
const CODEC_H264: u32 = 0x6832_3634;
const CODEC_RAW: u32 = 0x0072_6177;
const FLAG_SESSION: u64 = 1 << 63;
const FLAG_CONFIG: u64 = 1 << 62;
/// One encoded picture at the sizes and bit rates asked for is far below this.
pub const MAX_PACKET: u32 = 8 << 20;
const MAX_CONFIG: u32 = 64 << 10;
const NAME_FIELD: usize = 64;

#[derive(Debug, PartialEq)]
pub enum Message {
    /// A capture session starts, at this size.
    Session { width: u32, height: u32 },
    /// `config` is the parameter sets alone, ahead of the pictures that use them.
    Media { config: bool, data: Vec<u8> },
}

fn fill(from: &mut impl Read, buffer: &mut [u8]) -> Result<(), String> {
    from.read_exact(buffer).map_err(|error| match error.kind() {
        std::io::ErrorKind::UnexpectedEof => "the phone closed the connection".into(),
        std::io::ErrorKind::TimedOut => "no data from the phone".into(),
        _ => error.to_string(),
    })
}

fn word(bytes: &[u8]) -> u32 {
    u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}

/// What follows the forward tunnel's dummy byte: the device name, the codec and the first session's size.
pub fn read_greeting(from: &mut impl Read) -> Result<(u32, u32), String> {
    let mut name = [0; NAME_FIELD];
    fill(from, &mut name)?;
    let mut codec = [0; 4];
    fill(from, &mut codec)?;
    match word(&codec) {
        CODEC_H264 => {}
        0 | 1 => return Err("the server couldn't start the video".into()),
        other => return Err(format!("unexpected video codec {other:#010x}")),
    }
    match read_message(from)? {
        Message::Session { width, height } => Ok((width, height)),
        Message::Media { .. } => Err("video arrived before its size".into()),
    }
}

/// One 12-byte header and what it announces.
pub fn read_message(from: &mut impl Read) -> Result<Message, String> {
    let mut header = [0; 12];
    fill(from, &mut header)?;
    let pts_flags = u64::from_be_bytes([header[0], header[1], header[2], header[3], header[4], header[5], header[6], header[7]]);
    if pts_flags & FLAG_SESSION != 0 {
        let (width, height) = (word(&header[4..8]), word(&header[8..12]));
        h264::check_size(width.into(), height.into())?;
        return Ok(Message::Session { width, height });
    }
    let config = pts_flags & FLAG_CONFIG != 0;
    let len = word(&header[8..12]);
    if len == 0 || len > if config { MAX_CONFIG } else { MAX_PACKET } {
        return Err(format!("impossible packet size {len}"));
    }
    let mut data = vec![0; len as usize];
    fill(from, &mut data)?;
    Ok(Message::Media { config, data })
}

/// What follows the dummy byte when the server sends sound and no picture: the device name and the codec.
pub fn read_sound_greeting(from: &mut impl Read) -> Result<(), String> {
    let mut name = [0; NAME_FIELD];
    fill(from, &mut name)?;
    let mut codec = [0; 4];
    fill(from, &mut codec)?;
    match word(&codec) {
        CODEC_RAW => Ok(()),
        0 => Err("the phone couldn't capture its microphone".into()),
        1 => Err("the server couldn't start the sound".into()),
        other => Err(format!("unexpected audio codec {other:#010x}")),
    }
}

/// One block of the server's raw sound (48 kHz stereo s16le), mixed down to the mono the virtual microphone takes.
pub fn read_sound(from: &mut impl Read) -> Result<Vec<u8>, String> {
    let Message::Media { config: false, data, .. } = read_message(from)? else { return Err("unexpected packet in the sound".into()) };
    if data.len() % 4 != 0 {
        return Err(format!("impossible sound packet size {}", data.len()));
    }
    Ok(data.as_chunks::<4>().0.iter().flat_map(|frame| {
        let (left, right) = (i16::from_le_bytes([frame[0], frame[1]]), i16::from_le_bytes([frame[2], frame[3]]));
        // The mean of two i16 is one
        (((i32::from(left) + i32::from(right)) / 2) as i16).to_le_bytes()
    }).collect())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Facing {
    Back,
    Front,
    Other,
}

/// How the phone is held, in degrees clockwise from upright, from the line of `dumpsys window` with Android's proposed rotation.
/// None while it lies flat or its screen is off.
pub fn parse_held(dump: &str) -> Option<u32> {
    let value = dump.split_once("mProposedRotation=")?.1.split_whitespace().next()?;
    // A number of quarter turns, or the constant's name (ROTATION_90)
    let quarters: u32 = match value.strip_prefix("ROTATION_") {
        Some(degrees) => degrees.parse().ok().filter(|d| d % 90 == 0).map(|d: u32| d / 90),
        None => value.parse().ok(),
    }.filter(|q| *q < 4)?;
    Some((360 - 90 * quarters) % 360)
}

/// Whether Telescope's phone app is among the active camera clients of `dumpsys media.camera`.
pub fn telescope_among(dump: &str) -> bool {
    let Some((_, after)) = dump.split_once("Active Camera Clients:") else { return false };
    let clients = after.split("Allowed user").next().unwrap_or_default();
    clients.split("Client Package Name: ").skip(1)
        .any(|client| matches!(client.split([',', ')']).next().map(str::trim), Some("com.telescope" | "com.telescope.dev")))
}

#[derive(Clone, Debug, PartialEq)]
pub struct Camera {
    pub id: String,
    pub facing: Facing,
    pub sizes: Vec<(u32, u32)>,
    pub fps: Vec<u32>,
    /// The lowest and highest zoom ratio, from Android 11 up.
    pub zoom: Option<(f64, f64)>,
}

/// The `zoom-range=[1, 8]` of a camera's line.
fn zoom_range(details: &str) -> Option<(f64, f64)> {
    let list = details.split_once("zoom-range=")?.1.trim_start_matches(['{', '[']).split([']', '}', ')']).next()?;
    let (low, high) = list.split_once(',')?;
    let (low, high): (f64, f64) = (low.trim().parse().ok()?, high.trim().parse().ok()?);
    (low.is_finite() && high.is_finite() && low > 0.0 && high >= low).then_some((low, high))
}

fn size_of(text: &str) -> Option<(u32, u32)> {
    let (w, h) = text.split_once('x')?;
    Some((w.trim().parse().ok()?, h.trim().parse().ok()?)).filter(|&(w, h)| w > 0 && h > 0)
}

/// The server's `list_camera_sizes` output. High speed sizes are left out: they need another kind of capture.
pub fn parse_cameras(output: &str) -> Vec<Camera> {
    let mut cameras: Vec<Camera> = Vec::new();
    let mut high_speed = false;
    for line in output.lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("--camera-id=") {
            high_speed = false;
            let id = rest.split_whitespace().next().unwrap_or_default();
            // It goes back to the phone's shell as part of a command
            if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c)) {
                continue;
            }
            let details = rest.split_once('(').map(|(_, d)| d).unwrap_or_default();
            let facing = match details.split(',').next().map(str::trim) {
                Some("back") => Facing::Back,
                Some("front") => Facing::Front,
                _ => Facing::Other,
            };
            let fps = details.split_once("fps=").map(|(_, list)| {
                list.trim_start_matches(['{', '[']).split(['}', ']']).next().unwrap_or_default()
                    .split(',').filter_map(|f| f.trim().parse().ok()).filter(|f| (1..=240).contains(f)).collect()
            }).unwrap_or_default();
            cameras.push(Camera { id: id.into(), facing, sizes: Vec::new(), fps, zoom: zoom_range(details) });
        } else if line.starts_with("High speed") {
            high_speed = true;
        } else if let (false, Some(size), Some(camera)) = (high_speed, line.strip_prefix("- ").and_then(size_of), cameras.last_mut()) {
            camera.sizes.push(size);
        }
    }
    cameras
}

/// A wireless serial that `adb connect` takes back. An mDNS name is one adb reconnects by itself.
pub fn address(serial: &str) -> bool {
    serial.rsplit_once(':').is_some_and(|(host, port)| !host.is_empty() && port.parse::<u16>().is_ok())
}

/// A phone's hardware serial, as `getprop ro.serialno` says it.
pub fn hardware_id(output: &str) -> Option<String> {
    let id = output.trim();
    let plain = |c: char| c.is_ascii_alphanumeric() || "-_.".contains(c);
    ((1..=64).contains(&id.len()) && id.chars().all(plain)).then(|| id.into())
}

/// The address `adb mdns services` lists for this phone's Wireless debugging, named `adb-<hardware id>-<random>`.
pub fn advertised(output: &str, id: &str) -> Option<String> {
    let prefix = format!("adb-{id}-");
    output.lines().find_map(|line| {
        let mut words = line.split_whitespace();
        let (name, kind, at) = (words.next()?, words.find(|w| w.starts_with('_'))?, words.next()?);
        (name.starts_with(&prefix) && kind.starts_with("_adb-tls-connect.") && address(at)).then(|| at.into())
    })
}

/// What the pairing form's two fields hold, checked before adb runs: the phone's pairing address and its six digits.
pub fn pair_input(typed: &str) -> Result<(String, String), String> {
    let mut words = typed.split_whitespace();
    let (Some(at), Some(code), None) = (words.next(), words.next(), words.next()) else {
        return Err(tr("Enter the address and the six-digit code the phone shows."));
    };
    if !address(at) || at.parse::<std::net::SocketAddr>().is_err() {
        return Err(tr("The address looks like 192.168.1.20:37099, with the port after a colon. Copy it from the pairing screen."));
    }
    if code.len() != 6 || !code.bytes().all(|b| b.is_ascii_digit()) {
        return Err(tr("The code is six digits."));
    }
    Ok((at.into(), code.into()))
}

/// How `adb pair` ended.
#[derive(Clone, Debug, PartialEq)]
pub enum Pairing {
    /// Paired, with the name adb heard the phone advertise (`adb-<serial>-<random>`) when it said one.
    Paired(Option<String>),
    /// The code was wrong or the phone closed its pairing window.
    WrongCode,
    /// Something else, in adb's words.
    Failed(String),
}

pub fn parse_pair(output: &str) -> Pairing {
    let lines = || output.lines().map(str::trim).filter(|l| !l.is_empty());
    if let Some(line) = lines().find(|l| l.starts_with("Successfully paired")) {
        let guid = line.split_once("[guid=").and_then(|(_, rest)| rest.split_once(']')).map(|(g, _)| g.trim().to_string()).filter(|g| !g.is_empty());
        return Pairing::Paired(guid);
    }
    let lower = output.to_lowercase();
    // A wrong code and a closed window look the same to adb
    if ["wrong password", "protocol fault", "connection was dropped", "connection closed"].iter().any(|m| lower.contains(m)) {
        return Pairing::WrongCode;
    }
    Pairing::Failed(lines().rfind(|l| !l.starts_with("Enter pairing code")).unwrap_or("adb said nothing").to_string())
}

/// Where to `adb connect` after pairing: the Wireless debugging address `adb mdns services` lists for the phone, which isn't the pairing port.
/// The phone is found by the name pairing gave, or by being the only one at the pairing address' computer.
pub fn connect_target(mdns: &str, pairing_address: &str, name: Option<&str>) -> Option<String> {
    let host = pairing_address.rsplit_once(':')?.0;
    let listed: Vec<(&str, &str)> = mdns.lines().filter_map(|line| {
        let mut words = line.split_whitespace();
        let (service, kind, at) = (words.next()?, words.find(|w| w.starts_with('_'))?, words.next()?);
        (kind.starts_with("_adb-tls-connect.") && address(at)).then_some((service, at))
    }).collect();
    let on_host = |at: &str| at.rsplit_once(':').is_some_and(|(h, _)| h == host);
    name.and_then(|n| listed.iter().find(|(service, _)| *service == n)).or_else(|| listed.iter().find(|(_, at)| on_host(at))).map(|(_, at)| at.to_string())
}

/// Whether `adb connect` got through. It can say "failed" and still exit cleanly.
pub fn connected(output: &str) -> bool {
    let lower = output.to_lowercase();
    !lower.contains("failed") && !lower.contains("cannot") && (lower.contains("connected to") || lower.contains("already connected"))
}
