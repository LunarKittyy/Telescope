//! The phone's microphone as it arrives, for the audio crate's worker: 10 ms pieces of 48 kHz mono s16le, each with its number. On Wi-Fi they
//! come over UDP (/v1/audio.udp), where a lost piece holds nothing up and is asked for again, otherwise over the connection itself (/v1/audio).
//! Also the reason the phone gives when it won't send any.

use crate::feeds::StopHandle;
use crate::https::{Aborter, PhoneAuth, Request, Response, Url};
use crate::net::wait_readable;
use crate::udp::{open_session, Session, HELLO, HELLO_S, NACK, SOUND_FAILED};
use std::collections::VecDeque;
use std::io::Read;
use std::time::{Duration, Instant};
use telescope_core::audio::{AudioFeed, AudioPacket};
use telescope_core::i18n::{tr, Fields};
use telescope_core::media::{FeedEnd, FeedStopper};

const OPEN_TIMEOUT: Duration = Duration::from_secs(5);
const READ_SIZE: usize = 4096;
const CONTENT_TYPE: &str = "application/x-telescope-audio";
/// A piece's number, before its sound.
const NUMBER: usize = 4;
/// Samples and bytes in a piece (AudioStream.CHUNK_BYTES on the phone).
const PIECE_SAMPLES: i64 = 480;
const PIECE_BYTES: usize = PIECE_SAMPLES as usize * 2;

/// Nothing over UDP by then: it doesn't get here (usually a firewall), use the connection.
const FIRST_S: f64 = 1.5;
/// The phone says something twice a second even while its microphone doesn't: after this it's gone.
const SILENT_S: f64 = 3.0;
/// A missing piece is asked for again this often...
const ASK_AGAIN_S: f64 = 0.03;
/// ...and no more after this, when its place has been played over.
const GIVE_UP_S: f64 = 0.25;
/// While everything comes twice, the second copy gets this long before the piece is asked for.
const COPY_S: f64 = 0.015;
/// A jump further than this is a microphone that was reopened and not pieces to ask for.
const MAX_MISSING: i32 = 50;
/// The share lost lately from which everything is sent twice, and under which it no longer is.
const TWICE: (f64, f64) = (0.01, 0.002);
const RECEIVE_BUFFER: usize = 256 << 10;

/// Which pieces came, which to ask for, and whether the link loses enough to have them all sent twice. Pure, so tests give the time.
#[derive(Default)]
struct Pieces {
    newest: Option<u32>,
    /// (number, when it was first missed, when it was last asked for).
    missing: Vec<(u32, f64, f64)>,
    /// The share lost over about the last 5 seconds.
    lost: f64,
    twice: bool,
}

impl Pieces {
    /// Notes piece n; false when it was here already.
    fn took(&mut self, n: u32, now: f64) -> bool {
        let ahead = self.newest.map_or(1, |newest| n.wrapping_sub(newest) as i32);
        if ahead <= 0 {
            let before = self.missing.len();
            self.missing.retain(|m| m.0 != n);
            return self.missing.len() < before;
        }
        self.newest = Some(n);
        if ahead <= MAX_MISSING {
            for back in (1..ahead as u32).rev() {
                self.missing.push((n.wrapping_sub(back), now, f64::NEG_INFINITY));
                self.lost += (1.0 - self.lost) * 0.002;
            }
        }
        self.lost *= 0.998;
        self.twice = self.lost > if self.twice { TWICE.1 } else { TWICE.0 };
        true
    }

    /// The pieces to ask for now.
    fn ask(&mut self, now: f64) -> Vec<u32> {
        self.missing.retain(|m| now - m.1 < GIVE_UP_S);
        let wait = if self.twice { COPY_S } else { 0.0 };
        self.missing.iter_mut().filter(|m| now - m.1 >= wait && now - m.2 >= ASK_AGAIN_S).map(|m| { m.2 = now; m.0 }).collect()
    }
}

struct Udp {
    session: Session,
    opened: Instant,
    pieces: Pieces,
    ready: VecDeque<AudioPacket>,
    /// When the phone was last heard, None before it was at all.
    heard: Option<f64>,
    /// The last hello: when, and whether it asked for everything twice.
    said: Option<(f64, bool)>,
    buf: [u8; 2048],
}

impl Udp {
    fn open(url: &str, auth: &PhoneAuth, stop: &StopHandle) -> Result<Udp, crate::https::Error> {
        let session = open_session(&format!("{url}.udp"), auth, OPEN_TIMEOUT, RECEIVE_BUFFER, &|a: Aborter| stop.watch(a))?;
        Ok(Udp { session, opened: Instant::now(), pieces: Pieces::default(), ready: VecDeque::new(), heard: None, said: None, buf: [0; 2048] })
    }

    fn send(&mut self, plain: &[u8]) {
        let sealed = self.session.seal_out.seal(plain);
        let _ = self.session.sock.send_to(&sealed, self.session.phone);
    }

    /// The next piece; None once the phone has been silent for too long.
    fn next(&mut self, stop: &StopHandle) -> Option<AudioPacket> {
        loop {
            let now = self.opened.elapsed().as_secs_f64();
            if stop.stopped() || now - self.heard.unwrap_or(0.0) > if self.heard.is_some() { SILENT_S } else { FIRST_S } {
                return None;
            }
            if self.said.is_none_or(|(at, twice)| now - at >= HELLO_S || twice != self.pieces.twice) {
                self.said = Some((now, self.pieces.twice));
                self.send(&[HELLO, self.pieces.twice.into()]); // also holds this computer's firewall open for the phone
            }
            let ask = self.pieces.ask(now);
            if !ask.is_empty() {
                self.send(&[vec![NACK], ask.iter().flat_map(|n| n.to_be_bytes()).collect()].concat());
            }
            if let Some(piece) = self.ready.pop_front() {
                return Some(piece);
            }
            let wait = if self.pieces.missing.is_empty() { self.said.map_or(0.0, |s| s.0 + HELLO_S - now) } else { ASK_AGAIN_S / 3.0 };
            if wait_readable(&self.session.sock, Duration::from_secs_f64(wait.clamp(0.001, HELLO_S))) {
                self.receive();
            }
        }
    }

    fn receive(&mut self) {
        for _ in 0..64 {
            let Ok((n, from)) = self.session.sock.recv_from(&mut self.buf) else { return };
            if from.ip() != self.session.phone.ip() {
                continue;
            }
            let Some((number, sound)) = self.session.seal_in.open_in_place(&mut self.buf[..n]).and_then(|plain| plain.split_first_chunk::<NUMBER>()) else { continue };
            // The phone's port as a NAT on the way sees it
            self.session.phone = from;
            let now = self.opened.elapsed().as_secs_f64();
            self.heard = Some(now);
            let number = u32::from_be_bytes(*number);
            if sound.len() == PIECE_BYTES && self.pieces.took(number, now) {
                self.ready.push_back(piece(number, sound));
            }
        }
    }
}

fn piece(number: u32, sound: &[u8]) -> AudioPacket {
    AudioPacket { data: sound.to_vec(), time_ns: telescope_core::time::monotonic_ns(), at: Some(i64::from(number) * PIECE_SAMPLES) }
}

enum Way {
    Udp(Box<Udp>),
    Connection(Response),
}

/// The phone's microphone, over UDP or over the connection once that didn't work out.
pub struct AudioStream {
    url: String,
    auth: PhoneAuth,
    way: Way,
    stop: StopHandle,
}

impl AudioStream {
    fn connection(url: &str, auth: &PhoneAuth, stop: &StopHandle) -> Result<Response, String> {
        let watch = |a: Aborter| stop.watch(a);
        let resp = auth.open_any(Request::get(url, OPEN_TIMEOUT).watched(&watch)).map_err(|_| tr("Can't reach the phone's microphone."))?;
        if !(200..300).contains(&resp.status) {
            return Err(refusal(resp));
        }
        // Anything else played as sound would be a loud noise in someone's call
        if !resp.content_type().contains(CONTENT_TYPE) {
            log::warn!("The phone's microphone came as {}", resp.content_type());
            return Err(tr("Can't reach the phone's microphone."));
        }
        Ok(resp)
    }
}

impl AudioFeed for AudioStream {
    fn read(&mut self) -> Result<AudioPacket, FeedEnd> {
        if let Way::Udp(udp) = &mut self.way {
            if let Some(piece) = udp.next(&self.stop) {
                return Ok(piece);
            }
            if self.stop.stopped() {
                return Err(FeedEnd::Stopped);
            }
            if udp.heard.is_some() {
                return Err(FeedEnd::Closed);
            }
            log::info!("The phone's microphone doesn't get here over UDP; using the connection");
            SOUND_FAILED.mark(&Url::hostname(&self.url).unwrap_or_default());
            self.way = Way::Connection(AudioStream::connection(&self.url, &self.auth, &self.stop).map_err(FeedEnd::Error)?);
        }
        let Way::Connection(resp) = &mut self.way else { return Err(FeedEnd::Closed) };
        let mut buf = [0u8; NUMBER + PIECE_BYTES];
        match resp.read_exact(&mut buf) {
            Ok(()) => Ok(piece(u32::from_be_bytes([buf[0], buf[1], buf[2], buf[3]]), &buf[NUMBER..])),
            Err(_) if self.stop.stopped() => Err(FeedEnd::Stopped),
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => Err(FeedEnd::Closed),
            Err(e) => Err(FeedEnd::Error(e.to_string())),
        }
    }

    fn stopper(&self) -> Option<Box<dyn FeedStopper>> {
        Some(Box::new(self.stop.clone()))
    }
}

/// Opens url ("<stream base>/audio"); the error is what the Microphone card shows.
pub fn open_audio(url: &str, auth: &PhoneAuth) -> Result<AudioStream, String> {
    let stop = StopHandle::default();
    let host = Url::hostname(url).unwrap_or_default();
    // Over USB the phone is a port on this computer: UDP can't get there and there's nothing to lose on the way
    let here = host == "localhost" || host.parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback());
    let udp = (!here && !SOUND_FAILED.has(&host)).then(|| Udp::open(url, auth, &stop));
    let way = match udp {
        Some(Ok(udp)) => Way::Udp(Box::new(udp)),
        // The next try asks for UDP again, where a connection would last as long as the microphone is on
        Some(Err(e)) if e.unreachable() => return Err(tr("Can't reach the phone's microphone.")),
        // A phone that won't give its microphone says why over the connection
        _ => Way::Connection(AudioStream::connection(url, auth, &stop)?),
    };
    Ok(AudioStream { url: url.to_string(), auth: auth.clone(), way, stop })
}

/// _phone_reason: the phone's {"code", "error"} as a sentence of this app's.
fn refusal(mut resp: Response) -> String {
    let status = resp.status;
    match resp.read_capped(READ_SIZE).map_err(|_| ()).and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).map_err(|_| ())) {
        Ok(body) => {
            let english = body.get("error").and_then(|e| e.as_str()).filter(|e| !e.is_empty()).map(str::to_string)
                .unwrap_or_else(|| format!("HTTP {status}"));
            phone_mic_reason(body.get("code").and_then(|c| c.as_str()), &english)
        }
        Err(()) => tr("The phone rejected the microphone request (HTTP {code}).").field("code", status.to_string()),
    }
}

/// Why the phone's microphone can't be used, from its code; a phone that sends none, or one this app doesn't know,
/// gets its English as it is.
pub fn phone_mic_reason(code: Option<&str>, english: &str) -> String {
    match code {
        Some("mic_none") => tr("No microphone"),
        Some("mic_not_streaming") => tr("Not streaming"),
        Some("mic_permission") => tr("Allow the microphone in Telescope on the phone"),
        Some("mic_open_app") => tr("Open Telescope on the phone once, then try again"),
        Some("mic_in_use") => tr("The phone's microphone is in use"),
        _ => english.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::https::testing::*;
    use crate::net::recv_within;
    use crate::udp::{udp_failed, Seal, TO_DESKTOP, TO_PHONE};
    use base64::Engine;
    use std::io::Write;
    use std::sync::{Arc, Mutex};

    /// Numbered pieces as the phone sends them, each filled with its number.
    fn sent(numbers: &[u32]) -> Vec<Vec<u8>> {
        numbers.iter().map(|n| [n.to_be_bytes().to_vec(), (*n as i16).to_le_bytes().repeat(PIECE_SAMPLES as usize)].concat()).collect()
    }

    fn numbers(packets: &[AudioPacket]) -> Vec<i64> {
        packets.iter().map(|p| p.at.unwrap() / PIECE_SAMPLES).collect()
    }

    #[test]
    fn stopping_ends_a_read_on_a_silent_phone() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let (mut conn, _) = listener.accept().unwrap();
            let _ = conn.read(&mut [0u8; 1024]);
            conn.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/x-telescope-audio\r\n\r\n").unwrap();
            std::thread::sleep(Duration::from_secs(10));
        });
        let mut feed = open_audio(&format!("http://127.0.0.1:{port}/v1/audio"), &PhoneAuth::new("t", "")).unwrap();
        let stopper = feed.stopper().unwrap();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            stopper.stop();
        });
        let started = std::time::Instant::now();
        assert!(feed.read().is_err());
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn the_connections_pieces_come_with_their_place() {
        let server = serve(Some("phone"), Arc::new(|_req| (200, "application/x-telescope-audio".into(), sent(&[7, 8, 11]).concat())));
        let auth = PhoneAuth::new("tok", &pin_of("phone"));
        let mut feed = open_audio(&format!("{}/v1/audio", server.base(true)), &auth).unwrap();
        let got: Vec<AudioPacket> = std::iter::from_fn(|| feed.read().ok()).collect();
        assert_eq!(numbers(&got), [7, 8, 11]);
        assert_eq!(got[2].data, sent(&[11])[0][NUMBER..]);
        assert!(matches!(feed.read(), Err(FeedEnd::Closed)));
        let seen = server.seen.lock().unwrap().clone();
        // Over this computer's own address (USB) there's nothing to gain from UDP
        assert_eq!((seen.len(), seen[0].path.as_str(), seen[0].auth.as_deref()), (1, "/v1/audio", Some("Bearer tok")));
    }

    #[test]
    fn a_missing_piece_is_asked_for_until_it_comes_or_its_place_is_over() {
        let mut p = Pieces::default();
        assert!(p.took(5, 0.0) && p.took(8, 0.0));
        assert_eq!(p.ask(0.0), [6, 7]);
        assert_eq!(p.ask(0.01), [0u32; 0]);
        assert!(p.took(7, 0.02));
        assert!(!p.took(7, 0.02) && !p.took(8, 0.02) && !p.took(3, 0.02), "each only once, and none from before the start");
        assert_eq!(p.ask(ASK_AGAIN_S), [6]);
        assert_eq!(p.ask(GIVE_UP_S), [0u32; 0]);
        assert!(!p.took(6, GIVE_UP_S));
        assert!(p.took(8 + MAX_MISSING as u32 + 1, 1.0));
        assert!(p.ask(1.0).is_empty(), "a microphone that was reopened");
    }

    #[test]
    fn the_numbers_run_over_without_a_gap() {
        let mut p = Pieces::default();
        assert!(p.took(u32::MAX - 1, 0.0) && p.took(1, 0.0));
        assert_eq!(p.ask(0.0), [u32::MAX, 0]);
    }

    #[test]
    fn everything_comes_twice_only_while_the_link_loses_a_lot() {
        let mut p = Pieces::default();
        let mut n = 0u32;
        let mut run = |p: &mut Pieces, pieces: u32, lose_every: u32| {
            for _ in 0..pieces {
                n += 1;
                if !n.is_multiple_of(lose_every) {
                    p.took(n, f64::from(n) * 0.01);
                }
            }
        };
        run(&mut p, 2000, 500);
        assert!(!p.twice, "0.2% lost");
        run(&mut p, 1000, 20);
        assert!(p.twice, "5% lost");
        run(&mut p, 200, u32::MAX);
        assert!(p.twice, "2 good seconds aren't enough to believe it");
        run(&mut p, 2000, u32::MAX);
        assert!(!p.twice);
    }

    /// A phone sending its microphone over UDP: pieces 0 to 9 without 4, which it sends when asked. What it was told goes into `told`.
    fn udp_phone(silent: bool) -> (String, Arc<Mutex<Vec<Vec<u8>>>>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://127.0.0.1:{}/v1/audio", listener.local_addr().unwrap().port());
        let told: Arc<Mutex<Vec<Vec<u8>>>> = Arc::default();
        let t = told.clone();
        std::thread::spawn(move || {
            for mut conn in listener.incoming().flatten() {
                let (mut head, mut byte) = (Vec::new(), [0u8; 1]);
                while !head.ends_with(b"\r\n\r\n") && conn.read(&mut byte).is_ok_and(|n| n == 1) {
                    head.push(byte[0]);
                }
                let head = String::from_utf8_lossy(&head).to_string();
                let Some(port) = head.split_once("/v1/audio.udp?port=").and_then(|(_, r)| r.split(' ').next()?.parse::<u16>().ok()) else {
                    let _ = conn.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/x-telescope-audio\r\nConnection: close\r\n\r\n");
                    let _ = conn.write_all(&sent(&[1, 2]).concat());
                    continue;
                };
                let t = t.clone();
                std::thread::spawn(move || {
                    let sock = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
                    let hello = serde_json::json!({"key": base64::engine::general_purpose::STANDARD.encode([3u8; 32]), "port": sock.local_addr().unwrap().port()});
                    let _ = conn.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/x-telescope-udp\r\n\r\n{hello}\n").as_bytes());
                    let (mut out, mut back) = (Seal::new(&[3; 32], TO_DESKTOP).unwrap(), Seal::new(&[3; 32], TO_PHONE).unwrap());
                    if !silent {
                        for piece in sent(&[0, 1, 2, 3, 5, 6, 7, 8, 9]) {
                            sock.send_to(&out.seal(&piece), ("127.0.0.1", port)).unwrap();
                        }
                    }
                    sock.set_nonblocking(true).unwrap();
                    let mut buf = [0u8; 2048];
                    while let Ok((n, from)) = recv_within(&sock, &mut buf, Duration::from_secs(3)) {
                        let Some(said) = back.open(&buf[..n]) else { continue };
                        let asked = said[0] == NACK;
                        t.lock().unwrap().push(said); // before the answer: the test looks as soon as that comes
                        if asked {
                            let _ = sock.send_to(&out.seal(&sent(&[4])[0]), from);
                        }
                    }
                });
            }
        });
        (url, told)
    }

    fn over_udp(url: &str) -> AudioStream {
        let (auth, stop) = (PhoneAuth::new("t", ""), StopHandle::default());
        let way = Way::Udp(Box::new(Udp::open(url, &auth, &stop).unwrap()));
        AudioStream { url: url.into(), auth, way, stop }
    }

    #[test]
    fn a_piece_lost_on_the_way_is_sent_again() {
        let (url, told) = udp_phone(false);
        let mut feed = over_udp(&url);
        let got: Vec<AudioPacket> = (0..10).map(|_| feed.read().unwrap()).collect();
        assert_eq!(numbers(&got), [0, 1, 2, 3, 5, 6, 7, 8, 9, 4]);
        let told = told.lock().unwrap();
        assert_eq!(told[0], [HELLO, 0]);
        assert_eq!(told[1], [NACK, 0, 0, 0, 4]);
    }

    #[test]
    fn a_phone_not_heard_over_udp_is_listened_to_over_the_connection() {
        let (url, _told) = udp_phone(true);
        let mut feed = over_udp(&url);
        assert_eq!(numbers(&[feed.read().unwrap(), feed.read().unwrap()]), [1, 2]);
        assert!(SOUND_FAILED.has("127.0.0.1") && !udp_failed("127.0.0.1"), "the video still goes over UDP");
    }

    #[test]
    fn a_refused_microphone_says_the_phones_reason() {
        let server = serve(Some("phone"), Arc::new(|_req| (409, "application/json".into(), br#"{"code": "mic_permission", "error": "no permission"}"#.to_vec())));
        let auth = PhoneAuth::new("tok", &pin_of("phone"));
        assert_eq!(open_audio(&format!("{}/v1/audio", server.base(true)), &auth).err().unwrap(), "Allow the microphone in Telescope on the phone");
        let unknown = serve(Some("phone"), Arc::new(|_req| (409, "application/json".into(), br#"{"code": "mic_new", "error": "Something new"}"#.to_vec())));
        assert_eq!(open_audio(&format!("{}/v1/audio", unknown.base(true)), &auth).err().unwrap(), "Something new");
        let plain = serve(Some("phone"), Arc::new(|_req| (503, "text/plain".into(), b"busy".to_vec())));
        assert_eq!(open_audio(&format!("{}/v1/audio", plain.base(true)), &auth).err().unwrap(), "The phone rejected the microphone request (HTTP 503).");
        let page = serve(Some("phone"), Arc::new(|_req| (200, "text/html".into(), b"<html>".to_vec())));
        assert!(open_audio(&format!("{}/v1/audio", page.base(true)), &auth).is_err(), "not played as sound");
        assert_eq!(open_audio("https://127.0.0.1:1/v1/audio", &auth).err().unwrap(), "Can't reach the phone's microphone.");
    }
}
