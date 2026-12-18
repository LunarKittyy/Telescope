//! The USB side: find a phone by its serial, switch it into accessory mode (Android Open Accessory, protocol 1 and 2) and open its
//! bulk pipes. Only ever talks to the device whose serial it is given.

use super::mux::{Sink, Source};
use super::wire::BATCH;
use nusb::descriptors::TransferType;
use nusb::transfer::{Bulk, ControlIn, ControlOut, ControlType, Direction, In, Out, Recipient, TransferError};
use nusb::{DeviceInfo, ErrorKind, MaybeFuture};
use std::io::{self, Write};
use std::time::{Duration, Instant};

const GOOGLE: u16 = 0x18d1;
const CONTROL_TIMEOUT: Duration = Duration::from_secs(2);
/// A write the phone doesn't take (its app died) fails after this.
const WRITE_TIMEOUT: Duration = Duration::from_secs(2);
const READ_SLICE: Duration = Duration::from_millis(300);
/// How long a refused open is retried before it counts as no permission.
const DENIED_GRACE: Duration = Duration::from_secs(3);

const GET_PROTOCOL: u8 = 51;
const SEND_STRING: u8 = 52;
const START: u8 = 53;

/// What the phone's app is matched on (res/xml/accessory_filter.xml) and what its dialog says.
pub struct Strings {
    pub manufacturer: &'static str,
    pub model: &'static str,
    pub description: &'static str,
    pub version: &'static str,
    /// Shown by a phone that has no app for this accessory.
    pub uri: &'static str,
}

/// Where a phone is on the bus right now.
pub enum Found {
    /// Already in accessory mode (18d1:2d00 or 2d01).
    Accessory(DeviceInfo),
    /// In its usual mode.
    Normal(DeviceInfo),
    Absent,
}

fn is_accessory(d: &DeviceInfo) -> bool {
    d.vendor_id() == GOOGLE && matches!(d.product_id(), 0x2d00 | 0x2d01)
}

pub fn locate(serial: &str) -> Found {
    let Ok(devices) = nusb::list_devices().wait() else { return Found::Absent };
    let mut normal = None;
    for d in devices.filter(|d| d.serial_number() == Some(serial)) {
        if is_accessory(&d) {
            return Found::Accessory(d);
        }
        normal = Some(d);
    }
    normal.map_or(Found::Absent, Found::Normal)
}

/// Why a device couldn't be used: the person's rules (or nothing set up) keep this program out, or it went wrong.
#[derive(Debug)]
pub enum Fail {
    /// No permission to open it. Not an error to show: the link just isn't used.
    Denied,
    Other(String),
}

impl Fail {
    fn of(what: &str, e: nusb::Error) -> Fail {
        if e.kind() == ErrorKind::PermissionDenied { Fail::Denied } else { Fail::Other(format!("{what}: {e}")) }
    }

    fn transfer(what: &str, e: TransferError) -> Fail {
        Fail::Other(format!("{what}: {e}"))
    }
}

impl std::fmt::Display for Fail {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Fail::Denied => f.write_str("no permission to open the device"),
            Fail::Other(why) => f.write_str(why),
        }
    }
}

/// Opens the device, giving a refusal a moment to pass: a node that just appeared is root only until udev applies the rule.
fn open_device(info: &DeviceInfo) -> Result<nusb::Device, Fail> {
    let until = Instant::now() + DENIED_GRACE;
    loop {
        match info.open().wait() {
            Err(e) if e.kind() == ErrorKind::PermissionDenied && Instant::now() < until => std::thread::sleep(Duration::from_millis(50)),
            other => return other.map_err(|e| Fail::of("open", e)),
        }
    }
}

/// Asks a phone in its usual mode to come back as an accessory. It re-enumerates, so this returns once the request is accepted.
pub fn request(info: &DeviceInfo, strings: &Strings, serial: &str) -> Result<(), Fail> {
    let device = open_device(info)?;
    let version = device
        .control_in(ControlIn { control_type: ControlType::Vendor, recipient: Recipient::Device, request: GET_PROTOCOL, value: 0, index: 0, length: 2 }, CONTROL_TIMEOUT)
        .wait()
        .map_err(|e| Fail::transfer("protocol", e))?;
    if version.len() < 2 || u16::from_le_bytes([version[0], version[1]]) < 1 {
        return Err(Fail::Other("the phone doesn't do accessory mode".into()));
    }
    for (index, text) in [strings.manufacturer, strings.model, strings.description, strings.version, strings.uri, serial].into_iter().enumerate() {
        let mut data = text.as_bytes().to_vec();
        data.push(0);
        device
            .control_out(ControlOut { control_type: ControlType::Vendor, recipient: Recipient::Device, request: SEND_STRING, value: 0, index: index as u16, data: &data }, CONTROL_TIMEOUT)
            .wait()
            .map_err(|e| Fail::transfer("strings", e))?;
    }
    device
        .control_out(ControlOut { control_type: ControlType::Vendor, recipient: Recipient::Device, request: START, value: 0, index: 0, data: &[] }, CONTROL_TIMEOUT)
        .wait()
        .map_err(|e| Fail::transfer("start", e))
}

/// Waits for the phone to show up as an accessory.
pub fn wait_accessory(serial: &str, within: Duration) -> Option<DeviceInfo> {
    let until = Instant::now() + within;
    while Instant::now() < until {
        if let Found::Accessory(d) = locate(serial) {
            return Some(d);
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    None
}

/// Waits for the phone to be gone from accessory mode (after a reset).
pub fn wait_not_accessory(serial: &str, within: Duration) -> bool {
    let until = Instant::now() + within;
    while Instant::now() < until {
        if !matches!(locate(serial), Found::Accessory(_)) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    false
}

/// The USB reset that takes a phone out of accessory mode (nothing else does, with its app gone).
pub fn reset(info: &DeviceInfo) -> Result<(), Fail> {
    let device = open_device(info)?;
    // The phone re-enumerating under the reset is the point of it, so the device vanishing is success
    match device.reset().wait() {
        Err(e) if e.kind() != ErrorKind::Disconnected => Err(Fail::of("reset", e)),
        _ => Ok(()),
    }
}

struct UsbSink(nusb::io::EndpointWrite<Bulk>);
struct UsbSource(nusb::io::EndpointRead<Bulk>);

impl Sink for UsbSink {
    fn send(&mut self, frame: &[u8]) -> io::Result<()> {
        self.0.write_all(frame)?;
        // A frame ending on a packet boundary needs the empty packet, or the phone's read stays pending
        self.0.flush_end()
    }
}

impl Source for UsbSource {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        io::Read::read(&mut self.0, buf)
    }
}

/// Claims the accessory's data interface and returns its two bulk pipes.
pub fn open(info: &DeviceInfo) -> Result<(Box<dyn Sink>, Box<dyn Source>), Fail> {
    let device = open_device(info)?;
    let interface = device.claim_interface(0).wait().map_err(|e| Fail::of("claim", e))?;
    let (mut out_ep, mut in_ep) = (None, None);
    if let Some(alt) = interface.descriptor() {
        for ep in alt.endpoints().filter(|e| e.transfer_type() == TransferType::Bulk) {
            match ep.direction() {
                Direction::Out => out_ep = out_ep.or(Some(ep.address())),
                Direction::In => in_ep = in_ep.or(Some(ep.address())),
            }
        }
    }
    let (Some(out_ep), Some(in_ep)) = (out_ep, in_ep) else { return Err(Fail::Other("the accessory has no bulk pipes".into())) };
    let writer = interface.endpoint::<Bulk, Out>(out_ep).map_err(|e| Fail::of("out pipe", e))?.writer(BATCH).with_num_transfers(4).with_write_timeout(WRITE_TIMEOUT);
    let reader = interface.endpoint::<Bulk, In>(in_ep).map_err(|e| Fail::of("in pipe", e))?.reader(BATCH).with_num_transfers(8).with_read_timeout(READ_SLICE);
    Ok((Box::new(UsbSink(writer)), Box::new(UsbSource(reader))))
}
