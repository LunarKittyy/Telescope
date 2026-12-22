//! A stand-in for Moblin's Mobcam sender, sharing no code with the receiver. It does what Moblin's does: listens on
//! loopback, answers the computer's hello, starts an encoder for that connection (configuration, then a keyframe), sends
//! length-prefixed pictures without parameter sets in them, and stamps them in microseconds of capture time.

use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

/// Encoded pictures of one size, and the avcC or hvcC record that goes with them.
#[derive(Clone)]
pub(super) struct Video {
    pub size: (u16, u16),
    codec: u8,
    record: Vec<u8>,
    /// Access units with four-byte lengths and no parameter sets, and whether each is a keyframe.
    frames: Vec<(Vec<u8>, bool)>,
}

impl Video {
    /// None where this build's FFmpeg has no H.264 encoder.
    pub(super) fn encode(width: u16, height: u16) -> Option<Self> {
        let packets = telescope_media::test_h264_moving(30, width.into(), height.into(), 10, "high")?;
        let (mut sps, mut pps) = (Vec::new(), Vec::new());
        let frames = packets.iter().map(|packet| {
            let mut unit = Vec::new();
            let mut keyframe = false;
            for nal in nals(packet) {
                match nal[0] & 0x1f {
                    7 => sps = nal.to_vec(),
                    8 => pps = nal.to_vec(),
                    kind => {
                        keyframe |= kind == 5;
                        unit.extend_from_slice(&u32::try_from(nal.len()).unwrap().to_be_bytes());
                        unit.extend_from_slice(nal);
                    }
                }
            }
            (unit, keyframe)
        }).collect();
        let mut record = vec![1, sps[1], sps[2], sps[3], 0xff, 0xe1];
        record.extend_from_slice(&u16::try_from(sps.len()).unwrap().to_be_bytes());
        record.extend_from_slice(&sps);
        record.push(1);
        record.extend_from_slice(&u16::try_from(pps.len()).unwrap().to_be_bytes());
        record.extend_from_slice(&pps);
        Some(Self { size: (width, height), codec: 0, record, frames })
    }

    /// The same in H.265.
    pub(super) fn encode_h265(width: u16, height: u16) -> Option<Self> {
        let greys: Vec<u8> = (0..30).map(|n| 60 + n * 5).collect();
        let packets = telescope_media::test_h265(&greys, width.into(), height.into(), 10)?;
        let mut sets = std::collections::BTreeMap::new();
        let frames = packets.iter().map(|packet| {
            let (mut unit, mut keyframe) = (Vec::new(), false);
            for nal in nals(packet) {
                match nal[0] >> 1 {
                    kind @ 32..=34 => {
                        sets.insert(kind, nal.to_vec());
                    }
                    kind => {
                        keyframe |= (16..=21).contains(&kind);
                        unit.extend_from_slice(&u32::try_from(nal.len()).unwrap().to_be_bytes());
                        unit.extend_from_slice(nal);
                    }
                }
            }
            (unit, keyframe)
        }).collect();
        Some(Self { size: (width, height), codec: 1, record: hvcc(&sets.into_iter().collect::<Vec<_>>()), frames })
    }
}

/// An hvcC record with one array for each parameter set.
fn hvcc(sets: &[(u8, Vec<u8>)]) -> Vec<u8> {
    let mut record = vec![0; 23];
    (record[0], record[21], record[22]) = (1, 3, sets.len() as u8);
    for (kind, set) in sets {
        record.extend_from_slice(&[0x80 | kind, 0, 1]);
        record.extend_from_slice(&u16::try_from(set.len()).unwrap().to_be_bytes());
        record.extend_from_slice(set);
    }
    record
}

fn nals(data: &[u8]) -> Vec<&[u8]> {
    let starts: Vec<usize> = (0..data.len().saturating_sub(2)).filter(|&i| data[i..i + 3] == [0, 0, 1]).collect();
    starts.iter().enumerate().map(|(n, &at)| {
        let mut end = starts.get(n + 1).copied().unwrap_or(data.len());
        while data[end - 1] == 0 {
            end -= 1;
        }
        &data[at + 3..end]
    }).collect()
}

/// An hvcC record with the sequence parameter set of a 10-bit stream.
pub(super) const TEN_BITS: &[u8] = &[1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 3, 1, 161, 0, 1, 0, 43, 66, 1, 1, 2, 32, 0, 0, 3, 0, 144, 0, 0, 3, 0, 0, 3, 0, 93, 160, 2, 128, 128, 45, 19, 101, 149, 149, 41, 48, 188, 5, 160, 32, 0, 0, 3, 0, 32, 0, 0, 3, 3, 193];

pub(super) fn message(kind: u8, payload: &[u8]) -> Vec<u8> {
    let mut bytes = vec![kind];
    bytes.extend_from_slice(&u32::try_from(payload.len()).unwrap().to_be_bytes());
    bytes.extend_from_slice(payload);
    bytes
}

fn counted(head: &[u8], rest: &[u8]) -> Vec<u8> {
    [head, &u32::try_from(rest.len()).unwrap().to_be_bytes(), rest].concat()
}

pub(super) fn hello() -> Vec<u8> {
    message(2, &counted(&[1], br#"{"name":"Fake phone","version":"0"}"#))
}

pub(super) fn config(codec: u8, size: (u16, u16), record: &[u8]) -> Vec<u8> {
    let head = [&[codec][..], &size.0.to_be_bytes(), &size.1.to_be_bytes()].concat();
    message(3, &counted(&head, record))
}

/// Microseconds between pictures at 30 fps.
pub(super) const FRAME_US: u64 = 33_333;

/// The phone's clock has been running for a while, so the first picture isn't at zero.
pub(super) const CLOCK_US: u64 = 5_000_000_000;

fn frame(number: u64, unit: &[u8], keyframe: bool) -> Vec<u8> {
    frame_at(CLOCK_US + number * FRAME_US, unit, keyframe)
}

pub(super) fn frame_at(captured_us: u64, unit: &[u8], keyframe: bool) -> Vec<u8> {
    message(4, &[&captured_us.to_be_bytes()[..], &[u8::from(keyframe)], unit].concat())
}

/// An AAC configuration and a frame of it, which the receiver has to step over.
fn audio() -> Vec<u8> {
    let config = counted(&[0, 0, 0, 0xbb, 0x80, 2], &[0x11, 0x90]);
    [message(5, &config), message(6, &[0; 40])].concat()
}

pub(super) struct FakePhone {
    stopped: Arc<AtomicBool>,
    client: Arc<Mutex<Option<TcpStream>>>,
    /// What to send; a test changes it mid-stream.
    pub video: Arc<Mutex<Video>>,
    /// The port it listens on, chosen by the system when it started.
    pub port: u16,
    thread: Option<thread::JoinHandle<()>>,
}

impl FakePhone {
    /// Listens on a free port and streams to one computer after another until dropped.
    pub(super) fn start(video: Video) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).unwrap();
        let stopped = Arc::new(AtomicBool::new(false));
        let client = Arc::new(Mutex::new(None));
        let video = Arc::new(Mutex::new(video));
        let thread = {
            let (stopped, client, video) = (stopped.clone(), client.clone(), video.clone());
            thread::spawn(move || {
                while !stopped.load(Ordering::Relaxed) {
                    let Ok((socket, _)) = listener.accept() else {
                        thread::sleep(Duration::from_millis(5));
                        continue;
                    };
                    socket.set_nonblocking(false).unwrap();
                    *client.lock().unwrap() = Some(socket.try_clone().unwrap());
                    // Ends when the computer goes away
                    let _ = stream(socket, &video, &stopped);
                }
            })
        };
        Self { stopped, client, video, port, thread: Some(thread) }
    }
}

/// Like the app being closed: the connection is cut without a goodbye and the port stops listening.
impl Drop for FakePhone {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::Relaxed);
        if let Some(client) = self.client.lock().unwrap().take() {
            let _ = client.shutdown(Shutdown::Both);
        }
        if let Some(thread) = self.thread.take() {
            thread.join().unwrap();
        }
    }
}

fn stream(mut socket: TcpStream, video: &Mutex<Video>, stopped: &AtomicBool) -> std::io::Result<()> {
    socket.set_read_timeout(Some(Duration::from_secs(5)))?;
    let mut said = [0; 6];
    socket.read_exact(&mut said)?;
    if said != [1, 0, 0, 0, 1, 1] {
        return Ok(());
    }
    socket.write_all(&hello())?;
    let mut sent_record = Vec::new();
    for number in 0.. {
        if stopped.load(Ordering::Relaxed) {
            break;
        }
        let mut bytes = Vec::new();
        {
            let video = video.lock().unwrap();
            if video.record != sent_record {
                sent_record.clone_from(&video.record);
                bytes = config(video.codec, video.size, &video.record);
                bytes.extend(audio());
            }
            let (unit, keyframe) = &video.frames[usize::try_from(number).unwrap() % video.frames.len()];
            bytes.extend(frame(number, unit, *keyframe));
        }
        socket.write_all(&bytes)?;
        thread::sleep(Duration::from_micros(FRAME_US));
    }
    Ok(())
}
