//! A network stream's sound next to its picture (H.264 and H.265), all the way from a sender to what an app hears: a local FFmpeg program sends a clip that
//! flashes and beeps at the same moment every two seconds. Skips where there's no `ffmpeg` program that can make one.
//! `TELESCOPE_SOUND_SECONDS` runs each for longer, to see whether the two drift apart.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream, UdpSocket};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};
use telescope_audio::worker::{AudioWorker, MicSink, OpenSink};
use telescope_core::audio::SourceAudio;
use telescope_core::media::{DecodeOptions, FrameReader, Media, NetworkStream};
use telescope_core::testing::{free_port, FakeHost};
use telescope_core::Plugin;
use telescope_media::{FfmpegMedia, TestStreams};
use telescope_streams::network::NetworkStreamPlugin;

const SOURCE: &str = "network:stream";
/// Seconds from one flash and beep to the next.
const EVERY: f64 = 2.0;

/// The system's ffmpeg program, with its own libraries even when the test is run against another FFmpeg build.
fn ffmpeg() -> Command {
    let mut command = Command::new("ffmpeg");
    command.env_remove("LD_LIBRARY_PATH");
    command
}

fn ready(protocol: &str) -> bool {
    ready_with("libx264", protocol)
}

fn ready_with(encoder: &str, protocol: &str) -> bool {
    let has = |list: &str, name: &str| {
        let out = ffmpeg().args(["-hide_banner", list]).stdin(Stdio::null()).output();
        out.is_ok_and(|out| String::from_utf8_lossy(&out.stdout).split_whitespace().any(|word| word == name))
    };
    let ready = has("-encoders", encoder) && has("-encoders", "libopus") && has("-protocols", protocol);
    if !ready {
        eprintln!("no ffmpeg program that can send {encoder} and Opus over {protocol}: skipped");
    }
    ready
}

fn flash() -> String {
    format!("color=black:s=320x240:r=30,drawbox=c=white:t=fill:enable='lt(mod(t,{EVERY}),0.1)'")
}

/// One flash in H.265 to send over and over: encoding it live takes a slow computer nearly all its time, and then the picture and all else come late.
fn h265_clip() -> &'static str {
    static CLIP: OnceLock<String> = OnceLock::new();
    CLIP.get_or_init(|| {
        let clip = telescope_core::testing::scratch_dir("stream-sound-h265").join("flash.mp4").to_string_lossy().into_owned();
        let made = ffmpeg().args(["-y", "-hide_banner", "-loglevel", "error", "-f", "lavfi", "-i", &flash(), "-t", &EVERY.to_string()]).args(&H265[2..])
            .arg(&clip).stdin(Stdio::null()).status().expect("ffmpeg starts");
        assert!(made.success(), "the clip can't be made");
        clip
    })
}

/// Sends the clip in real time to the outputs `output` maps it to.
fn sender(output: &[&str]) -> Child {
    let flash = flash();
    let beep = format!("aevalsrc='0.6*sin(2*PI*1000*t)*lt(mod(t,{EVERY}),0.1)+0.02*(random(0)-0.5)':s=48000");
    ffmpeg()
        .args(["-hide_banner", "-loglevel", "error", "-re"])
        .args(if output.contains(&"copy") { ["-stream_loop", "-1", "-i", h265_clip()] } else { ["-f", "lavfi", "-i", &flash] })
        .args(["-re", "-f", "lavfi", "-i", &beep]).args(output).stdin(Stdio::null()).stdout(Stdio::null()).spawn().expect("ffmpeg starts")
}

const VIDEO: [&str; 12] = ["-map", "0:v", "-c:v", "libx264", "-pix_fmt", "yuv420p", "-g", "15", "-preset", "ultrafast", "-tune", "zerolatency"];

/// The same in H.265.
const H265: [&str; 14] = ["-map", "0:v", "-c:v", "libx265", "-pix_fmt", "yuv420p", "-g", "15", "-preset", "ultrafast", "-tune", "zerolatency", "-x265-params", "log-level=none"];

/// The same encoded beforehand (h265_clip).
const H265_CLIP: [&str; 4] = ["-map", "0:v", "-c:v", "copy"];

/// Runs a sender until dropped, again when it ends (it may come up before Telescope listens).
struct Sending(Arc<AtomicBool>, Option<thread::JoinHandle<()>>);

impl Sending {
    fn to(output: Vec<String>) -> Sending {
        let done = Arc::new(AtomicBool::new(false));
        let stop = done.clone();
        Sending(done, Some(thread::spawn(move || {
            while !stop.load(Ordering::SeqCst) {
                let mut child = sender(&output.iter().map(String::as_str).collect::<Vec<_>>());
                while !stop.load(Ordering::SeqCst) && child.try_wait().is_ok_and(|end| end.is_none()) {
                    thread::sleep(Duration::from_millis(50));
                }
                let _ = child.kill();
                let _ = child.wait();
                thread::sleep(Duration::from_millis(100));
            }
        })))
    }
}

impl Drop for Sending {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
        if let Some(thread) = self.1.take() {
            let _ = thread.join();
        }
    }
}

/// Two UDP ports next to each other, for RTP and its RTCP.
fn port_pair() -> [UdpSocket; 2] {
    loop {
        let first = UdpSocket::bind("127.0.0.1:0").unwrap();
        let port = first.local_addr().unwrap().port();
        if port.is_multiple_of(2) {
            if let Ok(second) = UdpSocket::bind(("127.0.0.1", port + 1)) {
                return [first, second];
            }
        }
    }
}

/// The kind of RTCP packet that says which time an RTP timestamp stands for.
const SENDER_REPORT: u8 = 200;

fn number(packet: &[u8], at: usize) -> u32 {
    u32::from_be_bytes(packet[at..at + 4].try_into().unwrap())
}

/// Makes a sender report count time from the track's first packet, as a camera's one clock does. FFmpeg counts each track from when it got
/// round to starting it, a tenth of a second or more apart on a busy computer, and sound and picture stay that far apart for good.
fn on_one_clock(report: &mut [u8], first: u32, rate: i64) {
    let since = i64::from(number(report, 16).wrapping_sub(first).cast_signed());
    let time = (3_900_000_000_u64 << 32).wrapping_add_signed((since << 32) / rate);
    report[8..16].copy_from_slice(&time.to_be_bytes());
}

type Players = Arc<Mutex<Option<(TcpStream, Instant)>>>;

/// How a camera treats a request to set up its sound.
#[derive(Clone, Copy, PartialEq)]
enum Camera {
    Willing,
    RefusesSound,
    /// Its microphone takes a while: the sound starts this long after the picture.
    SoundLater(Duration),
    /// Drops this many connections, each at the first request that starts with this, as while it's busy with the one before.
    HangsUpAt(&'static str, usize),
}

/// A camera: passes a sender's RTP and RTCP on inside RTSP's TCP connection to whoever connects, for as long as the test runs.
fn camera(audio: &[&str], kind: Camera) -> (Sending, u16) {
    camera_with(&VIDEO, audio, kind)
}

fn camera_with(video: &[&str], audio: &[&str], kind: Camera) -> (Sending, u16) {
    let (video_ports, audio_ports) = (port_pair(), port_pair());
    let port = |pair: &[UdpSocket; 2]| pair[0].local_addr().unwrap().port();
    let sdp_file = telescope_core::testing::scratch_dir(&format!("stream-sound-{}", port(&video_ports))).join("clip.sdp");
    let (video_to, audio_to) = (format!("rtp://127.0.0.1:{}", port(&video_ports)), format!("rtp://127.0.0.1:{}", port(&audio_ports)));
    let mut output: Vec<&str> = video.to_vec();
    output.extend(["-f", "rtp", &video_to, "-map", "1:a"]);
    output.extend(audio);
    output.extend(["-f", "rtp", &audio_to, "-sdp_file", sdp_file.to_str().unwrap()]);
    let sending = Sending::to(output.into_iter().map(String::from).collect());

    // Who plays it, and since when
    let players: Players = Arc::default();
    let firsts: [Arc<OnceLock<u32>>; 2] = Default::default();
    for (channel, socket) in video_ports.into_iter().chain(audio_ports).enumerate() {
        let (players, first) = (players.clone(), firsts[channel / 2].clone());
        let rate = if channel < 2 { 90_000 } else if audio.contains(&"8000") { 8_000 } else { 48_000 };
        thread::spawn(move || {
            let mut packet = [0; 2048];
            while let Ok(size) = socket.recv(&mut packet) {
                if channel % 2 == 0 {
                    first.get_or_init(|| number(&packet, 4));
                } else if packet[1] == SENDER_REPORT {
                    let Some(first) = first.get() else { continue };
                    on_one_clock(&mut packet, *first, rate);
                }
                let mut player = players.lock().unwrap();
                if matches!((kind, &*player), (Camera::SoundLater(wait), Some((_, since))) if channel >= 2 && since.elapsed() < wait) {
                    continue;
                }
                let framed = [&[b'$', channel as u8][..], &(size as u16).to_be_bytes(), &packet[..size]].concat();
                if player.as_mut().is_some_and(|(to, _)| to.write_all(&framed).is_err()) {
                    *player = None;
                }
            }
        });
    }
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let at = listener.local_addr().unwrap().port();
    let hung_up = Arc::new(AtomicUsize::new(0));
    thread::spawn(move || {
        // Each on its own, so one that says nothing doesn't keep the others waiting
        for client in listener.incoming().flatten() {
            let (sdp_file, players, hung_up) = (sdp_file.clone(), players.clone(), hung_up.clone());
            thread::spawn(move || serve(client, &sdp_file, &players, kind, &hung_up));
        }
    });
    (sending, at)
}

fn serve(mut client: TcpStream, sdp_file: &std::path::Path, players: &Players, kind: Camera, hung_up: &AtomicUsize) {
    let sdp = loop {
        let text = std::fs::read_to_string(sdp_file).unwrap_or_default();
        if text.contains("m=audio") && text.ends_with('\n') {
            break text;
        }
        thread::sleep(Duration::from_millis(20));
    };
    let (mut described, mut track) = (String::new(), 0);
    for line in sdp.lines().filter(|line| !line.starts_with("SDP:")) {
        described += &format!("{line}\r\n");
        if line.starts_with("m=") {
            track += 1;
            described += &format!("a=control:track{track}\r\n");
        }
    }
    let mut pending = Vec::new();
    let mut chunk = [0; 2048];
    while let Ok(size @ 1..) = client.read(&mut chunk) {
        pending.extend_from_slice(&chunk[..size]);
        // The player's own RTCP
        while pending.len() >= 4 && pending[0] == b'$' {
            let length = 4 + usize::from(u16::from_be_bytes([pending[2], pending[3]]));
            if pending.len() < length {
                break;
            }
            pending.drain(..length);
        }
        while let Some(end) = pending.windows(4).position(|w| w == b"\r\n\r\n").filter(|_| pending[0] != b'$') {
            let request = String::from_utf8_lossy(&pending.drain(..end + 4).collect::<Vec<_>>()).into_owned();
            if matches!(kind, Camera::HangsUpAt(at, times) if request.starts_with(at) && hung_up.fetch_add(1, Ordering::SeqCst) < times) {
                return;
            }
            let header = |name: &str| request.lines().find_map(|l| l.strip_prefix(name)).unwrap_or_default().trim().to_string();
            let (mut status, mut extra, mut body) = ("200 OK", String::new(), "");
            match request.split(' ').next().unwrap_or_default() {
                "DESCRIBE" => {
                    extra = format!("Content-Type: application/sdp\r\nContent-Length: {}\r\n", described.len());
                    body = &described;
                }
                "SETUP" if kind == Camera::RefusesSound && request.lines().next().unwrap().contains("track2") => status = "400 Bad Request",
                "SETUP" => {
                    let first = if request.lines().next().unwrap().contains("track2") { 2 } else { 0 };
                    extra = format!("Transport: RTP/AVP/TCP;unicast;interleaved={first}-{}\r\nSession: 4242\r\n", first + 1);
                }
                "PLAY" => extra = "Session: 4242\r\nRange: npt=0.000-\r\n".into(),
                _ => {}
            }
            let reply = format!("RTSP/1.0 {status}\r\nCSeq: {}\r\n{extra}\r\n{body}", header("CSeq:"));
            let mut player = players.lock().unwrap();
            if client.write_all(reply.as_bytes()).is_err() {
                return;
            }
            if request.starts_with("PLAY") {
                *player = client.try_clone().ok().map(|to| (to, Instant::now()));
            }
        }
    }
}

/// The virtual microphone's stand-in: takes sound at the speed it plays and notes when each beep starts.
struct Listener {
    began: Option<Instant>,
    samples: u64,
    quiet: u64,
    beeps: Arc<Mutex<Vec<Instant>>>,
}

impl MicSink for Listener {
    fn write(&mut self, samples: &[i16]) -> std::io::Result<()> {
        let began = *self.began.get_or_insert_with(Instant::now);
        let at = |sample: u64| began + Duration::from_micros(sample * 1000 / 48);
        for (n, sample) in samples.iter().enumerate() {
            if sample.unsigned_abs() < 2000 {
                self.quiet += 1;
                continue;
            }
            if self.quiet > 24_000 {
                self.beeps.lock().unwrap().push(at(self.samples + n as u64));
            }
            self.quiet = 0;
        }
        self.samples += samples.len() as u64;
        thread::sleep(at(self.samples).saturating_duration_since(Instant::now()));
        Ok(())
    }
}

fn seconds() -> u64 {
    std::env::var("TELESCOPE_SOUND_SECONDS").ok().and_then(|s| s.parse().ok()).unwrap_or(18)
}

/// The stream open and its sound's mic, about which nothing is known yet.
fn opened(name: &str, stream: NetworkStream) -> (Box<dyn FrameReader>, Arc<dyn SourceAudio>) {
    let mut plugin = NetworkStreamPlugin::new(Arc::new(FfmpegMedia), Some(stream));
    let mics = plugin.mics();
    let mut host = FakeHost::new();
    plugin.setup(&mut host);
    assert!(!mics.has(SOURCE) && mics.mic_of(SOURCE).is_none(), "nothing is known about its sound yet");
    let source = host.stream_sources[0].clone();
    let deadline = Instant::now() + Duration::from_secs(20);
    let (codec, feed) = loop {
        match source.open_feed() {
            Ok(opened) => break opened,
            Err(why) => assert!(Instant::now() < deadline, "{name} didn't open: {why}"),
        }
    };
    let decoder = FfmpegMedia.decoder(codec, &DecodeOptions { hardware: false }).unwrap();
    (FfmpegMedia.frame_reader(feed, decoder).unwrap(), mics)
}

/// Whether sound arrives within ten seconds of the picture.
fn heard(name: &str, stream: NetworkStream) -> bool {
    let _streams = TestStreams;
    let (mut reader, mics) = opened(name, stream);
    let began = Instant::now();
    while !mics.has(SOURCE) && began.elapsed() < Duration::from_secs(10) {
        reader.read().unwrap_or_else(|end| panic!("{name} ended: {end:?}"));
    }
    mics.has(SOURCE)
}

/// What the app noted while it ran, for a failure that can't be made to happen again.
fn noted() -> String {
    telescope_core::diagnostics::events().lines(50).join("\n")
}

/// How much later than its flash each beep was heard, in ms.
fn offsets(flashes: &[Instant], beeps: &[Instant]) -> Vec<f64> {
    let late = |beep: &Instant, flash: &Instant| if beep > flash { (*beep - *flash).as_secs_f64() * 1000.0 } else { (*flash - *beep).as_secs_f64() * -1000.0 };
    flashes.iter()
        .filter_map(|flash| beeps.iter().map(|beep| late(beep, flash)).min_by(|a, b| a.abs().total_cmp(&b.abs())))
        .filter(|offset| offset.abs() < EVERY * 500.0).collect()
}

/// Whether the last beeps came with their flashes.
fn close(offsets: &[f64]) -> bool {
    offsets.len() >= 6 && offsets[offsets.len() - 3..].iter().filter(|offset| !(-45.0..=125.0).contains(*offset)).count() <= 1
}

/// What came of playing a stream for `seconds()`, or up to two minutes more until its sound is close, since a computer that was busy for a
/// moment leaves it late for a few seconds: how much later than its flash each beep was heard, in ms, or None without sound.
fn play(name: &str, stream: NetworkStream) -> Option<Vec<f64>> {
    let _streams = TestStreams;
    let (mut reader, mics) = opened(name, stream);
    let beeps: Arc<Mutex<Vec<Instant>>> = Arc::default();
    let mut worker: Option<AudioWorker> = None;
    let mut flashes = Vec::new();
    let (began, mut dark) = (Instant::now(), false);
    let long = Duration::from_secs(seconds());
    while began.elapsed() < long || (worker.is_some() && began.elapsed() < long + Duration::from_secs(120) && !close(&offsets(&flashes, &beeps.lock().unwrap()))) {
        let read = reader.read().unwrap_or_else(|end| panic!("{name} ended: {end:?}"));
        let now = Instant::now();
        let bright = read.frame.data[320 * 120 + 160] > 128;
        if bright && dark {
            flashes.push(now);
        }
        dark = !bright;
        if worker.is_none() && mics.has(SOURCE) {
            let (mics, beeps) = (mics.clone(), beeps.clone());
            let open_sink: OpenSink = Arc::new(move || Ok(Box::new(Listener { began: None, samples: 0, quiet: 0, beeps: beeps.clone() })));
            let mut new = AudioWorker::with(&mics.key(SOURCE), Arc::new(move |stop| mics.open_stoppable(SOURCE, stop).unwrap()), open_sink,
                                            Arc::new(|_, _| {}), Duration::from_millis(200), Box::new(|| Ok(None)));
            new.start();
            worker = Some(new);
        }
    }
    let mut worker = worker?;
    worker.stop();
    let beeps = beeps.lock().unwrap();
    let offsets = offsets(&flashes, &beeps);
    let middle = |part: &[f64]| {
        let mut part = part.to_vec();
        part.sort_by(f64::total_cmp);
        part.get(part.len() / 2).copied().unwrap_or(f64::NAN)
    };
    let part = offsets.len().min(10);
    eprintln!("{name}: {} beeps for {} flashes, sound after picture by {:.0} ms in the first {part}, {:.0} ms in the last {part}; all: {:.0?}",
              beeps.len(), flashes.len(), middle(&offsets[..part]), middle(&offsets[offsets.len() - part..]), if offsets.len() > 20 { &offsets[..20] } else { &offsets });
    Some(offsets)
}

/// Sound and picture belong together once the buffers have settled and an RTSP sender has said how its two clocks relate, every few seconds.
fn together(name: &str, stream: NetworkStream) {
    let offsets = play(name, stream).unwrap_or_else(|| panic!("{name} has no sound: {}", noted()));
    assert!(offsets.len() >= 6, "{name}: {offsets:?}");
    assert!(close(&offsets), "{name}: sound too far from its picture: {offsets:?}");
}

const AAC: [&str; 6] = ["-c:a", "aac", "-b:a", "128k", "-ac", "2"];
/// One frame of sound in each packet, as an app that streams live sends it. Without this the sender collects about 200 ms.
const LIVE: [&str; 2] = ["-pes_payload_size", "0"];

fn sent_to(port: u16, audio: &[&str], format: &str, url: &str) -> Sending {
    sent_as(&VIDEO, port, audio, format, url)
}

fn sent_as(video: &[&str], port: u16, audio: &[&str], format: &str, url: &str) -> Sending {
    let mut output: Vec<String> = video.iter().chain(&["-map", "1:a"]).chain(audio).map(|s| s.to_string()).collect();
    output.extend(["-f".into(), format.into(), url.replace("PORT", &port.to_string())]);
    Sending::to(output)
}

fn rtsp(port: u16) -> NetworkStream {
    NetworkStream::Rtsp { url: format!("rtsp://127.0.0.1:{port}/clip") }
}

#[test]
fn a_cameras_tracks_share_a_clock_however_far_apart_ffmpeg_starts_them() {
    // Two seconds into the clip, by a track that started on time and one that started a second late, with a timestamp about to wrap
    let report = |started: u64, first: u32, rate: u32| {
        let mut report = [0; 28];
        report[1] = SENDER_REPORT;
        report[8..16].copy_from_slice(&((started + 2) << 32).to_be_bytes());
        report[16..20].copy_from_slice(&first.wrapping_add(2 * rate).to_be_bytes());
        on_one_clock(&mut report, first, i64::from(rate));
        report[8..16].to_vec()
    };
    assert_eq!(report(0, 1234, 90_000), report(1, u32::MAX - 10, 48_000));
}

#[test]
fn an_rtsp_cameras_aac_is_heard_with_its_picture() {
    if ready("rtp") {
        let (_sending, port) = camera(&AAC, Camera::Willing);
        together("RTSP with AAC", rtsp(port));
    }
}

#[test]
fn sound_that_starts_after_the_picture_is_heard() {
    if ready("rtp") {
        let (_sending, port) = camera(&AAC, Camera::SoundLater(Duration::from_secs(3)));
        assert!(heard("RTSP with late sound", rtsp(port)), "{}", noted());
    }
}

#[test]
fn a_camera_that_hangs_up_once_or_twice_while_it_is_asked_is_heard() {
    if ready("rtp") {
        for (at, times) in [("OPTIONS", 1), ("DESCRIBE", 1), ("SETUP", 1), ("PLAY", 1), ("DESCRIBE", 2), ("SETUP", 2)] {
            let (_sending, port) = camera(&AAC, Camera::HangsUpAt(at, times));
            assert!(heard(at, rtsp(port)), "after hanging up {times} times at {at}: {}", noted());
        }
    }
}

#[test]
fn a_cheap_cameras_g711_is_heard_with_its_picture() {
    if ready("rtp") {
        let (_sending, port) = camera(&["-c:a", "pcm_mulaw", "-ar", "8000", "-ac", "1"], Camera::Willing);
        together("RTSP with G.711", rtsp(port));
    }
}

#[test]
fn a_camera_that_wont_send_its_sound_still_shows_its_picture() {
    if ready("rtp") {
        let (_sending, port) = camera(&AAC, Camera::RefusesSound);
        assert!(play("RTSP without sound", rtsp(port)).is_none());
    }
}

#[test]
fn srt_with_aac_is_heard_with_its_picture() {
    if ready("srt") {
        let port = free_port();
        let _sending = sent_to(port, &[&AAC[..], &LIVE].concat(), "mpegts", "srt://127.0.0.1:PORT");
        together("SRT with AAC", NetworkStream::SrtListen { port });
    }
}

#[test]
fn srt_with_sound_in_big_packets_is_heard_with_its_picture() {
    if ready("srt") {
        let port = free_port();
        let _sending = sent_to(port, &AAC, "mpegts", "srt://127.0.0.1:PORT");
        together("SRT with AAC in big packets", NetworkStream::SrtListen { port });
    }
}

#[test]
fn srt_with_opus_is_heard_with_its_picture() {
    if ready("srt") {
        let port = free_port();
        let _sending = sent_to(port, &["-c:a", "libopus", "-b:a", "64k"], "mpegts", "srt://127.0.0.1:PORT");
        together("SRT with Opus", NetworkStream::SrtListen { port });
    }
}

#[test]
fn rtmp_with_aac_at_another_rate_is_heard_with_its_picture() {
    if ready("rtmp") {
        let port = free_port();
        let _sending = sent_to(port, &["-c:a", "aac", "-ar", "44100"], "flv", "rtmp://127.0.0.1:PORT/live/telescope");
        together("RTMP with AAC at 44.1 kHz", NetworkStream::RtmpListen { port });
    }
}

#[test]
fn an_rtsp_cameras_h265_is_shown_with_its_sound() {
    if ready_with("libx265", "rtp") {
        let (_sending, port) = camera_with(&H265_CLIP, &AAC, Camera::Willing);
        together("RTSP with H.265", rtsp(port));
    }
}

#[test]
fn h265_over_srt_is_shown_with_its_sound() {
    if ready_with("libx265", "srt") {
        let port = free_port();
        let _sending = sent_as(&H265_CLIP, port, &[&AAC[..], &LIVE].concat(), "mpegts", "srt://127.0.0.1:PORT");
        together("SRT with H.265", NetworkStream::SrtListen { port });
    }
}

#[test]
fn h265_over_rtmp_is_shown_with_its_sound() {
    if ready_with("libx265", "rtmp") {
        let port = free_port();
        let _sending = sent_as(&H265_CLIP, port, &AAC, "flv", "rtmp://127.0.0.1:PORT/live/telescope");
        together("RTMP with H.265", NetworkStream::RtmpListen { port });
    }
}

#[test]
fn ten_bit_h265_is_turned_down_by_name() {
    if ready_with("libx265", "srt") {
        let port = free_port();
        let ten: Vec<&str> = H265.iter().map(|&arg| if arg == "yuv420p" { "yuv420p10le" } else { arg }).collect();
        let _sending = sent_as(&ten, port, &AAC, "mpegts", "srt://127.0.0.1:PORT");
        let _streams = TestStreams;
        let mut plugin = NetworkStreamPlugin::new(Arc::new(FfmpegMedia), Some(NetworkStream::SrtListen { port }));
        let mut host = FakeHost::new();
        plugin.setup(&mut host);
        let source = host.stream_sources[0].clone();
        let why = source.open_feed().err().expect("10-bit video isn't taken");
        assert!(why.contains("H.265 with 10 bits"), "{why}");
        assert!(source.waiting_text().contains("H.265 with 10 bits"), "{}", source.waiting_text());
    }
}
