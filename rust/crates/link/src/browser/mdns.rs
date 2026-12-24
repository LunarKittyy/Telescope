//! Just enough mDNS to answer for this computer's `.local` name if nothing else does (RFC 6762). It asks first and stays quiet
//! while the computer itself or another machine answers. It only answers devices on one of this computer's private networks.

use socket2::{Domain, Protocol, Socket, Type};
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub const GROUP: Ipv4Addr = Ipv4Addr::new(224, 0, 0, 251);
pub const PORT: u16 = 5353;
pub const A: u16 = 1;
pub const PTR: u16 = 12;
const AAAA: u16 = 28;
const ANY: u16 = 255;
const CLASS_IN: u16 = 1;
/// How long after losing a tie it asks again (RFC 6762 8.2).
const DEFER: Duration = Duration::from_secs(1);
/// The top bit of a question's class asks for a unicast answer. On a record's it says to replace what was cached.
const TOP_BIT: u16 = 0x8000;
/// Nothing in a message is believed past these.
const MAX_MESSAGE: usize = 9000;
const MAX_RECORDS: usize = 64;
const MAX_JUMPS: usize = 16;
/// How long it listens for someone else's answer before taking the name, asking twice.
const PROBE: Duration = Duration::from_millis(1200);
/// And how often it looks again, in case the computer or another machine has started answering.
const REPROBE: Duration = Duration::from_secs(60);
const POLL: Duration = Duration::from_millis(200);
/// The most answers in one second. A flood of questions can't be turned into a flood of answers.
const MAX_PER_SECOND: u32 = 20;

/// This computer's address on a network, with the network's mask.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Interface {
    pub address: Ipv4Addr,
    pub netmask: Ipv4Addr,
}

impl Interface {
    pub fn holds(&self, other: Ipv4Addr) -> bool {
        u32::from(self.address) & u32::from(self.netmask) == u32::from(other) & u32::from(self.netmask)
    }
}

/// The private networks this computer is on, without those of containers, virtual machines and tunnels.
pub fn private_interfaces(adapters: impl IntoIterator<Item = (String, Ipv4Addr, Ipv4Addr)>) -> Vec<Interface> {
    adapters.into_iter()
        .filter(|(name, ip, _)| ip.is_private() && !crate::net::is_virtual_interface(name) && !crate::net::looks_like_vpn_interface(name))
        .map(|(_, address, netmask)| Interface { address, netmask })
        .collect()
}

pub fn system_interfaces() -> Vec<Interface> {
    let adapters = if_addrs::get_if_addrs().unwrap_or_default();
    private_interfaces(adapters.into_iter().filter_map(|i| match i.addr {
        if_addrs::IfAddr::V4(v4) => Some((i.name, v4.ip, v4.netmask)),
        if_addrs::IfAddr::V6(_) => None,
    }))
}

/// Whether an address is one of this computer's.
fn is_ours(from: IpAddr) -> bool {
    if_addrs::get_if_addrs().unwrap_or_default().iter().any(|i| i.ip() == from)
}

// ── Messages ────────────────────────────────────────────────────────────────

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Question {
    pub name: String,
    pub kind: u16,
    pub unicast: bool,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Record {
    pub name: String,
    pub kind: u16,
    pub class: u16,
    /// Seconds it may be kept for. 0 says goodbye.
    pub ttl: u32,
    pub data: Vec<u8>,
    /// The name a PTR record points to.
    pub ptr: Option<String>,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Message {
    pub id: u16,
    pub response: bool,
    pub questions: Vec<Question>,
    pub answers: Vec<Record>,
    /// What an asker says it will answer with.
    pub authority: Vec<Record>,
}

fn u16_at(data: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(data.get(at..at + 2)?.try_into().ok()?))
}

/// The name at `at`, following compression pointers, and where what comes after it starts.
fn name_at(data: &[u8], mut at: usize) -> Option<(String, usize)> {
    let (mut name, mut jumps, mut after) = (String::new(), 0, None);
    loop {
        let len = *data.get(at)? as usize;
        match len {
            0 => return Some((name, after.unwrap_or(at + 1))),
            1..=63 => {
                let label = std::str::from_utf8(data.get(at + 1..at + 1 + len)?).ok()?;
                if !name.is_empty() {
                    name.push('.');
                }
                name.push_str(label);
                if name.len() > 255 {
                    return None;
                }
                at += 1 + len;
            }
            192.. => {
                jumps += 1;
                if jumps > MAX_JUMPS {
                    return None;
                }
                after.get_or_insert(at + 2);
                at = usize::from(u16_at(data, at)? & 0x3fff);
            }
            _ => return None,
        }
    }
}

/// The record at `at`, and where the next one starts.
fn record_at(data: &[u8], at: usize) -> Option<(Record, usize)> {
    let (name, next) = name_at(data, at)?;
    let (kind, class) = (u16_at(data, next)?, u16_at(data, next + 2)?);
    let ttl = u32::from(u16_at(data, next + 4)?) << 16 | u32::from(u16_at(data, next + 6)?);
    let len = usize::from(u16_at(data, next + 8)?);
    let rdata = data.get(next + 10..next + 10 + len)?.to_vec();
    let ptr = if kind == PTR { Some(name_at(data, next + 10)?.0) } else { None };
    Some((Record { name, kind, class, ttl, data: rdata, ptr }, next + 10 + len))
}

pub fn parse(data: &[u8]) -> Option<Message> {
    if data.len() > MAX_MESSAGE {
        return None;
    }
    let (id, flags) = (u16_at(data, 0)?, u16_at(data, 2)?);
    let (questions, answers, authority) = (usize::from(u16_at(data, 4)?), usize::from(u16_at(data, 6)?), usize::from(u16_at(data, 8)?));
    let mut out = Message { id, response: flags & TOP_BIT != 0, ..Message::default() };
    let mut at = 12;
    for _ in 0..questions.min(MAX_RECORDS) {
        let (name, next) = name_at(data, at)?;
        let (kind, class) = (u16_at(data, next)?, u16_at(data, next + 2)?);
        out.questions.push(Question { name, kind, unicast: class & TOP_BIT != 0 });
        at = next + 4;
    }
    // Past the most believed the next section can't be found
    for i in 0..(answers + authority).min(MAX_RECORDS) {
        let (record, next) = record_at(data, at)?;
        if i < answers { &mut out.answers } else { &mut out.authority }.push(record);
        at = next;
    }
    Some(out)
}

fn put_name(out: &mut Vec<u8>, name: &str) {
    for label in name.split('.').filter(|l| !l.is_empty()) {
        out.push(label.len().min(63) as u8);
        out.extend(label.bytes().take(63));
    }
    out.push(0);
}

pub fn query(id: u16, name: &str, kind: u16) -> Vec<u8> {
    let mut out = Vec::new();
    for field in [id, 0x0100, 1, 0, 0, 0] {
        out.extend(field.to_be_bytes());
    }
    put_name(&mut out, name);
    out.extend(kind.to_be_bytes());
    out.extend(CLASS_IN.to_be_bytes());
    out
}

fn put_address(out: &mut Vec<u8>, name: &str, class: u16, ttl: u32, address: Ipv4Addr) {
    put_name(out, name);
    out.extend(A.to_be_bytes());
    out.extend(class.to_be_bytes());
    out.extend(ttl.to_be_bytes());
    out.extend(4u16.to_be_bytes());
    out.extend(address.octets());
}

/// A question for whoever has the name, saying what we would answer with: two asking at once settle it by that (RFC 6762 8.2).
pub fn probe(name: &str, addresses: &[Ipv4Addr]) -> Vec<u8> {
    let addresses = &addresses[..addresses.len().min(MAX_RECORDS)];
    let mut out = query(0, name, ANY);
    out[9] = addresses.len() as u8; // that many records of authority
    for address in addresses {
        put_address(&mut out, name, CLASS_IN, 120, *address);
    }
    out
}

/// An answer that `name` is at `address`. An old-style resolver (one asking from another port) gets its id and question back with
/// a short life. Everyone else gets the usual mDNS answer.
fn answer(id: u16, name: &str, address: Ipv4Addr, legacy: bool) -> Vec<u8> {
    let mut out = Vec::new();
    for field in [if legacy { id } else { 0 }, 0x8400, u16::from(legacy), 1, 0, 0] {
        out.extend(field.to_be_bytes());
    }
    if legacy {
        put_name(&mut out, name);
        out.extend(A.to_be_bytes());
        out.extend(CLASS_IN.to_be_bytes());
    }
    put_address(&mut out, name, if legacy { CLASS_IN } else { CLASS_IN | TOP_BIT }, if legacy { 10 } else { 120 }, address);
    out
}

/// What to send back for a message from `from`: the bytes, where to and the address to send it out of. Nothing unless it asks
/// for the name's address from one of the private networks.
pub fn reply(data: &[u8], from: SocketAddr, name: &str, interfaces: &[Interface]) -> Option<(Vec<u8>, SocketAddr, Ipv4Addr)> {
    let SocketAddr::V4(from) = from else { return None };
    let on = interfaces.iter().find(|i| i.holds(*from.ip()))?;
    let message = parse(data)?;
    if message.response {
        return None;
    }
    let asked = message.questions.iter().find(|q| q.name.eq_ignore_ascii_case(name) && (q.kind == A || q.kind == ANY))?;
    let legacy = from.port() != PORT;
    let to = if legacy || asked.unicast { SocketAddr::V4(from) } else { SocketAddr::V4(SocketAddrV4::new(GROUP, PORT)) };
    Some((answer(message.id, name, on.address, legacy), to, on.address))
}

/// The network another mDNS speaker is on, None for anything that didn't come from one of ours on the mDNS port.
fn peer_on(from: SocketAddr, interfaces: &[Interface]) -> Option<&Interface> {
    let SocketAddr::V4(from) = from else { return None };
    interfaces.iter().find(|i| from.port() == PORT && i.holds(*from.ip()))
}

/// Whether this is someone on these networks answering with an address for the name, not saying goodbye to it (RFC 6762 6 and 10.1).
fn answers_for(data: &[u8], from: SocketAddr, name: &str, interfaces: &[Interface]) -> bool {
    peer_on(from, interfaces).is_some() && parse(data).is_some_and(|m| m.response
        && m.answers.iter().any(|r| matches!(r.kind, A | AAAA) && r.class & !TOP_BIT == CLASS_IN && r.ttl > 0 && r.name.eq_ignore_ascii_case(name)))
}

/// Whether this is someone else asking for the name at the same time whose addresses sort after ours: it's theirs. A question
/// lists all of its sender's addresses, so both compare the same two lists on every network they share and one of them wins.
fn outranked(data: &[u8], from: SocketAddr, name: &str, interfaces: &[Interface]) -> bool {
    if peer_on(from, interfaces).is_none() {
        return false;
    }
    let Some(message) = parse(data).filter(|m| !m.response) else { return false };
    let mut theirs: Vec<_> = message.authority.iter().filter(|r| r.name.eq_ignore_ascii_case(name))
        .map(|r| (r.class & !TOP_BIT, r.kind, r.data.clone())).collect();
    let mut ours: Vec<_> = interfaces.iter().map(|i| (CLASS_IN, A, i.address.octets().to_vec())).collect();
    theirs.sort();
    ours.sort();
    !theirs.is_empty() && theirs > ours
}

// ── The responder ───────────────────────────────────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Looking,
    Answering,
    /// The computer answers to the name itself.
    Computer,
    /// Another machine does.
    Taken,
}

fn state_of(n: u8) -> State {
    [State::Looking, State::Answering, State::Computer, State::Taken][usize::from(n.min(3))]
}

/// What it does after asking, from who answered.
pub fn verdict(local: bool, other: bool) -> State {
    match (other, local) {
        (true, _) => State::Taken,
        (false, true) => State::Computer,
        (false, false) => State::Answering,
    }
}

/// Answers for a `.local` name on its own thread until dropped.
pub struct Responder {
    stop: Arc<AtomicBool>,
    state: Arc<AtomicU8>,
}

impl Responder {
    /// None where the mDNS port can't be shared. `changed` is told when the state moves.
    pub fn start(name: String, changed: impl Fn() + Send + 'static) -> Option<Responder> {
        let socket = match open() {
            Ok(socket) => socket,
            Err(e) => {
                log::warn!("Browser camera: can't answer for this computer's name: {e}");
                return None;
            }
        };
        let (stop, state) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicU8::new(0)));
        let (stopped, shown) = (stop.clone(), state.clone());
        std::thread::Builder::new().name("mdns-name".into()).spawn(move || run(&socket, &name, &stopped, &shown, &changed)).ok()?;
        Some(Responder { stop, state })
    }

    pub fn state(&self) -> State {
        state_of(self.state.load(Ordering::SeqCst))
    }
}

impl Drop for Responder {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

fn open() -> io::Result<UdpSocket> {
    let socket = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    socket.set_reuse_address(true)?;
    #[cfg(unix)]
    socket.set_reuse_port(true)?;
    socket.bind(&SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, PORT)).into())?;
    socket.set_multicast_loop_v4(true)?;
    socket.set_multicast_ttl_v4(255)?;
    socket.set_nonblocking(true)?;
    Ok(socket.into())
}

fn send(socket: &UdpSocket, data: &[u8], to: SocketAddr, out_of: Ipv4Addr) {
    // Best effort: a network that just went away refuses
    let _ = socket2::SockRef::from(socket).set_multicast_if_v4(&out_of);
    let _ = socket.send_to(data, to);
}

fn run(socket: &UdpSocket, name: &str, stop: &AtomicBool, state: &AtomicU8, changed: &dyn Fn()) {
    let group = SocketAddr::V4(SocketAddrV4::new(GROUP, PORT));
    let mut buf = vec![0u8; MAX_MESSAGE];
    let mut joined: Vec<Ipv4Addr> = Vec::new();
    let mut ask_at = Instant::now();
    // Announcements still to send, and when
    let (mut announce, mut announce_at) = (0u8, Instant::now());
    let mut listed = Instant::now();
    let mut interfaces = Vec::new();
    let (mut second, mut sent) = (Instant::now(), 0u32);
    // Answers it sent to the group and hasn't heard back yet: those aren't the computer's
    let mut echoes = 0usize;
    let mut respond = |data: &[u8], from: SocketAddr, interfaces: &[Interface]| -> bool {
        if second.elapsed() >= Duration::from_secs(1) {
            (second, sent) = (Instant::now(), 0);
        }
        if let Some((data, to, out_of)) = reply(data, from, name, interfaces).filter(|_| sent < MAX_PER_SECOND) {
            sent += 1;
            send(socket, &data, to, out_of);
            return to == group;
        }
        false
    };
    let answering = || state_of(state.load(Ordering::SeqCst)) == State::Answering;
    let set = |to: State| {
        let moved = state_of(state.swap(to as u8, Ordering::SeqCst)) != to;
        if moved {
            log::info!("Browser camera: this computer's .local name: {to:?}");
            changed();
        }
        moved
    };
    while !stop.load(Ordering::SeqCst) {
        if interfaces.is_empty() || listed.elapsed() >= Duration::from_secs(2) {
            (interfaces, listed) = (system_interfaces(), Instant::now());
        }
        let addresses: Vec<Ipv4Addr> = interfaces.iter().map(|i| i.address).collect();
        if addresses != joined {
            for address in joined.iter().filter(|a| !addresses.contains(a)) {
                let _ = socket.leave_multicast_v4(&GROUP, address);
            }
            for address in addresses.iter().filter(|a| !joined.contains(a)) {
                let _ = socket.join_multicast_v4(&GROUP, address);
            }
            joined = addresses;
            ask_at = Instant::now(); // another network, so ask again there
        }
        if joined.is_empty() {
            std::thread::sleep(POLL);
            continue;
        }
        if Instant::now() >= ask_at {
            // Quiet about a name it hasn't got while asking: any answer is someone else's
            let (mut local, mut other, mut lost) = (false, false, false);
            let started = Instant::now();
            let mut asked = 0;
            while started.elapsed() < PROBE && !lost && !stop.load(Ordering::SeqCst) {
                if asked < 2 && started.elapsed() >= PROBE / 3 * asked {
                    asked += 1;
                    for address in &joined {
                        send(socket, &probe(name, &joined), group, *address);
                    }
                }
                let Ok((n, from)) = crate::net::recv_within(socket, &mut buf, POLL) else { continue };
                let ours = is_ours(from.ip());
                if answers_for(&buf[..n], from, name, &interfaces) {
                    if ours && echoes > 0 {
                        echoes -= 1;
                    } else {
                        (local, other) = (local || ours, other || !ours);
                    }
                } else if !ours && answering() {
                    echoes += usize::from(respond(&buf[..n], from, &interfaces)); // it has the name: whoever asks now is told
                } else if !ours {
                    lost = outranked(&buf[..n], from, name, &interfaces);
                }
            }
            echoes = 0; // none is that late
            if lost {
                // The other one has had it since then, if it's still there
                ask_at = Instant::now() + DEFER;
            } else {
                ask_at = Instant::now() + REPROBE;
                if set(verdict(local, other)) && answering() {
                    (announce, announce_at) = (2, Instant::now());
                }
            }
        }
        // Told unasked, twice a second apart (RFC 6762 8.3), for one that was asking at the same time and heard nothing yet
        if announce > 0 && answering() && Instant::now() >= announce_at {
            for i in &interfaces {
                send(socket, &answer(0, name, i.address, false), group, i.address);
            }
            echoes += interfaces.len();
            (announce, announce_at) = (announce - 1, announce_at + Duration::from_secs(1));
        }
        let Ok((n, from)) = crate::net::recv_within(socket, &mut buf, POLL) else { continue };
        if !answering() {
            continue;
        }
        if answers_for(&buf[..n], from, name, &interfaces) {
            // Another machine took it up since: it's theirs now
            if !is_ours(from.ip()) {
                set(State::Taken);
            } else {
                echoes = echoes.saturating_sub(1);
            }
            continue;
        }
        echoes += usize::from(respond(&buf[..n], from, &interfaces));
    }
}

#[cfg(test)]
#[path = "mdns_tests.rs"]
mod tests;
