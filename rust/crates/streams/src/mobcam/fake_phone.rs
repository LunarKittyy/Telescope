//! A stand-in for Moblin's Mobcam sender, sharing no code with the receiver. It does what Moblin's does: listens on
//! loopback, answers the computer's hello, starts an encoder for that connection (configuration, then a keyframe), sends
//! length-prefixed pictures without parameter sets in them, and stamps them in microseconds of capture time. Its sound goes out as each
//! packet is full, on the same clock, which is before the picture of that moment has been encoded.

use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

/// Encoded pictures of one size, and the avcC record that goes with them.
#[derive(Clone)]
pub(super) struct Video {
    pub size: (u16, u16),
    record: Vec<u8>,
    /// Access units with four-byte lengths and no parameter sets, and whether each is a keyframe.
    frames: Vec<(Vec<u8>, bool)>,
}

impl Video {
    /// None where this build's FFmpeg has no H.264 encoder.
    pub(super) fn encode(width: u16, height: u16) -> Option<Self> {
        Some(Self::of(width, height, &telescope_media::test_h264_moving(30, width.into(), height.into(), 10, "high")?))
    }

    /// `flashes` of them evenly over `frames` frames, each two or three frames long and a shade darker than the last, and black otherwise.
    pub(super) fn flashes(size: (u16, u16), frames: usize, flashes: usize) -> Option<Self> {
        let apart = frames / flashes;
        let greys: Vec<u8> = (0..frames).map(|n| if n % apart < (apart / 2).min(3) { 255 - SHADE * (n / apart) as u8 } else { 0 }).collect();
        Some(Self::of(size.0, size.1, &telescope_media::test_h264(&greys, size.0.into(), size.1.into(), 10, false)?))
    }

    fn of(width: u16, height: u16, packets: &[Vec<u8>]) -> Self {
        let (mut sps, mut pps) = (Vec::new(), Vec::new());
        let frames = packets.iter().map(|packet| {
            let mut unit = Vec::new();
            let mut keyframe = false;
            for nal in nals(packet) {
                match nal[0] & 0x1f {
                    7 => sps = nal.to_vec(),
                    8 => pps = nal.to_vec(),
                    // A delimiter
                    9 => {}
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
        Self { size: (width, height), record, frames }
    }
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

/// A loop of encoded sound, with what its configuration says.
#[derive(Clone)]
pub(super) struct Audio {
    codec: u8,
    record: Vec<u8>,
    packets: Vec<Vec<u8>>,
    /// Samples in each packet.
    samples: u64,
}

/// How much darker each flash is than the one before it.
pub(super) const SHADE: u8 = 16;

/// The pitch of the beep that goes with a flash, in Hz.
pub(super) fn pitch(flash: usize) -> f64 {
    800.0 + 400.0 * flash as f64
}

/// How loud the hum is, from 0 to 1.
pub(super) const HUM: f64 = 0.03;

/// Flashes that beep, in loops of about a second that hold a whole number of pictures and of packets, over a steady hum or a little noise. Each of a
/// loop's `flashes` has a beep of its own, so a late one isn't taken for the next. None where this build's FFmpeg can't make them.
pub(super) fn clip(aac: bool, hum: bool, flashes: usize) -> Option<(Video, Audio)> {
    let (samples, frames) = if aac { (1024, 32) } else { (960, 30) };
    let count = 50;
    let apart = count * samples / flashes;
    let sample = |n: usize| {
        let noise = (n.wrapping_mul(7919) % 1000) as f64 / 1000.0 - 0.5;
        let (flash, into) = (n / apart % flashes, n % apart);
        let beep = if into < (apart / 2).min(4800) { (into as f64 * std::f64::consts::TAU * pitch(flash) / 48_000.0).sin() * 0.6 } else { 0.0 };
        beep + if hum { (n as f64 * std::f64::consts::TAU / 128.0).sin() * HUM } else { noise * 0.02 }
    };
    // The second time around, so the loop's end leads into its start
    let (mut packets, header) = telescope_media::test_sound(aac, 2 * count, &sample)?;
    packets.drain(..count);
    let record = if aac { header } else { [&b"OpusHead"[..], &[1, 2, 0, 0], &48_000u32.to_le_bytes(), &[0, 0, 0]].concat() };
    Some((Video::flashes((320, 240), frames, flashes)?, Audio { codec: u8::from(!aac), record, packets, samples: samples as u64 }))
}

/// How the phone's pictures and sound come out.
#[derive(Clone, Copy, Default)]
pub(super) struct Timing {
    /// From a picture being taken to it being encoded.
    pub encoding: Duration,
    /// How much faster the microphone's clock runs than the camera's, in parts per million.
    pub fast_ppm: u64,
}

/// Microseconds between pictures at 30 fps.
pub(super) const FRAME_US: u64 = 33_333;

/// The phone's clock has been running for a while, so the first picture isn't at zero.
pub(super) const CLOCK_US: u64 = 5_000_000_000;

pub(super) fn frame_at(captured_us: u64, unit: &[u8], keyframe: bool) -> Vec<u8> {
    message(4, &[&captured_us.to_be_bytes()[..], &[u8::from(keyframe)], unit].concat())
}

pub(super) fn audio_config(codec: u8, record: &[u8]) -> Vec<u8> {
    message(5, &counted(&[&[codec][..], &48_000u32.to_be_bytes(), &[2]].concat(), record))
}

pub(super) fn audio_at(captured_us: u64, packet: &[u8]) -> Vec<u8> {
    message(6, &[&captured_us.to_be_bytes()[..], packet].concat())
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
        Self::start_with(video, None, Timing::default())
    }

    pub(super) fn start_with(video: Video, audio: Option<Audio>, timing: Timing) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).unwrap();
        let stopped = Arc::new(AtomicBool::new(false));
        let client = Arc::new(Mutex::new(None));
        let video = Arc::new(Mutex::new(video));
        let thread = {
            let (stopped, client, video) = (stopped.clone(), client.clone(), video.clone());
            thread::spawn(move || {
                let began = Instant::now();
                while !stopped.load(Ordering::Relaxed) {
                    let Ok((socket, _)) = listener.accept() else {
                        thread::sleep(Duration::from_millis(5));
                        continue;
                    };
                    socket.set_nonblocking(false).unwrap();
                    *client.lock().unwrap() = Some(socket.try_clone().unwrap());
                    // Ends when the computer goes away
                    let _ = stream(socket, &video, audio.as_ref(), timing, began, &stopped);
                }
            })
        };
        Self { stopped, client, video, port, thread: Some(thread) }
    }

    /// Like the cable being pulled: the connection is gone and the app goes on listening.
    pub(super) fn cut(&self) {
        if let Some(client) = self.client.lock().unwrap().take() {
            let _ = client.shutdown(Shutdown::Both);
        }
    }
}

/// Like the app being closed: the connection is cut without a goodbye and the port stops listening.
impl Drop for FakePhone {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::Relaxed);
        self.cut();
        if let Some(thread) = self.thread.take() {
            thread.join().unwrap();
        }
    }
}

fn stream(mut socket: TcpStream, video: &Mutex<Video>, audio: Option<&Audio>, timing: Timing, began: Instant, stopped: &AtomicBool) -> std::io::Result<()> {
    socket.set_read_timeout(Some(Duration::from_secs(5)))?;
    let mut said = [0; 6];
    socket.read_exact(&mut said)?;
    if said != [1, 0, 0, 0, 1, 1] {
        return Ok(());
    }
    socket.write_all(&hello())?;
    let taken = |picture: u64| Duration::from_micros(picture * 1_000_000 / 30);
    let recorded = |packet: u64| {
        let samples = audio.map_or(0, |audio| audio.samples);
        Duration::from_nanos(packet * samples * 1_000_000_000 / 48_000 * 1_000_000 / (1_000_000 + timing.fast_ppm))
    };
    let stamp = |captured: Duration| CLOCK_US + captured.as_micros() as u64;
    // The encoders start with the connection, at a keyframe and at the next packet
    let now = began.elapsed();
    let keyframe = |&n: &u64| {
        let frames = &video.lock().unwrap().frames;
        taken(n) >= now && frames[n as usize % frames.len()].1
    };
    let mut picture = (now.as_millis() as u64 * 30 / 1000..).find(keyframe).unwrap();
    let mut packet = audio.map(|_| (0..).find(|&n| recorded(n) >= now).unwrap());
    let (mut sent_record, mut sound_configured) = (Vec::new(), false);
    while !stopped.load(Ordering::Relaxed) {
        let picture_out = taken(picture) + timing.encoding;
        // A packet can leave once its last sample is in
        let next = packet.zip(audio).map(|(n, audio)| (n, audio, recorded(n + 1))).filter(|&(.., out)| out < picture_out);
        let out = next.map_or(picture_out, |(.., out)| out);
        thread::sleep(out.saturating_sub(began.elapsed()));
        let mut bytes = Vec::new();
        if let Some((n, audio, _)) = next {
            if !std::mem::replace(&mut sound_configured, true) {
                bytes = audio_config(audio.codec, &audio.record);
            }
            bytes.extend(audio_at(stamp(recorded(n)), &audio.packets[n as usize % audio.packets.len()]));
            packet = Some(n + 1);
        } else {
            let video = video.lock().unwrap();
            if video.record != sent_record {
                let first = sent_record.is_empty();
                sent_record.clone_from(&video.record);
                bytes = config(0, video.size, &video.record);
                if !first {
                    // Another size takes another encoder, and the camera a moment
                    picture = (picture + 9..).find(|&n| video.frames[n as usize % video.frames.len()].1).unwrap();
                    socket.write_all(&bytes)?;
                    continue;
                }
            }
            let (unit, keyframe) = &video.frames[picture as usize % video.frames.len()];
            bytes.extend(frame_at(stamp(taken(picture)), unit, *keyframe));
            picture += 1;
        }
        socket.write_all(&bytes)?;
    }
    Ok(())
}
