//! Takes RTMP senders for FFmpeg, which reads each one over loopback, and limits how much of a stream may sit there in unfinished packets.

use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, Shutdown, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use telescope_core::media::NetworkNotes;

/// What packets that have begun and not ended may add up to. A sender interleaves a picture with some sound.
const MAX_UNFINISHED: usize = 2 * crate::netfeed::MAX_PACKET;
/// The version byte and two blocks both sides begin with.
const HANDSHAKE: usize = 1 + 2 * 1536;
/// The size of a chunk until the sender sets another.
const FIRST_CHUNK_SIZE: usize = 128;
/// The packet kind that sets the chunk size.
const SET_CHUNK_SIZE: u8 = 1;
/// How often waiting for a sender looks for one.
const LOOK_AGAIN: Duration = Duration::from_millis(100);
/// Until FFmpeg is asked again whether it listens yet.
const KNOCK_AGAIN: Duration = Duration::from_millis(5);
/// The longest a read or write waits before it looks whether FFmpeg is still there.
const QUIET: Duration = Duration::from_secs(1);
/// A sender that takes none of FFmpeg's few answers for this long is gone.
const ANSWER_TIME: Duration = Duration::from_secs(5);

/// The packet a channel carries, or carried last.
#[derive(Default)]
struct Channel {
    size: usize,
    kind: u8,
    /// Its time takes four more bytes, repeated in each of its chunks.
    long_time: bool,
    open: bool,
    got: usize,
    start: [u8; 4],
}

/// A chunk's header: its channel and what it says anew about the packet.
struct Header {
    channel: u32,
    size_and_kind: Option<(usize, u8)>,
    long_time: bool,
}

/// Follows a sender's bytes the way FFmpeg's reader does.
struct Meter {
    channels: HashMap<u32, Channel>,
    chunk_size: usize,
    unfinished: usize,
    header: Vec<u8>,
    /// Bytes until the next header, and the channel and kind of the packet they belong to (none for the handshake).
    left: usize,
    current: Option<(u32, u8)>,
}

impl Meter {
    fn new() -> Meter {
        Meter { channels: HashMap::new(), chunk_size: FIRST_CHUNK_SIZE, unfinished: 0, header: Vec::new(), left: HANDSHAKE, current: None }
    }

    /// Takes in the next bytes; false when the stream breaks the protocol or goes over the limit.
    fn take(&mut self, mut data: &[u8]) -> bool {
        while !data.is_empty() {
            if self.left == 0 {
                self.header.push(data[0]);
                data = &data[1..];
                let Some(header) = self.whole_header() else { continue };
                self.header.clear();
                if !self.begin(header) {
                    return false;
                }
            } else {
                let (now, rest) = data.split_at(self.left.min(data.len()));
                data = rest;
                self.left -= now.len();
                if let Some(channel) = self.current.and_then(|(id, _)| self.channels.get_mut(&id)) {
                    for (to, from) in channel.start.iter_mut().skip(channel.got).zip(now) {
                        *to = *from;
                    }
                    channel.got += now.len();
                }
            }
            if self.left == 0 && !self.end() {
                return false;
            }
        }
        true
    }

    /// The header read so far, once all of it is there.
    fn whole_header(&self) -> Option<Header> {
        let (&first, rest) = self.header.split_first()?;
        let (channel, rest) = match first & 0x3f {
            0 => (u32::from(*rest.first()?) + 64, &rest[1..]),
            1 => (u32::from(u16::from_le_bytes([*rest.first()?, *rest.get(1)?])) + 64, &rest[2..]),
            channel => (u32::from(channel), rest),
        };
        let length = [11, 7, 3, 0][usize::from(first >> 6)];
        let fields = rest.get(..length)?;
        let long_time = if length == 0 { self.channels.get(&channel).is_some_and(|c| c.long_time) } else { fields[..3] == [0xff; 3] };
        if long_time && rest.len() < length + 4 {
            return None;
        }
        let size_and_kind = (length >= 7).then(|| (u32::from_be_bytes([0, fields[3], fields[4], fields[5]]) as usize, fields[6]));
        Some(Header { channel, size_and_kind, long_time })
    }

    fn begin(&mut self, header: Header) -> bool {
        let channel = self.channels.entry(header.channel).or_default();
        let (size, kind) = header.size_and_kind.unwrap_or((channel.size, channel.kind));
        // FFmpeg takes a kind that changes within a packet for the chunk after it
        let kind_now = if channel.open { channel.kind } else { kind };
        if !channel.open {
            *channel = Channel { size, long_time: header.long_time, open: true, ..Channel::default() };
            self.unfinished += size;
        } else if size != channel.size {
            return false;
        }
        channel.kind = kind;
        self.left = (size - channel.got).min(self.chunk_size);
        self.current = Some((header.channel, kind_now));
        self.unfinished <= MAX_UNFINISHED
    }

    /// A chunk is over, and its packet with it when that was the last one.
    fn end(&mut self) -> bool {
        let Some((id, kind)) = self.current.take() else { return true };
        let Some(channel) = self.channels.get_mut(&id).filter(|c| c.got == c.size) else { return true };
        channel.open = false;
        self.unfinished -= channel.size;
        if kind == SET_CHUNK_SIZE {
            let size = i32::from_be_bytes(channel.start);
            if channel.size < 4 || size <= 0 {
                return false;
            }
            self.chunk_size = size as usize;
        }
        true
    }
}

/// Waits for a sender that wasn't refused lately; None once `stopped` says so.
pub fn next_sender(listener: &TcpListener, stopped: impl Fn() -> bool, notes: &NetworkNotes) -> io::Result<Option<TcpStream>> {
    listener.set_nonblocking(true)?;
    while !stopped() {
        match listener.accept() {
            Ok((sender, from)) if !notes.refused(from.ip()) => {
                sender.set_nonblocking(false)?;
                return Ok(Some(sender));
            }
            Ok(_) => {}
            Err(_) => std::thread::sleep(LOOK_AGAIN),
        }
    }
    Ok(None)
}

/// Passes `sender` on to FFmpeg at `port` from threads of their own until either side ends or, before FFmpeg takes it, `over` is set.
pub fn pass_on(sender: TcpStream, port: u16, over: Arc<AtomicBool>, notes: NetworkNotes) -> io::Result<()> {
    std::thread::Builder::new().name("rtmp-in".into()).spawn(move || {
        let from = sender.peer_addr();
        if let Ok(false) = pass(&sender, port, &over) {
            telescope_core::diagnostics::events().add("INFO", "Network stream: the sender went over the memory limit");
            if let Ok(from) = from {
                notes.refuse(from.ip());
            }
        }
        let _ = sender.shutdown(Shutdown::Both);
    })?;
    Ok(())
}

/// False when the sender was cut off for what it sent.
fn pass(mut sender: &TcpStream, port: u16, over: &Arc<AtomicBool>) -> io::Result<bool> {
    let mut reader = loop {
        if over.load(Ordering::Acquire) {
            return Ok(true);
        }
        match TcpStream::connect((Ipv4Addr::LOCALHOST, port)) {
            Ok(reader) => break reader,
            Err(_) => std::thread::sleep(KNOCK_AGAIN),
        }
    };
    reader.set_nodelay(true)?;
    sender.set_nodelay(true)?;
    sender.set_read_timeout(Some(QUIET))?;
    sender.set_write_timeout(Some(ANSWER_TIME))?;
    let (mut answers, mut to, gone) = (reader.try_clone()?, sender.try_clone()?, over.clone());
    std::thread::Builder::new().name("rtmp-out".into()).spawn(move || {
        let _ = io::copy(&mut answers, &mut to);
        // Answers left unread would reset the connection and lose the stream's last pictures
        let _ = io::copy(&mut answers, &mut io::sink());
        gone.store(true, Ordering::Release);
        let _ = to.shutdown(Shutdown::Both);
    })?;
    let mut meter = Meter::new();
    let mut data = vec![0; 64 * 1024];
    let within = loop {
        match sender.read(&mut data) {
            Ok(0) => break true,
            Ok(count) if !meter.take(&data[..count]) => break false,
            Ok(count) => if reader.write_all(&data[..count]).is_err() { break true },
            Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut | io::ErrorKind::Interrupted) => if over.load(Ordering::Acquire) { break true },
            Err(_) => break true,
        }
    };
    let _ = reader.shutdown(Shutdown::Write);
    Ok(within)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chunk(format: u8, channel: u32, fields: &[u8], body: usize) -> Vec<u8> {
        let id = match channel {
            0..64 => vec![format << 6 | channel as u8],
            64..320 => vec![format << 6, (channel - 64) as u8],
            _ => [&[format << 6 | 1][..], &(channel as u16 - 64).to_le_bytes()].concat(),
        };
        [&id, fields, &vec![0x5a; body]].concat()
    }

    /// Time, size and kind, as the two longest headers have them.
    fn fields(time: u32, size: usize, kind: u8) -> Vec<u8> {
        [&time.to_be_bytes()[1..], &(size as u32).to_be_bytes()[1..], &[kind]].concat()
    }

    fn whole(channel: u32, size: usize, kind: u8, body: usize) -> Vec<u8> {
        chunk(0, channel, &[fields(0, size, kind), vec![0; 4]].concat(), body)
    }

    fn set_chunk_size(size: u32) -> Vec<u8> {
        [whole(2, 4, SET_CHUNK_SIZE, 0), size.to_be_bytes().to_vec()].concat()
    }

    /// Takes the handshake and `data` in pieces of `piece` bytes.
    fn metered(data: &[u8], piece: usize) -> (bool, Meter) {
        let mut meter = Meter::new();
        let all = [&[3; HANDSHAKE][..], data].concat();
        (all.chunks(piece).all(|part| meter.take(part)), meter)
    }

    #[test]
    fn a_big_stream_with_sound_between_its_chunks_is_followed_however_it_arrives() {
        let mut data = set_chunk_size(4096);
        for channel in [6, 100, 5000] {
            for _ in 0..4 {
                // 1.2 MB of picture with a time that takes four more bytes, and sound after its first chunk
                let time = [0, 1, 0, 0];
                data.extend(chunk(0, channel, &[fields(0xff_ffff, 1_200_000, 9), vec![0; 4], time.to_vec()].concat(), 4096));
                data.extend(whole(4, 300, 8, 300));
                data.extend(chunk(2, 4, &[0, 0, 20], 300));
                for left in (1..=1_200_000 - 4096usize).rev().step_by(4096) {
                    data.extend(chunk(3, channel, &time, left.min(4096)));
                }
            }
        }
        for piece in [1, 1460, 65536] {
            let (within, meter) = metered(&data, piece);
            assert!(within, "in pieces of {piece}");
            assert_eq!((meter.unfinished, meter.left, meter.header.len()), (0, 0, 0), "in pieces of {piece}");
        }
    }

    #[test]
    fn unfinished_packets_have_a_limit_and_nonsense_ends_the_stream() {
        let largest = 0xff_ffff;
        let begun = |count: u32| (0..count).flat_map(|n| whole(10 + n, largest, 9, 128)).collect::<Vec<_>>();
        assert!(metered(&begun(2), 1000).0);
        assert!(!metered(&begun(3), 1000).0);
        assert!(!metered(&set_chunk_size(0), 1000).0, "no chunk size");
        assert!(!metered(&[whole(5, 500, 9, 128), chunk(1, 5, &fields(0, 400, 9), 128)].concat(), 1000).0, "a size that changes on the way");
    }
}
