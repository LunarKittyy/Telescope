//! The USB side: find a phone by its serial, switch it into accessory mode (Android Open Accessory, protocol 1 and 2) and open its
//! bulk pipes. Only ever talks to the device whose serial it is given.

use super::find::Facts;
use super::mux::{Sink, Source};
use super::wire::BATCH;
use nusb::descriptors::TransferType;
use nusb::transfer::{Bulk, ControlIn, ControlOut, ControlType, Direction, In, Out, Recipient, TransferError};
use nusb::{DeviceInfo, ErrorKind, MaybeFuture};
use std::io::{self, Write};
use std::time::{Duration, Instant};
use telescope_core::accessory::{PRODUCT_IDS, VENDOR_ID};
use telescope_core::link::{CableAccess, CableRefused};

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
    /// Shown by a phone that has no app for this accessory: where the app can be downloaded.
    pub uri: String,
}

/// Where a phone is on the bus right now.
pub enum Found {
    /// Already in accessory mode.
    Accessory(DeviceInfo),
    /// In its usual mode.
    Normal(DeviceInfo),
    Absent,
}

pub fn is_accessory_id(vendor: u16, product: u16) -> bool {
    vendor == VENDOR_ID && PRODUCT_IDS.contains(&product)
}

fn is_accessory(d: &DeviceInfo) -> bool {
    is_accessory_id(d.vendor_id(), d.product_id())
}

/// Everything on the USB ports as the kernel describes it. Opens nothing.
pub fn devices() -> Vec<Facts> {
    if !crate::adb::REAL_DEVICES {
        return Vec::new();
    }
    let text = |s: Option<&str>| s.unwrap_or_default().to_string();
    nusb::list_devices().wait().into_iter().flatten().map(|d| Facts {
        vendor: d.vendor_id(), product: d.product_id(), manufacturer: text(d.manufacturer_string()), name: text(d.product_string()),
        serial: text(d.serial_number()),
        interfaces: d.interfaces().map(|i| (i.class(), i.subclass(), i.protocol(), text(i.interface_string()))).collect(),
    }).collect()
}

/// Whether the phone has USB debugging on: adb's interface is among its own.
pub fn debugging(d: &DeviceInfo) -> bool {
    d.interfaces().any(|i| (i.class(), i.subclass(), i.protocol()) == super::find::ADB)
}

/// Whether the phone gives this computer its internet over USB, which switching it would cut.
pub fn tethering(d: &DeviceInfo) -> bool {
    d.interfaces().any(|i| matches!((i.class(), i.subclass(), i.protocol()), (0xe0, 0x01, 0x03) | (0xef, 0x04, 0x01) | (0x02, 0x06 | 0x0d, _)))
}

pub fn locate(serial: &str) -> Found {
    if !crate::adb::REAL_DEVICES {
        return Found::Absent;
    }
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
    /// No permission to open the phone in its usual mode, so it can't be asked to switch.
    Closed,
    /// A stream is starting or running over the cable, so the phone can't be switched now.
    Busy,
    /// The rules don't let this user open a phone in accessory mode.
    NoRule,
    /// The phone switched and nothing answered: the question on it waits or was turned down, or Telescope isn't installed.
    NoAnswer,
    /// Unplugged.
    Absent,
    /// The phone has no accessory mode.
    Unsupported,
    /// Whoever asked for the link doesn't want it any more.
    GivenUp,
    /// USB debugging is on and adb has the phone, or may: switching it would cut adb off.
    Debugging,
    Other(String),
}

impl Fail {
    /// What the window says about it. access: who may open a phone in accessory mode.
    pub fn refused(&self, access: impl Fn() -> CableAccess) -> CableRefused {
        match self {
            Fail::Denied | Fail::NoRule if access() == CableAccess::SeatOnly => CableRefused::SeatOnly,
            Fail::Denied | Fail::NoRule => CableRefused::NoRule,
            Fail::Closed => CableRefused::Closed,
            Fail::Busy => CableRefused::Busy,
            Fail::NoAnswer => CableRefused::NoAnswer,
            Fail::Absent => CableRefused::Unplugged,
            Fail::Unsupported => CableRefused::Unsupported,
            Fail::GivenUp => CableRefused::GivenUp,
            Fail::Debugging => CableRefused::Debugging,
            Fail::Other(_) => CableRefused::Failed,
        }
    }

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
            Fail::Denied | Fail::Closed => f.write_str("no permission to open the device"),
            Fail::Busy => f.write_str("the cable is in use"),
            Fail::NoRule => f.write_str("no permission to open an accessory"),
            Fail::NoAnswer => f.write_str("the phone's app didn't answer (the prompt may be waiting)"),
            Fail::Absent => f.write_str("not on the bus"),
            Fail::Unsupported => f.write_str("the phone doesn't do accessory mode"),
            Fail::GivenUp => f.write_str("not wanted any more"),
            Fail::Debugging => f.write_str("USB debugging is on and adb uses the phone"),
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
/// `go` is asked right before the request that does it.
pub fn request(info: &DeviceInfo, strings: &Strings, serial: &str, go: &mut dyn FnMut() -> bool) -> Result<(), Fail> {
    let device = open_device(info)?;
    let version = device
        .control_in(ControlIn { control_type: ControlType::Vendor, recipient: Recipient::Device, request: GET_PROTOCOL, value: 0, index: 0, length: 2 }, CONTROL_TIMEOUT)
        .wait()
        .map_err(|e| if e == TransferError::Stall { Fail::Unsupported } else { Fail::transfer("protocol", e) })?;
    if version.len() < 2 || u16::from_le_bytes([version[0], version[1]]) < 1 {
        return Err(Fail::Unsupported);
    }
    for (index, text) in [strings.manufacturer, strings.model, strings.description, strings.version, strings.uri.as_str(), serial].into_iter().enumerate() {
        let mut data = text.as_bytes().to_vec();
        data.push(0);
        device
            .control_out(ControlOut { control_type: ControlType::Vendor, recipient: Recipient::Device, request: SEND_STRING, value: 0, index: index as u16, data: &data }, CONTROL_TIMEOUT)
            .wait()
            .map_err(|e| Fail::transfer("strings", e))?;
    }
    if !go() {
        return Err(Fail::Other("quitting".into()));
    }
    device
        .control_out(ControlOut { control_type: ControlType::Vendor, recipient: Recipient::Device, request: START, value: 0, index: 0, data: &[] }, CONTROL_TIMEOUT)
        .wait()
        .map_err(|e| Fail::transfer("start", e))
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
