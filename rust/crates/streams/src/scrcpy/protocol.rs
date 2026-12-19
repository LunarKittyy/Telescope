//! The scrcpy server's documented wire format and text output. Releases change it, which ties VERSION to the vendored server.

use std::io::Read;
use telescope_core::media::ACCESS_UNIT_DELIMITER;

/// The server release in crates/streams/scrcpy/. It refuses a client that names another.
pub const VERSION: &str = "5.1";
const CODEC_H264: u32 = 0x6832_3634;
const CODEC_RAW: u32 = 0x0072_6177;
const FLAG_SESSION: u64 = 1 << 63;
const FLAG_CONFIG: u64 = 1 << 62;
const FLAG_KEY_FRAME: u64 = 1 << 61;
/// One encoded picture at the sizes and bit rates asked for is far below this.
pub const MAX_PACKET: u32 = 8 << 20;
const MAX_CONFIG: u32 = 64 << 10;
const MAX_SIDE: u32 = 8192;
const NAME_FIELD: usize = 64;

#[derive(Debug, PartialEq)]
pub enum Message {
    /// A capture session starts, at this size.
    Session { width: u32, height: u32 },
    Media { config: bool, key: bool, data: Vec<u8> },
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

fn check_size(width: u32, height: u32) -> Result<(u32, u32), String> {
    if (1..=MAX_SIDE).contains(&width) && (1..=MAX_SIDE).contains(&height) {
        Ok((width, height))
    } else {
        Err(format!("impossible video size {width}x{height}"))
    }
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
        let (width, height) = check_size(word(&header[4..8]), word(&header[8..12]))?;
        return Ok(Message::Session { width, height });
    }
    let config = pts_flags & FLAG_CONFIG != 0;
    let len = word(&header[8..12]);
    if len == 0 || len > if config { MAX_CONFIG } else { MAX_PACKET } {
        return Err(format!("impossible packet size {len}"));
    }
    let mut data = vec![0; len as usize];
    fill(from, &mut data)?;
    Ok(Message::Media { config, key: pts_flags & FLAG_KEY_FRAME != 0, data })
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

fn annex_b(data: &[u8]) -> bool {
    data.starts_with(&[0, 0, 0, 1]) || data.starts_with(&[0, 0, 1])
}

/// Puts the parameter sets in front of every keyframe and a delimiter after every picture, so the decoder shows it without
/// waiting for the next one. Nothing comes out before the first keyframe.
#[derive(Default)]
pub struct Assembler {
    config: Vec<u8>,
    synced: bool,
}

impl Assembler {
    pub fn push(&mut self, config: bool, key: bool, data: Vec<u8>) -> Result<Option<Vec<u8>>, String> {
        if !annex_b(&data) {
            return Err("the video isn't Annex B H.264".into());
        }
        if config {
            self.config = data;
            self.synced = false;
            return Ok(None);
        }
        if key {
            self.synced = !self.config.is_empty();
            return Ok(self.synced.then(|| [&self.config[..], &data, &ACCESS_UNIT_DELIMITER].concat()));
        }
        Ok(self.synced.then(|| [&data[..], &ACCESS_UNIT_DELIMITER].concat()))
    }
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Camera {
    pub id: String,
    pub facing: Facing,
    pub sizes: Vec<(u32, u32)>,
    pub fps: Vec<u32>,
}

fn size_of(text: &str) -> Option<(u32, u32)> {
    let (w, h) = text.split_once('x')?;
    check_size(w.trim().parse().ok()?, h.trim().parse().ok()?).ok()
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
            cameras.push(Camera { id: id.into(), facing, sizes: Vec::new(), fps });
        } else if line.starts_with("High speed") {
            high_speed = true;
        } else if let (false, Some(size), Some(camera)) = (high_speed, line.strip_prefix("- ").and_then(size_of), cameras.last_mut()) {
            camera.sizes.push(size);
        }
    }
    cameras
}

/// One line of `adb devices -l`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Device {
    pub serial: String,
    /// "device" when it can be used; "unauthorized", "offline", "connecting"...
    pub state: String,
    pub model: String,
}

impl Device {
    pub fn ready(&self) -> bool {
        self.state == "device"
    }
}

/// Wireless debugging serials: `host:port` (also IPv6) or an mDNS `<id>._adb-tls-connect._tcp` name.
pub fn wireless(serial: &str) -> bool {
    serial.contains(':') || serial.contains("._adb-tls-")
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

pub fn parse_devices(output: &str) -> Vec<Device> {
    output.lines().filter(|line| !line.starts_with("List of") && !line.starts_with('*')).filter_map(|line| {
        let mut words = line.split_whitespace();
        let mut serial = words.next()?.to_string();
        let mut state = words.next()?.to_string();
        // Two mDNS phones of one name: adb calls the second "adb-X (2)._adb-tls-connect._tcp"
        if state.starts_with('(') && state.contains("._adb-tls-") {
            serial = format!("{serial} {state}");
            state = words.next()?.to_string();
        }
        let model = words.find_map(|w| w.strip_prefix("model:")).unwrap_or_default().replace('_', " ");
        Some(Device { serial, state, model })
    }).collect()
}
