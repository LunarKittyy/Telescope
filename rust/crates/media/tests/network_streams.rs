//! A short generated H.264 clip sent to each network receiver by a local FFmpeg program, read through the same feed and decoder
//! a stream uses. Skips when the machine has no `ffmpeg` with an H.264 encoder and the protocol.
#![cfg(ffmpeg)]

use std::net::{TcpListener, UdpSocket};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc};
use std::thread;
use std::time::{Duration, Instant};
use telescope_core::media::{ByteStream, Codec, Container, DecodeOptions, FeedEnd, FeedStopper, Media, NetworkError, NetworkNotes, NetworkStream, OpenStop, Pace, Packet, Piece, StreamBytes, VideoFeed, ACCESS_UNIT_DELIMITER};
use telescope_core::testing::free_port;
use telescope_media::{FfmpegMedia, TestStreams};

const PICTURES: usize = 12;
/// One picture at 30 a second.
const FRAME: Duration = Duration::from_nanos(1_000_000_000 / 30);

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

fn open_in_thread(stream: NetworkStream, open: OpenStop) -> mpsc::Receiver<Result<(Codec, Box<dyn VideoFeed>), NetworkError>> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let _ = tx.send(FfmpegMedia.open_network_stream(&stream, &open, &NetworkNotes::default()));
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

fn opened(rx: &mpsc::Receiver<Result<(Codec, Box<dyn VideoFeed>), NetworkError>>, seconds: u64) -> Box<dyn VideoFeed> {
    let begin = Instant::now();
    let feed = opened_in_time(rx, seconds);
    eprintln!("opened {:?} after the wait began", begin.elapsed());
    feed
}

fn opened_in_time(rx: &mpsc::Receiver<Result<(Codec, Box<dyn VideoFeed>), NetworkError>>, seconds: u64) -> Box<dyn VideoFeed> {
    match rx.recv_timeout(Duration::from_secs(seconds)).expect("the stream opened in time") {
        Ok((codec, feed)) => {
            assert_eq!(codec, Codec::H264);
            feed
        }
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

/// The number of an interleaved RTP packet.
fn sequence_of(packet: &[u8]) -> u16 {
    u16::from_be_bytes([packet[6], packet[7]])
}

/// A small RTSP server for one client: the clip's parameter sets in the SDP only, then a picture `every` so often over the control
/// connection, counted in `sent`. It closes the connection when the clip is over.
fn rtsp_server(listener: TcpListener, units: Vec<Vec<u8>>, stop: Arc<AtomicBool>, every: Duration, sent_so_far: Arc<AtomicUsize>) -> thread::JoinHandle<()> {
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
                while sent < units.len() && begin.elapsed() >= every * sent as u32 {
                    sent_so_far.store(sent + 1, Ordering::Release);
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
    let server = rtsp_server(listener, clip(encoder, 150), stop.clone(), FRAME, Arc::default());
    let rx = open_in_thread(NetworkStream::Rtsp { url: format!("rtsp://127.0.0.1:{port}/clip") }, OpenStop::default());
    read_pictures_then_stop(opened(&rx, 20));
    stop.store(true, Ordering::Release);
    server.join().unwrap();
}

/// An RTSP server for a camera that only does UDP: it answers a SETUP asking for TCP with 461 and one asking for UDP with the clip's
/// pictures sent to the client's port, but for the packets in `lost`. It serves connections until `stop` is set and counts the SETUPs of each kind.
fn udp_only_rtsp_server(listener: TcpListener, units: Vec<Vec<u8>>, lost: Vec<usize>, stop: Arc<AtomicBool>, tcp_setups: Arc<AtomicUsize>, udp_setups: Arc<AtomicUsize>) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        use std::io::{Read, Write};
        listener.set_nonblocking(true).unwrap();
        let sets: Vec<Vec<u8>> = nals(&units[0]).into_iter().filter(|n| matches!(n[0] & 0x1f, 7 | 8)).map(<[u8]>::to_vec).collect();
        let sprop = sets.iter().map(|s| base64(s)).collect::<Vec<_>>().join(",");
        let sdp = format!("v=0\r\no=- 0 0 IN IP4 127.0.0.1\r\ns=Test\r\nc=IN IP4 0.0.0.0\r\nt=0 0\r\nm=video 0 RTP/AVP 96\r\na=rtpmap:96 H264/90000\r\n\
                           a=fmtp:96 packetization-mode=1;sprop-parameter-sets={sprop}\r\na=control:track1\r\n");
        let media = UdpSocket::bind("127.0.0.1:0").unwrap();
        let media_port = media.local_addr().unwrap().port();
        let mut senders = Vec::new();
        while !stop.load(Ordering::Acquire) {
            let Ok((mut socket, _)) = listener.accept() else {
                thread::sleep(Duration::from_millis(20));
                continue;
            };
            socket.set_nonblocking(false).unwrap();
            socket.set_read_timeout(Some(Duration::from_millis(50))).unwrap();
            let mut pending = Vec::new();
            let mut client_port = 0u16;
            'connection: while !stop.load(Ordering::Acquire) {
                let mut chunk = [0u8; 2048];
                match socket.read(&mut chunk) {
                    Ok(0) => break,
                    Ok(n) => pending.extend_from_slice(&chunk[..n]),
                    Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {}
                    Err(_) => break,
                }
                while let Some(at) = pending.windows(4).position(|w| w == b"\r\n\r\n") {
                    let request = String::from_utf8_lossy(&pending[..at]).into_owned();
                    pending.drain(..at + 4);
                    let cseq = request.lines().find_map(|l| l.strip_prefix("CSeq:")).unwrap_or("0").trim().to_string();
                    let (mut status, mut extra, mut body) = ("200 OK", String::new(), String::new());
                    match request.split(' ').next().unwrap_or("") {
                        "OPTIONS" => extra.push_str("Public: OPTIONS, DESCRIBE, SETUP, PLAY, TEARDOWN\r\n"),
                        "DESCRIBE" => {
                            extra.push_str(&format!("Content-Type: application/sdp\r\nContent-Length: {}\r\n", sdp.len()));
                            body = sdp.clone();
                        }
                        "SETUP" => {
                            let transport = request.lines().find_map(|l| l.strip_prefix("Transport:")).unwrap_or("").to_string();
                            if transport.contains("/TCP") {
                                tcp_setups.fetch_add(1, Ordering::AcqRel);
                                status = "461 Unsupported Transport";
                            } else {
                                udp_setups.fetch_add(1, Ordering::AcqRel);
                                let ports = transport.split("client_port=").nth(1).unwrap_or("0-0");
                                client_port = ports.split(['-', ';']).next().unwrap_or("0").trim().parse().unwrap_or(0);
                                extra.push_str(&format!("Transport: RTP/AVP;unicast;client_port={client_port}-{};server_port={media_port}-{}\r\nSession: 4242\r\n", client_port + 1, media_port + 1));
                            }
                        }
                        "PLAY" => {
                            extra.push_str("Session: 4242\r\nRange: npt=0.000-\r\n");
                            let (units, lost, media, stop) = (units.clone(), lost.clone(), media.try_clone().unwrap(), stop.clone());
                            senders.push(thread::spawn(move || {
                                let mut sequence = 0u16;
                                for (n, unit) in units.iter().enumerate() {
                                    if stop.load(Ordering::Acquire) {
                                        return;
                                    }
                                    for packet in packetize(unit, n as u32 * 3000, &mut sequence) {
                                        if !lost.contains(&(sequence_of(&packet) as usize)) {
                                            let _ = media.send_to(&packet[4..], ("127.0.0.1", client_port));
                                        }
                                    }
                                    thread::sleep(FRAME);
                                }
                            }));
                        }
                        "TEARDOWN" => {
                            let _ = socket.write_all(format!("RTSP/1.0 200 OK\r\nCSeq: {cseq}\r\n\r\n").as_bytes());
                            break 'connection;
                        }
                        _ => {}
                    }
                    if socket.write_all(format!("RTSP/1.0 {status}\r\nCSeq: {cseq}\r\n{extra}\r\n{body}").as_bytes()).is_err() {
                        break 'connection;
                    }
                }
            }
        }
        for sender in senders {
            let _ = sender.join();
        }
    })
}

/// A camera that answers TCP with 461 is read over UDP after one more try, and the next open goes straight there.
#[test]
fn a_camera_that_refuses_tcp_is_read_over_udp_and_remembered() {
    let Some(encoder) = sender_ready("rtp") else { return };
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (stop, tcp, udp) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicUsize::default()), Arc::new(AtomicUsize::default()));
    let server = udp_only_rtsp_server(listener, clip(encoder, 300), Vec::new(), stop.clone(), tcp.clone(), udp.clone());
    let notes = NetworkNotes::default();
    let stream = NetworkStream::Rtsp { url: format!("rtsp://127.0.0.1:{port}/clip") };
    assert!(!notes.rtsp_udp());
    let open = |notes: &NetworkNotes| open_in_thread_with(stream.clone(), OpenStop::default(), notes.clone());
    read_pictures_then_stop(opened(&open(&notes), 30));
    assert!(notes.rtsp_udp(), "UDP is remembered");
    assert_eq!((tcp.load(Ordering::Acquire), udp.load(Ordering::Acquire)), (1, 1), "one TCP SETUP, then one over UDP");
    // The second open doesn't ask for TCP again
    read_pictures_then_stop(opened(&open(&notes), 30));
    assert_eq!((tcp.load(Ordering::Acquire), udp.load(Ordering::Acquire)), (1, 2));
    stop.store(true, Ordering::Release);
    server.join().unwrap();
}

/// A camera that works over TCP is never asked for UDP, and a refused path doesn't count as refusing TCP.
#[test]
fn a_camera_that_takes_tcp_stays_on_tcp() {
    let Some(encoder) = sender_ready("rtp") else { return };
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let stop = Arc::new(AtomicBool::new(false));
    let server = rtsp_server(listener, clip(encoder, 150), stop.clone(), FRAME, Arc::default());
    let notes = NetworkNotes::default();
    let rx = open_in_thread_with(NetworkStream::Rtsp { url: format!("rtsp://127.0.0.1:{port}/clip") }, OpenStop::default(), notes.clone());
    read_pictures_then_stop(opened(&rx, 20));
    assert!(!notes.rtsp_udp());
    stop.store(true, Ordering::Release);
    server.join().unwrap();
}

/// A camera that takes the connection and never answers is asked once a try, not once for every way it could have refused.
#[test]
fn a_camera_that_never_answers_is_asked_once() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let rx = open_in_thread(NetworkStream::Rtsp { url: format!("rtsp://127.0.0.1:{port}/clip") }, OpenStop::default());
    assert!(rx.recv_timeout(Duration::from_secs(20)).expect("an answer in time").is_err());
    listener.set_nonblocking(true).unwrap();
    let asked = std::iter::from_fn(|| listener.accept().ok()).count();
    assert_eq!(asked, 1);
}

/// The last coded slice, which tells one picture's packet from another's.
fn last_slice(unit: &[u8]) -> &[u8] {
    nals(unit).into_iter().rfind(|n| matches!(n[0] & 0x1f, 1 | 5)).expect("a slice")
}

/// The decoder shows a picture as soon as its packet is in. FFmpeg's reader still waits for the next picture to start before it
/// hands an RTSP one over, which nothing outside it can change.
#[test]
fn a_network_picture_shows_on_the_packet_that_carries_it() {
    let Some(encoder) = sender_ready("rtp") else { return };
    let units = clip(encoder, 60);
    let software = || FfmpegMedia.decoder(Codec::H264, &DecodeOptions { hardware: false }).expect("a software H.264 decoder");
    let packet = |data: &[u8]| Packet { data: data.to_vec(), time_ns: 0 };
    let mut reference = software();
    let pictures: Vec<_> = units.iter().map(|unit| {
        let ended = [unit, &ACCESS_UNIT_DELIMITER[..]].concat();
        reference.decode(&packet(&ended)).newest.expect("a picture for every unit").data
    }).collect();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let stop = Arc::new(AtomicBool::new(false));
    let sent = Arc::new(AtomicUsize::new(0));
    // Slow enough that what a read needs is the only thing it waits for
    let server = rtsp_server(listener, units.clone(), stop.clone(), Duration::from_millis(300), sent.clone());
    let rx = open_in_thread(NetworkStream::Rtsp { url: format!("rtsp://127.0.0.1:{port}/clip") }, OpenStop::default());
    let mut feed = opened(&rx, 30);
    let mut decoder = software();
    for push in 0..8 {
        let read = feed.read().expect("a packet");
        let sent = sent.load(Ordering::Acquire);
        let number = units.iter().position(|unit| last_slice(unit) == last_slice(&read.data)).expect("one of the pictures sent");
        let shown = decoder.decode(&read).newest.and_then(|frame| pictures.iter().position(|p| *p == frame.data));
        eprintln!("push {push}: packet of picture {number} read after {sent} were sent, shows {shown:?}");
        assert_eq!(shown, Some(number), "the picture waits in the decoder");
        assert_eq!(sent, number + 2, "the pictures sent before this one was read");
    }
    stop.store(true, Ordering::Release);
    drop(feed);
    server.join().unwrap();
}

#[test]
fn an_rtsp_server_that_hangs_up_ends_the_feed() {
    let Some(encoder) = sender_ready("rtp") else { return };
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = rtsp_server(listener, clip(encoder, 40), Arc::default(), FRAME, Arc::default());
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
    let _streams = TestStreams;
    let port = free_port();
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
fn a_test_waits_for_a_stream_whose_reader_was_dropped() {
    let Some(encoder) = sender_ready("srt") else { return };
    let port = free_port();
    let rx = open_in_thread(NetworkStream::SrtListen { port }, OpenStop::default());
    let done = Arc::new(AtomicBool::new(false));
    let caller = keep_sending(encoder, 20, &[], vec!["-f".into(), "mpegts".into(), format!("srt://127.0.0.1:{port}?mode=caller")], done.clone());
    let decoder = FfmpegMedia.decoder(Codec::H264, &DecodeOptions { hardware: false }).unwrap();
    let mut reader = FfmpegMedia.frame_reader(opened(&rx, 20), decoder).unwrap();
    reader.read().unwrap();
    drop(reader);
    drop(TestStreams);
    // On Windows libsrt lets go of the port on its own thread, a moment after the stream is closed
    let limit = Duration::from_secs(if cfg!(windows) { 10 } else { 0 });
    let closed = Instant::now();
    while let Err(e) = UdpSocket::bind(("0.0.0.0", port)) {
        assert!(closed.elapsed() < limit, "the stream still has its port: {e}");
        thread::sleep(Duration::from_millis(10));
    }
    done.store(true, Ordering::Release);
    caller.join().unwrap();
}

#[test]
fn rtmp_takes_one_publish_and_stops_cleanly() {
    let Some(encoder) = sender_ready("rtmp") else { return };
    let port = free_port();
    let rx = open_in_thread(NetworkStream::RtmpListen { port }, OpenStop::default());
    let done = Arc::new(AtomicBool::new(false));
    let publisher = keep_sending(encoder, 20, &[], vec!["-f".into(), "flv".into(), format!("rtmp://127.0.0.1:{port}/anything/some-key")], done.clone());
    let feed = opened(&rx, 20);
    read_pictures_then_stop(feed);
    done.store(true, Ordering::Release);
    publisher.join().unwrap();
}

#[cfg(target_os = "linux")]
#[test]
fn programs_started_while_rtmp_opens_dont_make_its_port_look_taken() {
    let done = AtomicBool::new(false);
    thread::scope(|s| {
        for _ in 0..3 {
            s.spawn(|| while !done.load(Ordering::Acquire) {
                let _ = Command::new("true").status();
            });
        }
        let ends: Vec<_> = (0..40).map(|_| {
            let port = free_port();
            // Any copy of the listener that found the port is gone by then
            thread::sleep(Duration::from_millis(10));
            let open = OpenStop::default();
            let rx = open_in_thread(NetworkStream::RtmpListen { port }, open.clone());
            thread::sleep(Duration::from_millis(20));
            open.stop();
            rx.recv_timeout(Duration::from_secs(5)).expect("the stop ended the wait").map(|_| ())
        }).collect();
        done.store(true, Ordering::Release);
        assert!(ends.iter().all(|end| *end == Err(NetworkError::Stopped)), "{ends:?}");
    });
}

#[test]
fn a_sender_that_ends_ends_the_feed_and_a_stop_while_waiting_frees_the_port() {
    let Some(encoder) = sender_ready("rtmp") else { return };
    // The sender ends after 2 seconds of pictures
    let port = free_port();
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
    let port = free_port();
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
fn video_telescope_cant_read_is_refused_by_name() {
    let Some(encoder) = sender_ready("srt") else { return };
    let _streams = TestStreams;
    let port = free_port();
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
    let port = free_port();
    let begin = Instant::now();
    let result = FfmpegMedia.open_network_stream(&NetworkStream::Rtsp { url: format!("rtsp://127.0.0.1:{port}/none") }, &OpenStop::default(), &NetworkNotes::default());
    assert!(matches!(result, Err(NetworkError::Failed(_))), "{:?}", result.map(|_| ()));
    assert!(begin.elapsed() < Duration::from_secs(12));
}

/// Runs ffmpeg with these arguments again and again until `done` is set, as a sender that may come up before Telescope listens.
fn keep_running(args: Vec<String>, stdin: Option<Arc<Vec<u8>>>, done: Arc<AtomicBool>) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        use std::io::Write;
        while !done.load(Ordering::Acquire) {
            let mut command = ffmpeg();
            command.args(["-hide_banner", "-loglevel", "error"]).args(&args).stdout(Stdio::null()).stderr(Stdio::null());
            command.stdin(if stdin.is_some() { Stdio::piped() } else { Stdio::null() });
            let mut child = command.spawn().expect("ffmpeg starts");
            let writer = stdin.clone().zip(child.stdin.take()).map(|(data, mut pipe)| thread::spawn(move || {
                let _ = pipe.write_all(&data);
            }));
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
            drop(writer);
            thread::sleep(Duration::from_millis(200));
        }
    })
}

fn encoder_args(encoder: &str) -> Vec<String> {
    let mut args: Vec<String> = ["-c:v", encoder, "-pix_fmt", "yuv420p", "-g", "15", "-bf", "0"].map(String::from).to_vec();
    if encoder == "libx264" {
        args.extend(["-preset", "ultrafast", "-tune", "zerolatency"].map(String::from));
    }
    args
}

/// A generated clip of this size in the given container, as the bytes of a file.
fn encoded_clip(encoder: &str, size: &str, seconds: u32, format: &str, extra: &[&str]) -> Vec<u8> {
    let output = ffmpeg()
        .args(["-hide_banner", "-loglevel", "error", "-f", "lavfi", "-i", &format!("testsrc2=size={size}:rate=30"), "-t", &seconds.to_string(), "-an"])
        .args(encoder_args(encoder)).args(extra).args(["-f", format, "-"])
        .stdin(Stdio::null()).stderr(Stdio::null()).output().expect("ffmpeg runs");
    assert!(!output.stdout.is_empty(), "no clip of {size}");
    output.stdout
}

fn open_in_thread_with(stream: NetworkStream, open: OpenStop, notes: NetworkNotes) -> mpsc::Receiver<Result<(Codec, Box<dyn VideoFeed>), NetworkError>> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let _ = tx.send(FfmpegMedia.open_network_stream(&stream, &open, &notes));
    });
    rx
}

#[test]
fn a_silent_rtmp_connection_does_not_keep_the_real_sender_out() {
    let Some(encoder) = sender_ready("rtmp") else { return };
    let port = free_port();
    let open = OpenStop::default();
    let rx = open_in_thread(NetworkStream::RtmpListen { port }, open.clone());
    thread::sleep(Duration::from_millis(500));
    // Connects and says nothing, and stays connected
    let silent = std::net::TcpStream::connect(("127.0.0.1", port)).expect("the listener is up");
    let done = Arc::new(AtomicBool::new(false));
    let publisher = keep_sending(encoder, 20, &[], vec!["-f".into(), "flv".into(), format!("rtmp://127.0.0.1:{port}/live/key")], done.clone());
    let feed = opened(&rx, 30);
    read_pictures_then_stop(feed);
    done.store(true, Ordering::Release);
    publisher.join().unwrap();
    drop(silent);
}

#[test]
fn stray_srt_datagrams_do_not_keep_the_real_sender_out() {
    let Some(encoder) = sender_ready("srt") else { return };
    let _streams = TestStreams;
    let port = free_port();
    let rx = open_in_thread(NetworkStream::SrtListen { port }, OpenStop::default());
    thread::sleep(Duration::from_millis(500));
    let noise = UdpSocket::bind("127.0.0.1:0").unwrap();
    for size in [1usize, 16, 64, 1316] {
        noise.send_to(&vec![0xa5; size], ("127.0.0.1", port)).unwrap();
    }
    let done = Arc::new(AtomicBool::new(false));
    let caller = keep_sending(encoder, 20, &[], vec!["-f".into(), "mpegts".into(), format!("srt://127.0.0.1:{port}?mode=caller")], done.clone());
    read_pictures_then_stop(opened(&rx, 20));
    done.store(true, Ordering::Release);
    caller.join().unwrap();
}

#[test]
fn a_picture_that_grows_past_the_limit_while_the_stream_runs_ends_it_and_says_why() {
    let Some(encoder) = sender_ready("srt") else { return };
    let _streams = TestStreams;
    // 2 seconds at 320x240 and then pictures wider than the limit, one stream the sender copies as it is
    let mut data = encoded_clip(encoder, "320x240", 2, "mpegts", &[]);
    data.extend(encoded_clip(encoder, "4112x64", 2, "mpegts", &[]));
    let port = free_port();
    let notes = NetworkNotes::default();
    let rx = open_in_thread_with(NetworkStream::SrtListen { port }, OpenStop::default(), notes.clone());
    let done = Arc::new(AtomicBool::new(false));
    let args = ["-re", "-f", "mpegts", "-i", "-", "-c", "copy", "-f", "mpegts"].map(String::from).into_iter().chain([format!("srt://127.0.0.1:{port}?mode=caller")]).collect();
    let caller = keep_running(args, Some(Arc::new(data)), done.clone());
    let mut feed = opened(&rx, 20);
    assert_eq!(notes.refused_size(), None);
    let begin = Instant::now();
    let end = loop {
        match feed.read() {
            Ok(_) => assert!(begin.elapsed() < Duration::from_secs(15), "the feed never ended"),
            Err(end) => break end,
        }
    };
    done.store(true, Ordering::Release);
    caller.join().unwrap();
    match end {
        FeedEnd::Error(why) => assert!(why.contains("outside what is allowed") && why.contains("4112x64"), "{why}"),
        other => panic!("expected an error about the size, got {other:?}"),
    }
    assert_eq!(notes.refused_size(), Some((4112, 64)));
}

/// Sends MPEG-TS as it is over SRT, once.
fn send_transport_stream(data: Vec<u8>, port: u16) -> thread::JoinHandle<()> {
    use std::io::Write;
    thread::spawn(move || {
        thread::sleep(Duration::from_millis(400));
        let mut child = ffmpeg().args(["-loglevel", "quiet", "-fflags", "nobuffer", "-f", "data", "-i", "-", "-map", "0", "-c", "copy", "-flush_packets", "1", "-f", "data", &format!("srt://127.0.0.1:{port}?mode=caller")])
            .stdin(Stdio::piped()).stdout(Stdio::null()).spawn().unwrap();
        let mut pipe = child.stdin.take().unwrap();
        // At the speed of a live stream, since SRT drops what comes late
        for part in data.chunks(data.len() / 200 + 1) {
            let _ = pipe.write_all(part);
            thread::sleep(FRAME / 2);
        }
        drop(pipe);
        child.wait().unwrap();
    })
}

/// A sender that switches between H.264 and H.265 while it sends, in both directions: the feed ends within a moment and no picture is shown wrong.
#[test]
fn a_stream_that_changes_its_codec_ends_to_be_opened_again() {
    let Some(encoder) = sender_ready("srt") else { return };
    let _streams = TestStreams;
    if !has_x265() {
        return eprintln!("no H.265 encoder in this ffmpeg; skipped");
    }
    let h265 = || encoded_clip("libx265", "320x240", 3, "mpegts", &["-preset", "ultrafast", "-tune", "zerolatency", "-x265-params", "log-level=none"]);
    let h264 = || encoded_clip(encoder, "320x240", 3, "mpegts", &[]);
    for (codec, data, next) in [(Codec::H264, [h264(), h265()].concat(), "hevc"), (Codec::H265, [h265(), h264()].concat(), "h264")] {
        let port = free_port();
        let rx = open_in_thread(NetworkStream::SrtListen { port }, OpenStop::default());
        let sender = send_transport_stream(data, port);
        let (opened_as, mut feed) = rx.recv_timeout(Duration::from_secs(20)).expect("the stream opened in time").unwrap_or_else(|why| panic!("{codec:?}: {why:?}"));
        assert_eq!(opened_as, codec);
        let mut decoder = FfmpegMedia.decoder(codec, &DecodeOptions { hardware: false }).unwrap();
        let (mut shown, mut quiet) = (0, Instant::now());
        let end = loop {
            match feed.read() {
                Ok(packet) => {
                    shown += decoder.decode(&packet).count;
                    quiet = Instant::now();
                }
                Err(end) => break end,
            }
        };
        drop(feed);
        sender.join().unwrap();
        eprintln!("{codec:?}: {shown} pictures, ended {:?} after the last one: {end:?}", quiet.elapsed());
        assert!(shown > 30, "{shown}");
        assert!(matches!(&end, FeedEnd::Error(why) if why.contains(next)), "{end:?}");
    }
}

/// Two FLV files as one: the second's video tags follow the first's, their times moved on, so its sequence header arrives again.
fn join_flv(first: &[u8], second: &[u8]) -> Vec<u8> {
    fn tags(file: &[u8]) -> Vec<&[u8]> {
        let mut out = Vec::new();
        let mut at = 13;
        while at + 11 <= file.len() {
            let size = u32::from_be_bytes([0, file[at + 1], file[at + 2], file[at + 3]]) as usize;
            out.push(&file[at..at + 11 + size + 4]);
            at += 11 + size + 4;
        }
        out
    }
    fn time(tag: &[u8]) -> u32 {
        u32::from_be_bytes([tag[7], tag[4], tag[5], tag[6]])
    }
    let mut out = first.to_vec();
    let last = tags(first).iter().map(|t| time(t)).max().unwrap_or(0);
    for tag in tags(second).into_iter().filter(|t| t[0] == 9) {
        let at = time(tag) + last + 33;
        let mut tag = tag.to_vec();
        tag[4..7].copy_from_slice(&at.to_be_bytes()[1..]);
        tag[7] = (at >> 24) as u8;
        out.extend(tag);
    }
    out
}

#[test]
fn a_sequence_header_sent_again_with_other_parameters_keeps_the_stream_working() {
    let Some(encoder) = sender_ready("rtmp") else { return };
    // 6 seconds at 320x240 in the baseline profile (longer than what is probed), then 2 at 640x360 in the high profile: one publish
    // with a new sequence header, sent as fast as it goes
    let first = encoded_clip(encoder, "320x240", 6, "flv", &["-profile:v", "baseline"]);
    let second = encoded_clip(encoder, "640x360", 2, "flv", &["-profile:v", "high"]);
    let dir = telescope_core::testing::scratch_dir("network-test");
    let file = dir.join("two.flv");
    std::fs::write(&file, join_flv(&first, &second)).unwrap();
    let port = free_port();
    let rx = open_in_thread(NetworkStream::RtmpListen { port }, OpenStop::default());
    let done = Arc::new(AtomicBool::new(false));
    let args = ["-i", file.to_str().unwrap(), "-c", "copy", "-an", "-f", "flv"].map(String::from).into_iter().chain([format!("rtmp://127.0.0.1:{port}/live/key")]).collect();
    let publisher = keep_running(args, None, done.clone());
    let feed = opened(&rx, 20);
    let decoder = FfmpegMedia.decoder(Codec::H264, &DecodeOptions { hardware: false }).expect("a software H.264 decoder");
    let mut reader = FfmpegMedia.frame_reader(feed, decoder).expect("a frame reader");
    let begin = Instant::now();
    let mut sizes = Vec::new();
    while begin.elapsed() < Duration::from_secs(20) {
        match reader.read() {
            Ok(frame) => {
                let size = (frame.frame.width, frame.frame.height);
                if sizes.last() != Some(&size) {
                    sizes.push(size);
                }
                if size == (640, 360) {
                    break;
                }
            }
            Err(end) => panic!("the stream ended with {end:?} having shown {sizes:?}"),
        }
    }
    done.store(true, Ordering::Release);
    publisher.join().unwrap();
    drop(reader);
    std::fs::remove_dir_all(&dir).unwrap();
    assert_eq!(sizes.last(), Some(&(640, 360)), "pictures seen: {sizes:?}");
}

#[test]
fn a_start_right_behind_a_stop_waits_for_the_port() {
    let _streams = TestStreams;
    let over = Duration::from_millis(400);
    let rtmp: fn(u16) -> NetworkStream = |port| NetworkStream::RtmpListen { port };
    // Homebrew's FFmpeg has no SRT
    let srt: &[fn(u16) -> NetworkStream] = if FfmpegMedia.reads_srt() { &[|port| NetworkStream::SrtListen { port }] } else { &[] };
    for stream in srt.iter().chain([&rtmp]) {
        let port = free_port();
        let (first, second) = (OpenStop::default(), OpenStop::default());
        let before = open_in_thread(stream(port), first.clone());
        thread::sleep(over);
        let after = open_in_thread(stream(port), second.clone());
        thread::sleep(over / 4);
        first.stop();
        assert_eq!(before.recv_timeout(Duration::from_secs(3)).map(|opened| opened.err()), Ok(Some(NetworkError::Stopped)));
        assert!(after.recv_timeout(over).is_err(), "it listens on port {port} now");
        second.stop();
        assert_eq!(after.recv_timeout(Duration::from_secs(3)).map(|opened| opened.err()), Ok(Some(NetworkError::Stopped)));
    }
}

/// What reads_srt says is what an open runs into.
#[test]
fn srt_is_listened_for_where_this_ffmpeg_has_it() {
    let _streams = TestStreams;
    let stop = OpenStop::default();
    let opened = open_in_thread(NetworkStream::SrtListen { port: free_port() }, stop.clone());
    let failed = opened.recv_timeout(Duration::from_millis(400)).ok();
    stop.stop();
    if failed.is_none() {
        // libsrt can't be put away while the open still runs, and on Windows the test's process would never end
        assert_eq!(opened.recv_timeout(Duration::from_secs(3)).map(|opened| opened.err()), Ok(Some(NetworkError::Stopped)));
    }
    assert_eq!(failed.is_none(), FfmpegMedia.reads_srt(), "{:?}", failed.map(|opened| opened.err()));
}

#[test]
fn a_port_another_program_holds_is_said_so() {
    let held = std::net::TcpListener::bind(("0.0.0.0", 0)).unwrap();
    let port = held.local_addr().unwrap().port();
    // A listener that wrongly waits is stopped after a while, so a failure shows up as a failure and not as a hang
    let stop = OpenStop::default();
    let guard = stop.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(30));
        guard.stop();
    });
    let result = FfmpegMedia.open_network_stream(&NetworkStream::RtmpListen { port }, &stop, &NetworkNotes::default());
    assert!(matches!(result, Err(NetworkError::PortInUse(p)) if p == port), "{:?}", result.map(|_| ()));
}

/// One transport packet of one picture never arrives: every picture shown is still right, and the ones up to the next keyframe are left out.
#[test]
fn a_lost_piece_holds_the_picture_until_the_next_keyframe() {
    use std::io::Write;
    let Some(encoder) = sender_ready("srt") else { return };
    let _streams = TestStreams;
    // A keyframe every 15 pictures, and one packet of number 50 missing
    let units = clip(encoder, 100);
    let mut decoder = FfmpegMedia.decoder(Codec::H264, &DecodeOptions { hardware: false }).unwrap();
    let pictures: Vec<_> = units.iter().map(|unit| {
        let ended = [unit, &ACCESS_UNIT_DELIMITER[..]].concat();
        decoder.decode(&Packet { data: ended, time_ns: 0 }).newest.expect("a picture for every unit").data
    }).collect();
    let mut muxer = ffmpeg().args(["-loglevel", "error", "-framerate", "30", "-f", "h264", "-i", "-", "-c", "copy", "-f", "mpegts", "-"]).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    let (mut to_muxer, all) = (muxer.stdin.take().unwrap(), units.concat());
    let writer = thread::spawn(move || to_muxer.write_all(&all));
    let mut data = muxer.wait_with_output().unwrap().stdout;
    writer.join().unwrap().unwrap();
    // The video has the first id a track gets, and each picture's first packet a mark
    let video: Vec<(usize, bool)> = data.chunks(188).enumerate().filter(|(_, p)| p[1] & 0x1f == 1 && p[2] == 0).map(|(n, p)| (n, p[1] & 0x40 != 0)).collect();
    let first = video.iter().enumerate().filter(|(_, (_, starts))| *starts).nth(50).unwrap().0;
    assert!(!video[first + 1].1, "picture 50 has a second packet");
    let lost = video[first + 1].0 * 188;
    data.drain(lost..lost + 188);

    let port = free_port();
    let rx = open_in_thread(NetworkStream::SrtListen { port }, OpenStop::default());
    let sender = send_transport_stream(data, port);
    let mut feed = opened(&rx, 20);
    let mut decoder = FfmpegMedia.decoder(Codec::H264, &DecodeOptions { hardware: false }).unwrap();
    let mut shown = Vec::new();
    // Not to the end, where the last picture may come in part
    while shown.last() != Some(&90) {
        let read = feed.read().expect("a picture");
        let number = units.iter().position(|unit| last_slice(unit) == last_slice(&read.data)).unwrap_or_else(|| panic!("a damaged picture after {shown:?}"));
        let picture = decoder.decode(&read).newest.expect("a picture").data;
        assert!(picture == pictures[number], "picture {number} is shown wrong");
        shown.push(number);
    }
    drop(feed);
    sender.join().unwrap();
    // Picture 49 goes too, since FFmpeg hands it on together with the damaged one
    assert!((40..49).chain(60..=90).all(|n| shown.contains(&n)), "{shown:?}");
    assert!((50..60).all(|n| !shown.contains(&n)), "{shown:?}");
}

/// The numbers of the pictures an RTSP camera on UDP gets on the screen when the packets in `lost` never arrive, None for one that is shown wrong.
fn shown_over_udp(units: &[Vec<u8>], pictures: &[Arc<Vec<u8>>], lost: Vec<usize>) -> Vec<Option<usize>> {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("rtsp://127.0.0.1:{}/clip", listener.local_addr().unwrap().port());
    let stop = Arc::new(AtomicBool::new(false));
    let server = udp_only_rtsp_server(listener, units.to_vec(), lost, stop.clone(), Arc::default(), Arc::default());
    let rx = open_in_thread(NetworkStream::Rtsp { url }, OpenStop::default());
    let mut feed = opened(&rx, 20);
    let mut decoder = FfmpegMedia.decoder(Codec::H264, &DecodeOptions { hardware: false }).unwrap();
    let mut shown = Vec::new();
    // Not to the end, where the last picture may come in part
    while !shown.contains(&Some(units.len() - 10)) {
        let read = feed.read().unwrap_or_else(|end| panic!("ended with {end:?} after {shown:?}"));
        if let Some(picture) = decoder.decode(&read).newest {
            shown.push(pictures.iter().position(|p| *p == picture.data));
        }
    }
    stop.store(true, Ordering::Release);
    drop(feed);
    server.join().unwrap();
    shown
}

/// One packet lost at the start, in the middle or at the end of a picture or of a keyframe: nothing wrong is shown, and the picture goes on at the next whole keyframe.
#[test]
fn a_packet_lost_on_the_way_from_an_rtsp_camera_never_smears_the_picture() {
    let Some(encoder) = sender_ready("rtp") else { return };
    let units = clip(encoder, 100); // a keyframe every 15 pictures
    let mut decoder = FfmpegMedia.decoder(Codec::H264, &DecodeOptions { hardware: false }).unwrap();
    let pictures: Vec<_> = units.iter().map(|unit| decoder.decode(&Packet { data: [unit, &ACCESS_UNIT_DELIMITER[..]].concat(), time_ns: 0 }).newest.expect("a picture for every unit").data).collect();
    let mut sequence = 0;
    let packets: Vec<Vec<usize>> = units.iter().map(|unit| packetize(unit, 0, &mut sequence).iter().map(|p| sequence_of(p) as usize).collect()).collect();
    let cases: Vec<(&str, usize, usize)> = vec![
        ("start", 50, packets[50][0]), ("middle", 50, packets[50][packets[50].len() / 2]), ("end", 50, *packets[50].last().unwrap()),
        ("keyframe parameters", 45, packets[45][0]), ("keyframe middle", 45, packets[45][packets[45].len() / 2]), ("keyframe end", 45, *packets[45].last().unwrap()),
        ("last before a keyframe", 44, *packets[44].last().unwrap()),
    ];
    let (units, pictures) = (&units, &pictures);
    let runs: Vec<_> = thread::scope(|scope| {
        let started: Vec<_> = cases.iter().map(|(name, at, lost)| (name, at, scope.spawn(move || shown_over_udp(units, pictures, vec![*lost])))).collect();
        started.into_iter().map(|(name, at, run)| (name, *at, run.join().unwrap())).collect()
    });
    for (name, at, shown) in &runs {
        let missing: Vec<usize> = (20..90).filter(|n| !shown.contains(&Some(*n))).collect();
        eprintln!("{name} of {at}: {} shown wrong, missing {missing:?}", shown.iter().filter(|s| s.is_none()).count());
    }
    for (name, _, shown) in &runs {
        assert!(shown.iter().all(Option::is_some), "{name}: a wrong picture is shown: {shown:?}");
        assert!((20..43).chain(61..=90).all(|n| shown.contains(&Some(n))), "{name}: {shown:?}");
    }
}

/// Connects to the RTMP listener at `port` from this address and starts publishing `flv` at its speed, with no answer looked at.
fn publish_by_hand(from: &str, port: u16, flv: &[u8], tags: usize) -> std::io::Result<std::net::TcpStream> {
    use std::io::{Read, Write};
    let socket = socket2::Socket::new(socket2::Domain::IPV4, socket2::Type::STREAM, None)?;
    socket.bind(&format!("{from}:0").parse::<std::net::SocketAddr>().unwrap().into())?;
    socket.connect(&format!("127.0.0.1:{port}").parse::<std::net::SocketAddr>().unwrap().into())?;
    let mut s = std::net::TcpStream::from(socket);
    s.write_all(&[&[3u8][..], &[0; 1536]].concat())?;
    let mut answer = vec![0; 1 + 2 * 1536];
    s.read_exact(&mut answer)?;
    s.write_all(&answer[1..1537])?;
    let mut answers = s.try_clone()?;
    thread::spawn(move || std::io::copy(&mut answers, &mut std::io::sink()));
    let text = |t: &str| [&[2u8][..], &(t.len() as u16).to_be_bytes(), t.as_bytes()].concat();
    let number = |n: f64| [&[0u8][..], &n.to_be_bytes()].concat();
    let connect = [text("connect"), number(1.0), vec![3, 0, 0, 9]].concat();
    let create = [text("createStream"), number(2.0), vec![5]].concat();
    let publish = [text("publish"), number(3.0), vec![5], text("telescope"), text("live")].concat();
    s.write_all(&[rtmp_head(&[2], 0, 4, 1), (1u32 << 20).to_be_bytes().to_vec()].concat())?;
    for command in [connect, create, publish] {
        s.write_all(&[rtmp_head(&[3], 0, command.len(), 20), command].concat())?;
        thread::sleep(Duration::from_millis(50));
    }
    // A moment of silence, since FFmpeg's probing waits for a sound track
    s.write_all(&[rtmp_head(&[4], 0, 161, 8), vec![0x82], vec![0xff; 160]].concat())?;
    let mut at = 13;
    for _ in 0..tags {
        let size = u32::from_be_bytes([0, flv[at + 1], flv[at + 2], flv[at + 3]]) as usize;
        let time = u32::from_be_bytes([flv[at + 7], flv[at + 4], flv[at + 5], flv[at + 6]]);
        s.write_all(&[&rtmp_head(&[6], time, size, flv[at])[..], &flv[at + 11..at + 11 + size]].concat())?;
        at += 11 + size + 4;
        thread::sleep(FRAME);
    }
    Ok(s)
}

/// A whole chunk header for the channel these bytes name.
fn rtmp_head(channel: &[u8], time: u32, size: usize, kind: u8) -> Vec<u8> {
    [channel, &time.to_be_bytes()[1..], &(size as u32).to_be_bytes()[1..], &[kind, 1, 0, 0, 0]].concat()
}

/// A stream over the memory limit ends, and its sender then leaves the port to another one.
#[cfg(not(target_os = "macos"))] // which has no second loopback address
#[test]
fn an_rtmp_stream_over_the_memory_limit_ends_and_another_sender_gets_in() {
    use std::io::Write;
    let Some(encoder) = sender_ready("rtmp") else { return };
    let flv = encoded_clip(encoder, "320x240", 3, "flv", &[]);
    let port = free_port();
    let notes = NetworkNotes::default();
    let rx = open_in_thread_with(NetworkStream::RtmpListen { port }, OpenStop::default(), notes.clone());
    thread::sleep(Duration::from_millis(300));
    let first = thread::spawn(move || {
        let mut first = publish_by_hand("127.0.0.2", port, &flv, 80).expect("the listener is up");
        for channel in 0..3 {
            let _ = first.write_all(&[rtmp_head(&[0, channel], 0, 0xff_ffff, 9), vec![0; 1 << 20]].concat());
        }
        first
    });
    let mut feed = opened(&rx, 20);
    let (mut count, mut last) = (0, Instant::now());
    while feed.read().is_ok() {
        (count, last) = (count + 1, Instant::now());
    }
    assert!(count > 0 && last.elapsed() < Duration::from_secs(3), "{count} pictures, then it took {:?} to end", last.elapsed());
    drop(first.join().unwrap());
    drop(feed);

    let rx = open_in_thread_with(NetworkStream::RtmpListen { port }, OpenStop::default(), notes);
    let done = Arc::new(AtomicBool::new(false));
    let again = done.clone();
    let insists = thread::spawn(move || while !again.load(Ordering::Acquire) {
        assert!(publish_by_hand("127.0.0.2", port, &[], 0).is_err(), "the refused sender got in");
        thread::sleep(Duration::from_millis(5));
    });
    let publisher = keep_sending(encoder, 20, &[], vec!["-f".into(), "flv".into(), format!("rtmp://127.0.0.1:{port}/live/key")], done.clone());
    read_pictures_then_stop(opened(&rx, 20));
    done.store(true, Ordering::Release);
    publisher.join().unwrap();
    insists.join().unwrap();
}

/// A camera that announces a description larger than the memory limit is turned down before any of it arrives.
#[test]
fn a_camera_description_over_the_memory_limit_is_turned_down_at_once() {
    use std::io::{Read, Write};
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    // Every try gets the same answer: Windows takes seconds to give up on a port nobody listens on
    thread::spawn(move || for mut socket in listener.incoming().flatten() {
        for number in 1.. {
            let mut request = [0; 2048];
            if !socket.read(&mut request).is_ok_and(|n| n > 0) {
                break;
            }
            let _ = socket.write_all(format!("RTSP/1.0 200 OK\r\nCSeq: {number}\r\nContent-Type: application/sdp\r\nContent-Length: {}\r\n\r\n", if number == 1 { 0 } else { 2_000_000_000 }).as_bytes());
        }
    });
    let begin = Instant::now();
    let result = FfmpegMedia.open_network_stream(&NetworkStream::Rtsp { url: format!("rtsp://127.0.0.1:{port}/clip") }, &OpenStop::default(), &NetworkNotes::default());
    assert!(matches!(result, Err(NetworkError::Failed(_))));
    assert!(begin.elapsed() < Duration::from_secs(3), "it took {:?}", begin.elapsed());
}

/// Bytes a source downloaded, in one piece per entry.
struct Downloaded {
    pieces: std::collections::VecDeque<Vec<u8>>,
    container: Container,
    now: std::io::Cursor<Vec<u8>>,
}

impl std::io::Read for Downloaded {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.now.read(buf)
    }
}

impl StreamBytes for Downloaded {
    fn next_piece(&mut self) -> Option<Piece> {
        self.now = std::io::Cursor::new(self.pieces.pop_front()?);
        Some(Piece { container: self.container, round: 0 })
    }
}

struct NoStop;

impl FeedStopper for NoStop {
    fn stop(&self) {}
}

fn downloaded(container: Container, pieces: Vec<Vec<u8>>, pace: Option<Pace>) -> Result<(Codec, Box<dyn VideoFeed>), NetworkError> {
    downloaded_with(container, pieces, pace, &NetworkNotes::default())
}

fn downloaded_with(container: Container, pieces: Vec<Vec<u8>>, pace: Option<Pace>, notes: &NetworkNotes) -> Result<(Codec, Box<dyn VideoFeed>), NetworkError> {
    let video = Box::new(Downloaded { pieces: pieces.into(), container, now: Default::default() });
    FfmpegMedia.open_byte_stream(ByteStream { video, sound: None, pace, stop: Arc::new(NoStop) }, &OpenStop::default(), notes)
}

/// Two seconds of the test picture with a tone, wrapped as `format`.
fn wrapped(video: &[&str], format: &[&str]) -> Vec<u8> {
    ffmpeg()
        .args(["-hide_banner", "-loglevel", "error", "-f", "lavfi", "-i", "testsrc2=size=320x240:rate=30", "-f", "lavfi", "-i", "sine=frequency=440:sample_rate=48000", "-t", "2", "-map", "0:v", "-pix_fmt", "yuv420p", "-c:v"])
        .args(video).args(format).arg("-").stdin(Stdio::null()).stderr(Stdio::null()).output().expect("ffmpeg runs").stdout
}

const SOUND: [&str; 4] = ["-map", "1:a", "-c:a", "aac"];
const TITLED: [&str; 4] = ["-metadata", "title=Shed", "-metadata", "service_name=Shed"];
/// One fragment for each picture and each bit of sound, as go2rtc sends them.
const A_PICTURE_EACH: [&str; 4] = ["-movflags", "frag_every_frame+empty_moov+default_base_moof", "-f", "mp4"];
const FRAGMENTED: [&str; 4] = ["-movflags", "frag_keyframe+empty_moov+default_base_moof", "-f", "mp4"];

const H265: [&str; 7] = ["libx265", "-g", "15", "-bf", "0", "-x265-params", "log-level=none"];

fn has_x265() -> bool {
    ffmpeg_output(&["-encoders"]).is_some_and(|encoders| encoders.contains("libx265"))
}

#[test]
fn downloaded_video_is_read_whatever_it_is_wrapped_in() {
    let Some(encoder) = sender_ready("http") else { return };
    let h264 = [encoder, "-g", "15", "-bf", "0"];
    for (container, format) in [
        (Container::MpegTs, [&SOUND[..], &["-f", "mpegts"]].concat()), (Container::Flv, [&SOUND[..], &["-f", "flv"]].concat()), (Container::Mp4, [&SOUND[..], &FRAGMENTED].concat()), (Container::Mp4, [&SOUND[..], &A_PICTURE_EACH].concat()),
        (Container::Matroska, [&SOUND[..], &["-f", "matroska"]].concat()), (Container::H264, vec!["-f", "h264"]), (Container::H265, vec!["-f", "hevc"]),
    ] {
        let bare = matches!(container, Container::H264 | Container::H265);
        for (codec, video) in [(Codec::H264, &h264[..]), (Codec::H265, &H265[..])] {
            if codec == Codec::H265 && !has_x265() || bare && (container == Container::H265) != (codec == Codec::H265) {
                continue;
            }
            let notes = NetworkNotes::default();
            let (got, mut feed) = downloaded_with(container, vec![wrapped(video, &[&TITLED, &format[..]].concat())], None, &notes).unwrap_or_else(|e| panic!("{container:?}: {e:?}"));
            assert_eq!(got, codec, "{container:?}");
            assert_eq!(notes.origin().title, if bare { "" } else { "Shed" }, "{container:?}");
            let pictures = std::iter::from_fn(|| feed.read().ok()).count();
            assert!((58..=60).contains(&pictures), "{container:?} {codec:?}: {pictures} pictures");
            assert_eq!(feed.read().unwrap_err(), FeedEnd::Closed);
        }
    }
}

#[test]
fn a_format_that_cannot_be_read_is_named() {
    let encoders = ffmpeg_output(&["-encoders"]).unwrap_or_default();
    for (encoder, args, codec) in [("libx265", vec!["-x265-params", "log-level=none", "-pix_fmt", "yuv420p10le"], "H.265 with 10 bits"), ("libvpx-vp9", vec!["-cpu-used", "8", "-deadline", "realtime"], "vp9"), ("libsvtav1", vec!["-preset", "12"], "av1")] {
        if !encoders.contains(encoder) {
            continue;
        }
        let data = wrapped(&[&[encoder][..], &args].concat(), &FRAGMENTED);
        let error = downloaded(Container::Mp4, vec![data], None).err();
        assert_eq!(error, Some(NetworkError::Unsupported(codec.into())));
    }
}

#[test]
fn a_stream_in_parts_is_played_at_its_own_speed() {
    let Some(encoder) = sender_ready("http") else { return };
    let part = wrapped(&[encoder, "-g", "15", "-bf", "0"], &["-f", "mpegts"]);
    let pace = Pace::default();
    pace.set(Duration::from_secs(4));
    let (_, mut feed) = downloaded(Container::MpegTs, vec![part.clone(), part], Some(pace)).ok().unwrap();
    let began = Instant::now();
    let pictures = std::iter::from_fn(|| feed.read().ok()).count();
    assert!((116..=120).contains(&pictures), "{pictures} pictures");
    let took = began.elapsed().as_secs_f64();
    assert!((3.7..=4.6).contains(&took), "4 seconds of video took {took}");
    // A stop reaches a reader that waits for the next picture
    let pace = Pace::default();
    pace.set(Duration::from_secs(4));
    let (_, feed) = downloaded(Container::MpegTs, vec![wrapped(&[encoder, "-g", "15", "-bf", "0"], &["-f", "mpegts"])], Some(pace)).ok().unwrap();
    read_pictures_then_stop(feed);
}

#[test]
fn a_stream_in_parts_that_changes_its_codec_plays_what_it_had_and_ends() {
    let Some(encoder) = sender_ready("http") else { return };
    if !has_x265() {
        return;
    }
    let parts = vec![wrapped(&H265, &["-f", "mpegts"]), wrapped(&[encoder, "-g", "15", "-bf", "0"], &["-f", "mpegts"])];
    let pace = Pace::default();
    pace.set(Duration::from_secs(2));
    let (codec, mut feed) = downloaded(Container::MpegTs, parts, Some(pace)).ok().unwrap();
    assert_eq!(codec, Codec::H265);
    let mut keys = Vec::new();
    let end = loop {
        match feed.read() {
            Ok(packet) => keys.push(feed.is_keyframe(&packet.data)),
            Err(end) => break end,
        }
    };
    assert!((58..=60).contains(&keys.len()) && keys.iter().filter(|key| **key).count() == 4 && keys[0], "{keys:?}");
    assert!(matches!(&end, FeedEnd::Error(why) if why.contains("the video changed to H.264")), "{end:?}");
}

#[test]
fn downloaded_nonsense_is_refused_and_opens_nothing_else() {
    for container in [Container::MpegTs, Container::Flv, Container::Mp4, Container::Matroska, Container::H264, Container::H265] {
        for data in [Vec::new(), b"file /etc/passwd\n".repeat(4000), vec![0xff; 100_000], vec![0; 100_000]] {
            assert!(downloaded(container, vec![data], None).is_err(), "{container:?}");
        }
    }
}
