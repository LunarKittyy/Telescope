//! A short generated H.264 clip sent to each network receiver by a local FFmpeg program, read through the same feed and decoder
//! a stream uses. Skips when the machine has no `ffmpeg` with an H.264 encoder and the protocol.
#![cfg(ffmpeg)]

use std::net::{TcpListener, UdpSocket};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::thread;
use std::time::{Duration, Instant};
use telescope_core::media::{Codec, DecodeOptions, FeedEnd, Media, NetworkError, NetworkStream, OpenStop, VideoFeed};
use telescope_media::FfmpegMedia;

const PICTURES: usize = 12;

/// The system's ffmpeg program, with its own libraries even when the test is run against another FFmpeg build.
fn ffmpeg() -> Command {
    let mut command = Command::new("ffmpeg");
    command.env_remove("LD_LIBRARY_PATH");
    command
}

fn ffmpeg_output(args: &[&str]) -> Option<String> {
    let output = ffmpeg().args(["-hide_banner"]).args(args).stdin(Stdio::null()).output().ok()?;
    Some(String::from_utf8_lossy(&output.stdout).into_owned() + &String::from_utf8_lossy(&output.stderr))
}

/// The encoder to make the clip with, if this machine's ffmpeg can send `protocol` at all.
fn sender_ready(protocol: &str) -> Option<&'static str> {
    let encoders = ffmpeg_output(&["-encoders"])?;
    let protocols = ffmpeg_output(&["-protocols"])?;
    let encoder = ["libx264", "libopenh264"].into_iter().find(|e| encoders.contains(*e));
    let Some(encoder) = encoder else {
        eprintln!("no H.264 encoder in this ffmpeg; skipped");
        return None;
    };
    if !protocols.lines().any(|l| l.trim() == protocol) && !protocols.split_whitespace().any(|w| w == protocol) {
        eprintln!("this ffmpeg can't send {protocol}; skipped");
        return None;
    }
    Some(encoder)
}

fn free_tcp_port() -> u16 {
    TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

fn free_udp_port() -> u16 {
    UdpSocket::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

fn sender(encoder: &str, seconds: u32, codec_args: &[&str], output: &[&str]) -> Child {
    let mut command = ffmpeg();
    command.args(["-hide_banner", "-loglevel", "error", "-re", "-f", "lavfi", "-i", "testsrc2=size=320x240:rate=30", "-f", "lavfi", "-i", "sine=frequency=440:sample_rate=44100", "-t", &seconds.to_string(), "-map", "0:v", "-map", "1:a", "-c:a", "aac", "-b:a", "64k"]);
    if codec_args.is_empty() {
        command.args(["-c:v", encoder, "-pix_fmt", "yuv420p", "-g", "15", "-bf", "0"]);
        if encoder == "libx264" {
            command.args(["-preset", "ultrafast", "-tune", "zerolatency"]);
        }
    } else {
        command.args(codec_args);
    }
    command.args(output).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().expect("ffmpeg starts")
}

/// A sender that is started again until `done` is set, since it may come up before Telescope listens.
fn keep_sending(encoder: &'static str, seconds: u32, codec_args: &'static [&'static str], output: Vec<String>, done: Arc<AtomicBool>) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        while !done.load(Ordering::Acquire) {
            let args: Vec<&str> = output.iter().map(String::as_str).collect();
            let mut child = sender(encoder, seconds, codec_args, &args);
            loop {
                if done.load(Ordering::Acquire) {
                    let _ = child.kill();
                    let _ = child.wait();
                    return;
                }
                match child.try_wait() {
                    Ok(Some(_)) => break,
                    _ => thread::sleep(Duration::from_millis(50)),
                }
            }
            thread::sleep(Duration::from_millis(200));
        }
    })
}

fn open_in_thread(stream: NetworkStream, open: OpenStop) -> mpsc::Receiver<Result<Box<dyn VideoFeed>, NetworkError>> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let _ = tx.send(FfmpegMedia.open_network_stream(&stream, &open));
    });
    rx
}

/// Decodes what the feed gives until `PICTURES` pictures of 320x240 arrived, then stops it from another thread and checks that
/// the blocked read ends as Stopped without delay.
fn read_pictures_then_stop(feed: Box<dyn VideoFeed>) {
    let decoder = FfmpegMedia.decoder(Codec::H264, &DecodeOptions { hardware: false }).expect("a software H.264 decoder");
    let mut reader = FfmpegMedia.frame_reader(feed, decoder).expect("a frame reader");
    let begin = Instant::now();
    for number in 0..PICTURES {
        if number == 1 {
            eprintln!("first picture after {:?}", begin.elapsed());
        }
        let frame = reader.read().unwrap_or_else(|end| panic!("picture {number}: the stream ended with {end:?} after {:?}", begin.elapsed()));
        assert_eq!((frame.frame.width, frame.frame.height), (320, 240));
    }
    let stopper = reader.stopper();
    let waiter = thread::spawn(move || {
        let end = loop {
            match reader.read() {
                Ok(_) => continue,
                Err(end) => break end,
            }
        };
        (end, reader)
    });
    thread::sleep(Duration::from_millis(100));
    let asked = Instant::now();
    stopper.stop();
    let (end, reader) = waiter.join().unwrap();
    assert_eq!(end, FeedEnd::Stopped);
    assert!(asked.elapsed() < Duration::from_secs(2), "stopping took {:?}", asked.elapsed());
    let dropped = Instant::now();
    drop(reader);
    assert!(dropped.elapsed() < Duration::from_secs(3), "closing took {:?}", dropped.elapsed());
}

fn opened(rx: &mpsc::Receiver<Result<Box<dyn VideoFeed>, NetworkError>>, seconds: u64) -> Box<dyn VideoFeed> {
    let begin = Instant::now();
    let feed = opened_in_time(rx, seconds);
    eprintln!("opened {:?} after the wait began", begin.elapsed());
    feed
}

fn opened_in_time(rx: &mpsc::Receiver<Result<Box<dyn VideoFeed>, NetworkError>>, seconds: u64) -> Box<dyn VideoFeed> {
    match rx.recv_timeout(Duration::from_secs(seconds)).expect("the stream opened in time") {
        Ok(feed) => feed,
        Err(error) => panic!("the stream didn't open: {error:?}"),
    }
}

/// A clip of `frames` pictures as one Annex B access unit each (with delimiters).
fn clip(encoder: &str, frames: u32) -> Vec<Vec<u8>> {
    let output = ffmpeg()
        .args(["-hide_banner", "-loglevel", "error", "-f", "lavfi", "-i", "testsrc2=size=320x240:rate=30", "-frames:v", &frames.to_string(), "-an",
               "-c:v", encoder, "-pix_fmt", "yuv420p", "-g", "15", "-bf", "0", "-bsf:v", "h264_metadata=aud=insert", "-f", "h264", "-"])
        .stdin(Stdio::null()).stderr(Stdio::null()).output().expect("ffmpeg runs");
    let data = output.stdout;
    let mut starts: Vec<usize> = (0..data.len().saturating_sub(4)).filter(|&i| data[i..i + 4] == [0, 0, 0, 1] && data[i + 4] & 0x1f == 9).collect();
    assert!(starts.len() >= frames as usize / 2, "the clip has {} access units", starts.len());
    starts.push(data.len());
    starts.windows(2).map(|w| data[w[0]..w[1]].to_vec()).collect()
}

fn nals(unit: &[u8]) -> Vec<&[u8]> {
    let starts: Vec<usize> = (0..unit.len().saturating_sub(3)).filter(|&i| unit[i..i + 3] == [0, 0, 1]).collect();
    starts.iter().enumerate().map(|(n, &s)| {
        let end = starts.get(n + 1).copied().unwrap_or(unit.len());
        let mut part = &unit[s + 3..end];
        while part.last() == Some(&0) {
            part = &part[..part.len() - 1];
        }
        part
    }).collect()
}

fn base64(bytes: &[u8]) -> String {
    const TABLE: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    bytes.chunks(3).map(|c| {
        let n = c.iter().enumerate().fold(0u32, |n, (i, &b)| n | u32::from(b) << (16 - 8 * i));
        (0..4).map(|i| if i <= c.len() { TABLE[(n >> (18 - 6 * i) & 63) as usize] as char } else { '=' }).collect::<String>()
    }).collect()
}

/// One RTP packet inside RTSP's TCP framing (`$`, channel 0, length).
fn interleaved(rtp: &[u8]) -> Vec<u8> {
    [&[b'$', 0][..], &(rtp.len() as u16).to_be_bytes(), rtp].concat()
}

/// RTP packets for one access unit (single NAL units or FU-A fragments), the last one with the marker bit.
fn packetize(unit: &[u8], timestamp: u32, sequence: &mut u16) -> Vec<Vec<u8>> {
    let mut payloads: Vec<Vec<u8>> = Vec::new();
    for nal in nals(unit).into_iter().filter(|n| n[0] & 0x1f != 9) {
        if nal.len() <= 1200 {
            payloads.push(nal.to_vec());
        } else {
            let (indicator, kind) = (nal[0] & 0xe0 | 28, nal[0] & 0x1f);
            let body = &nal[1..];
            let count = body.len().div_ceil(1200);
            for (n, part) in body.chunks(1200).enumerate() {
                let header = kind | if n == 0 { 0x80 } else { 0 } | if n + 1 == count { 0x40 } else { 0 };
                payloads.push([&[indicator, header][..], part].concat());
            }
        }
    }
    let last = payloads.len() - 1;
    payloads.into_iter().enumerate().map(|(n, payload)| {
        let mut rtp = vec![0x80, 96 | if n == last { 0x80 } else { 0 }];
        rtp.extend_from_slice(&sequence.to_be_bytes());
        rtp.extend_from_slice(&timestamp.to_be_bytes());
        rtp.extend_from_slice(&0x1234_5678u32.to_be_bytes());
        rtp.extend_from_slice(&payload);
        *sequence = sequence.wrapping_add(1);
        interleaved(&rtp)
    }).collect()
}

/// A small RTSP server for one client: the clip's parameter sets in the SDP only, then the pictures at 30 a second over the control
/// connection. It closes the connection when the clip is over.
fn rtsp_server(listener: TcpListener, units: Vec<Vec<u8>>, stop: Arc<AtomicBool>) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        use std::io::{Read, Write};
        let (mut socket, _) = listener.accept().unwrap();
        socket.set_read_timeout(Some(Duration::from_millis(50))).unwrap();
        let sets: Vec<Vec<u8>> = nals(&units[0]).into_iter().filter(|n| matches!(n[0] & 0x1f, 7 | 8)).map(<[u8]>::to_vec).collect();
        let sprop = sets.iter().map(|s| base64(s)).collect::<Vec<_>>().join(",");
        let sdp = format!("v=0\r\no=- 0 0 IN IP4 127.0.0.1\r\ns=Test\r\nc=IN IP4 0.0.0.0\r\nt=0 0\r\nm=video 0 RTP/AVP 96\r\na=rtpmap:96 H264/90000\r\n\
                           a=fmtp:96 packetization-mode=1;sprop-parameter-sets={sprop}\r\na=control:track1\r\n");
        let mut pending = Vec::new();
        let mut playing = None;
        let (mut sequence, mut sent) = (0u16, 0usize);
        while !stop.load(Ordering::Acquire) {
            let mut chunk = [0u8; 2048];
            match socket.read(&mut chunk) {
                Ok(0) => return,
                Ok(n) => pending.extend_from_slice(&chunk[..n]),
                Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {}
                Err(_) => return,
            }
            while let Some(at) = pending.windows(4).position(|w| w == b"\r\n\r\n") {
                let request = String::from_utf8_lossy(&pending[..at]).into_owned();
                pending.drain(..at + 4);
                let line = request.lines().next().unwrap_or("");
                let cseq = request.lines().find_map(|l| l.strip_prefix("CSeq:")).unwrap_or("0").trim().to_string();
                let (mut extra, mut body) = (String::new(), String::new());
                match line.split(' ').next().unwrap_or("") {
                    "OPTIONS" => extra.push_str("Public: OPTIONS, DESCRIBE, SETUP, PLAY, TEARDOWN\r\n"),
                    "DESCRIBE" => {
                        extra.push_str(&format!("Content-Type: application/sdp\r\nContent-Length: {}\r\n", sdp.len()));
                        body = sdp.clone();
                    }
                    "SETUP" => extra.push_str("Transport: RTP/AVP/TCP;unicast;interleaved=0-1\r\nSession: 4242\r\n"),
                    "PLAY" => {
                        extra.push_str("Session: 4242\r\nRange: npt=0.000-\r\n");
                        playing = Some(Instant::now());
                    }
                    "TEARDOWN" => {
                        let _ = socket.write_all(format!("RTSP/1.0 200 OK\r\nCSeq: {cseq}\r\n\r\n").as_bytes());
                        return;
                    }
                    _ => {}
                }
                let reply = format!("RTSP/1.0 200 OK\r\nCSeq: {cseq}\r\n{extra}\r\n{body}");
                if socket.write_all(reply.as_bytes()).is_err() {
                    return;
                }
            }
            if let Some(begin) = playing {
                while sent < units.len() && begin.elapsed() >= Duration::from_millis(sent as u64 * 1000 / 30) {
                    for packet in packetize(&units[sent], sent as u32 * 3000, &mut sequence) {
                        if socket.write_all(&packet).is_err() {
                            return;
                        }
                    }
                    sent += 1;
                }
                if sent == units.len() {
                    return;
                }
            }
        }
    })
}

#[test]
fn rtsp_is_pulled_over_tcp_and_stops_cleanly() {
    let Some(encoder) = sender_ready("rtp") else { return };
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let stop = Arc::new(AtomicBool::new(false));
    let server = rtsp_server(listener, clip(encoder, 150), stop.clone());
    let rx = open_in_thread(NetworkStream::Rtsp { url: format!("rtsp://127.0.0.1:{port}/clip") }, OpenStop::default());
    read_pictures_then_stop(opened(&rx, 20));
    stop.store(true, Ordering::Release);
    server.join().unwrap();
}

#[test]
fn an_rtsp_server_that_hangs_up_ends_the_feed() {
    let Some(encoder) = sender_ready("rtp") else { return };
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = rtsp_server(listener, clip(encoder, 40), Arc::new(AtomicBool::new(false)));
    let rx = open_in_thread(NetworkStream::Rtsp { url: format!("rtsp://127.0.0.1:{port}/clip") }, OpenStop::default());
    let mut feed = opened(&rx, 20);
    let begin = Instant::now();
    let end = loop {
        match feed.read() {
            Ok(_) => assert!(begin.elapsed() < Duration::from_secs(15), "the feed never ended"),
            Err(end) => break end,
        }
    };
    assert!(matches!(end, FeedEnd::Closed | FeedEnd::Error(_)), "{end:?}");
    server.join().unwrap();
}

#[test]
fn srt_is_listened_for_and_stops_cleanly() {
    let Some(encoder) = sender_ready("srt") else { return };
    let port = free_udp_port();
    let open = OpenStop::default();
    let rx = open_in_thread(NetworkStream::SrtListen { port }, open.clone());
    let done = Arc::new(AtomicBool::new(false));
    let caller = keep_sending(encoder, 20, &[], vec!["-f".into(), "mpegts".into(), format!("srt://127.0.0.1:{port}?mode=caller")], done.clone());
    let feed = opened(&rx, 20);
    read_pictures_then_stop(feed);
    done.store(true, Ordering::Release);
    caller.join().unwrap();
}

#[test]
fn rtmp_takes_one_publish_and_stops_cleanly() {
    let Some(encoder) = sender_ready("rtmp") else { return };
    let port = free_tcp_port();
    let rx = open_in_thread(NetworkStream::RtmpListen { port }, OpenStop::default());
    let done = Arc::new(AtomicBool::new(false));
    let publisher = keep_sending(encoder, 20, &[], vec!["-f".into(), "flv".into(), format!("rtmp://127.0.0.1:{port}/anything/some-key")], done.clone());
    let feed = opened(&rx, 20);
    read_pictures_then_stop(feed);
    done.store(true, Ordering::Release);
    publisher.join().unwrap();
}

#[test]
fn a_sender_that_ends_ends_the_feed_and_a_stop_while_waiting_frees_the_port() {
    let Some(encoder) = sender_ready("rtmp") else { return };
    // The sender ends after 2 seconds of pictures
    let port = free_tcp_port();
    let rx = open_in_thread(NetworkStream::RtmpListen { port }, OpenStop::default());
    let done = Arc::new(AtomicBool::new(false));
    let publisher = keep_sending(encoder, 2, &[], vec!["-f".into(), "flv".into(), format!("rtmp://127.0.0.1:{port}/live/key")], done.clone());
    let mut feed = opened(&rx, 20);
    done.store(true, Ordering::Release);
    let begin = Instant::now();
    let end = loop {
        match feed.read() {
            Ok(_) => assert!(begin.elapsed() < Duration::from_secs(15), "the feed never ended"),
            Err(end) => break end,
        }
    };
    assert!(matches!(end, FeedEnd::Closed | FeedEnd::Error(_)), "{end:?}");
    publisher.join().unwrap();
    drop(feed);

    // Waiting for a sender that never comes: a stop ends it and the port is free again
    let port = free_tcp_port();
    let open = OpenStop::default();
    let rx = open_in_thread(NetworkStream::RtmpListen { port }, open.clone());
    thread::sleep(Duration::from_millis(500));
    assert!(TcpListener::bind(("0.0.0.0", port)).is_err(), "the port should be taken while waiting");
    let asked = Instant::now();
    open.stop();
    match rx.recv_timeout(Duration::from_secs(3)).expect("the stop ended the wait") {
        Err(NetworkError::Stopped) => {}
        other => panic!("expected Stopped, got {:?}", other.map(|_| ())),
    }
    assert!(asked.elapsed() < Duration::from_secs(2));
    assert!(TcpListener::bind(("0.0.0.0", port)).is_ok(), "the port should be free once stopped");
}

#[test]
fn video_that_is_not_h264_is_refused_by_name() {
    let Some(encoder) = sender_ready("srt") else { return };
    let port = free_udp_port();
    let rx = open_in_thread(NetworkStream::SrtListen { port }, OpenStop::default());
    let done = Arc::new(AtomicBool::new(false));
    let caller = keep_sending(encoder, 20, &["-c:v", "mpeg2video", "-pix_fmt", "yuv420p"], vec!["-f".into(), "mpegts".into(), format!("srt://127.0.0.1:{port}?mode=caller")], done.clone());
    match rx.recv_timeout(Duration::from_secs(20)).expect("an answer in time") {
        Err(NetworkError::Unsupported(name)) => assert_eq!(name, "mpeg2video"),
        other => panic!("expected the codec to be refused, got {:?}", other.map(|_| ())),
    }
    done.store(true, Ordering::Release);
    caller.join().unwrap();
}

#[test]
fn an_address_nobody_answers_fails_without_hanging() {
    let port = free_tcp_port();
    let begin = Instant::now();
    let result = FfmpegMedia.open_network_stream(&NetworkStream::Rtsp { url: format!("rtsp://127.0.0.1:{port}/none") }, &OpenStop::default());
    assert!(matches!(result, Err(NetworkError::Failed(_))), "{:?}", result.map(|_| ()));
    assert!(begin.elapsed() < Duration::from_secs(12));
}
