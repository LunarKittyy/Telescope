//! Playlists served by a small server of our own, read as the bytes FFmpeg would get.

use super::client::{Client, HttpError};
use super::hls::{self, Hls};
use super::http_tests::{reply, serve};
use std::io::{Read, Write};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use telescope_core::media::{Container, FeedStopper, Pace, Piece, StreamBytes};

const SIZE: (u32, u32) = (1920, 1080);

fn open(url: &str) -> Result<(Hls, Option<Hls>, Client), HttpError> {
    let (client, url) = Client::new(url)?;
    let answer = client.get(&url, None)?;
    let (video, sound) = hls::open(&client, answer, SIZE, &Pace::default())?;
    Ok((video, sound, client))
}

/// The pieces read until `bytes` of them are in, each as text.
fn pieces(hls: &mut Hls, bytes: usize) -> Vec<(Piece, String)> {
    let (mut out, mut total) = (Vec::<(Piece, String)>::new(), 0);
    while total < bytes {
        let mut buf = [0; 64];
        match hls.read(&mut buf).unwrap() {
            0 => match hls.next_piece() {
                Some(piece) => out.push((piece, String::new())),
                None => break,
            },
            n => {
                total += n;
                out.last_mut().expect("a piece comes first").1 += std::str::from_utf8(&buf[..n]).unwrap();
            }
        }
    }
    out
}

fn path(request: &str) -> &str {
    request.split(' ').nth(1).unwrap_or("")
}

fn playlist(text: String) -> Vec<u8> {
    reply("200 OK", "text/plain", text.as_bytes())
}

/// A live playlist of 1 s segments: each load has one more. A segment's bytes are its number in brackets.
fn live(target: u32, extra: impl Fn(u64) -> String + Send + 'static) -> (u16, Arc<Mutex<Vec<String>>>) {
    let loads = AtomicU64::new(0);
    serve(move |request| match path(request).trim_start_matches('/') {
        "live.m3u8" => {
            let first = loads.fetch_add(1, Ordering::SeqCst);
            let segments: String = (first..first + 4).map(|n| format!("{}#EXTINF:0.2,\n{n}.ts\n", extra(n))).collect();
            playlist(format!("#EXTM3U\n#EXT-X-TARGETDURATION:{target}\n#EXT-X-MEDIA-SEQUENCE:{first}\n{segments}"))
        }
        other => reply("200 OK", "video/mp2t", format!("[{}]", other.trim_end_matches(".ts")).as_bytes()),
    })
}

#[test]
fn a_live_playlist_is_played_from_its_last_segment_on() {
    let (port, seen) = live(1, |_| String::new());
    let (mut hls, sound, _) = open(&format!("http://admin:pw@127.0.0.1:{port}/live.m3u8")).unwrap();
    assert!(sound.is_none());
    assert_eq!(pieces(&mut hls, 9), [(Piece { container: Container::MpegTs, round: 0 }, "[3][4][5]".into())]);
    assert!(seen.lock().unwrap().iter().all(|r| r.contains("uthorization: Basic")), "the login goes with every part");
}

#[test]
fn a_new_header_or_a_break_starts_a_new_piece() {
    let extra = |n| match n {
        4 => "#EXT-X-DISCONTINUITY\n".to_string(),
        5 => "#EXT-X-MAP:URI=\"head\"\n".into(),
        _ => String::new(),
    };
    let (port, _) = live(1, extra);
    let (mut hls, ..) = open(&format!("http://127.0.0.1:{port}/live.m3u8")).unwrap();
    let got = pieces(&mut hls, 15);
    let kinds: Vec<_> = got.iter().map(|(piece, text)| (piece.container, piece.round, text.as_str())).collect();
    assert_eq!(kinds, [(Container::MpegTs, 0, "[3]"), (Container::MpegTs, 1, "[4]"), (Container::Mp4, 1, "[head][5]")]);
}

#[test]
fn low_latency_parts_are_asked_for_before_they_exist() {
    // The request for a part that isn't there yet is answered with it in the list, as a server that blocks does
    let (port, seen) = serve(|request| {
        let asked = path(request);
        if !asked.starts_with("/live.m3u8") {
            return reply("200 OK", "video/mp4", format!("[{}]", asked.trim_start_matches('/')).as_bytes());
        }
        let value = |name: &str| asked.split(['?', '&']).find_map(|p| p.strip_prefix(name)?.parse::<u64>().ok());
        let (segment, part) = value("_HLS_msn=").zip(value("_HLS_part=")).unwrap_or((7, 1));
        let parts: String = (0..=part.min(3)).map(|p| format!("#EXT-X-PART:DURATION=0.1,URI=\"{segment}.{p}\"{}\n", if p == 0 { ",INDEPENDENT=YES" } else { "" })).collect();
        let done = if part == 3 { format!("#EXTINF:0.4,\n{segment}\n") } else { String::new() };
        playlist(format!("#EXTM3U\n#EXT-X-TARGETDURATION:1\n#EXT-X-SERVER-CONTROL:CAN-BLOCK-RELOAD=YES\n#EXT-X-PART-INF:PART-TARGET=0.1\n#EXT-X-MEDIA-SEQUENCE:{}\n#EXT-X-MAP:URI=\"head\"\n#EXTINF:0.4,\n{}\n{parts}{done}", segment - 1, segment - 1))
    });
    let (mut hls, ..) = open(&format!("http://127.0.0.1:{port}/live.m3u8?key=1")).unwrap();
    let got = pieces(&mut hls, 36);
    assert_eq!(got.iter().map(|(_, text)| text.as_str()).collect::<Vec<_>>(), ["[head][7.0][7.1][7.2][7.3][8.0][8.1]"]);
    assert!(seen.lock().unwrap().iter().any(|r| path(r) == "/live.m3u8?key=1&_HLS_msn=7&_HLS_part=2"));
}

#[test]
fn too_far_behind_it_goes_on_at_the_live_end() {
    let (port, _) = live(1, |_| String::new());
    let (mut hls, ..) = open(&format!("http://127.0.0.1:{port}/live.m3u8")).unwrap();
    assert_eq!(pieces(&mut hls, 3)[0].1, "[3]");
    // Loads the reader missed: the segment after the last one played is no longer listed
    for _ in 0..8 {
        let mut answer = Vec::new();
        let (client, url) = Client::new(&format!("http://127.0.0.1:{port}/live.m3u8")).unwrap();
        client.get(&url, None).unwrap().body.read_to_end(&mut answer).unwrap();
    }
    assert_eq!(pieces(&mut hls, 4), [(Piece { container: Container::MpegTs, round: 0 }, "[12]".into())]);
}

#[test]
fn a_missing_part_is_left_out_and_a_server_that_only_fails_ends_it() {
    let broken = Arc::new(AtomicU64::new(4));
    let (from, loads) = (broken.clone(), AtomicU64::new(0));
    let (port, _) = serve(move |request| match path(request) {
        "/live.m3u8" => {
            let first = loads.fetch_add(1, Ordering::SeqCst);
            playlist(format!("#EXTM3U\n#EXT-X-TARGETDURATION:1\n#EXT-X-MEDIA-SEQUENCE:{first}\n{}", (first..first + 4).map(|n| format!("#EXTINF:0.2,\n{n}\n")).collect::<String>()))
        }
        part => {
            let number: u64 = part[1..].parse().unwrap();
            let from = from.load(Ordering::SeqCst);
            if number == from || (from == 0 && number > 6) { reply("404 Gone", "", b"") } else { reply("200 OK", "", format!("[{number}]").as_bytes()) }
        }
    });
    let (mut hls, _, client) = open(&format!("http://127.0.0.1:{port}/live.m3u8")).unwrap();
    assert_eq!(pieces(&mut hls, 6).iter().map(|(_, text)| text.as_str()).collect::<Vec<_>>(), ["[3]", "[5]"]);
    broken.store(0, Ordering::SeqCst);
    let mut buf = [0; 64];
    let error = std::iter::from_fn(|| match hls.read(&mut buf) {
        Ok(0) => hls.next_piece().map(|_| None),
        Ok(_) => Some(None),
        Err(e) => Some(Some(e)),
    }).flatten().next();
    assert!(error.is_some());
    assert_eq!(client.last_error(), Some(HttpError::NotFound));
}

#[test]
fn nothing_but_http_is_opened_whatever_a_playlist_says() {
    for (text, why) in [
        ("#EXTM3U\n#EXTINF:0.2,\nfile:///etc/hostname\n", "isn't http"), ("#EXTM3U\n#EXT-X-MAP:URI=\"file:///etc/hostname\"\n#EXTINF:0.2,\na\n", "isn't http"),
        ("#EXTM3U\n#EXTINF:0.2,\nconcat:/etc/hostname|x\n", "isn't http"),
    ] {
        let (port, _) = serve(move |_| playlist(text.into()));
        let (mut hls, _, client) = open(&format!("http://127.0.0.1:{port}/x")).unwrap();
        let mut buf = [0; 64];
        while hls.next_piece().is_some() || hls.read(&mut buf).is_ok_and(|n| n == 0) {}
        assert!(client.last_error().unwrap().to_string().contains(why), "{text}: {:?}", client.last_error());
    }
    // A master playlist that leads to itself, and a redirect that never ends
    let (port, _) = serve(|_| playlist("#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=1\nx\n".into()));
    assert!(open(&format!("http://127.0.0.1:{port}/x")).is_err());
    let (port, seen) = serve(|_| b"HTTP/1.1 302 Found\r\nLocation: /x\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec());
    assert!(open(&format!("http://127.0.0.1:{port}/x")).is_err());
    assert!(seen.lock().unwrap().len() < 10);
}

#[test]
fn a_connection_too_slow_for_a_quality_gets_a_lower_one() {
    let loads = AtomicU64::new(0);
    let (port, _) = serve(move |request| match path(request) {
        "/x" => playlist("#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=9,RESOLUTION=1920x1080\nhigh.m3u8\n#EXT-X-STREAM-INF:BANDWIDTH=5,RESOLUTION=640x360\nlow.m3u8\n".into()),
        list if list.ends_with(".m3u8") => {
            let first = loads.fetch_add(1, Ordering::SeqCst);
            playlist(format!("#EXTM3U\n#EXT-X-TARGETDURATION:1\n#EXT-X-MEDIA-SEQUENCE:{first}\n{}", (first..first + 4).map(|n| format!("#EXTINF:0.05,\n{}{n}\n", &list[1..2])).collect::<String>()))
        }
        part => {
            if part.starts_with("/h") {
                std::thread::sleep(Duration::from_millis(100));
            }
            reply("200 OK", "", format!("[{}]", &part[1..2]).as_bytes())
        }
    });
    let (mut hls, ..) = open(&format!("http://127.0.0.1:{port}/x")).unwrap();
    let text: String = pieces(&mut hls, 15).into_iter().map(|(_, text)| text).collect();
    assert!(text.starts_with("[h][h]") && text.ends_with("[l][l]"), "{text}");
}

#[test]
fn a_stop_ends_the_wait_for_the_next_part() {
    let (port, _) = serve(|request| if path(request) == "/x" { playlist("#EXTM3U\n#EXT-X-TARGETDURATION:9\n#EXTINF:9,\na\n".into()) } else { reply("200 OK", "", b"[a]") });
    let (mut hls, _, client) = open(&format!("http://127.0.0.1:{port}/x")).unwrap();
    pieces(&mut hls, 3);
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(100));
        client.stopper().stop();
    });
    let began = std::time::Instant::now();
    assert!(hls.read(&mut [0; 64]).is_err());
    assert!(began.elapsed() < Duration::from_secs(2));
}

#[test]
fn a_stop_ends_a_request_the_server_holds() {
    // The first says nothing to a request for a part, the second nothing to one for the next low-latency playlist, the third stops in the middle of a part
    let low = "#EXTM3U\n#EXT-X-TARGETDURATION:1\n#EXT-X-SERVER-CONTROL:CAN-BLOCK-RELOAD=YES\n#EXT-X-PART-INF:PART-TARGET=0.2\n#EXT-X-PART:DURATION=0.2,URI=\"a\",INDEPENDENT=YES\n";
    for (list, held, start) in [("#EXTM3U\n#EXT-X-TARGETDURATION:1\n#EXTINF:1,\na\n", "/a", ""), (low, "/x?_HLS", ""), ("#EXTM3U\n#EXT-X-TARGETDURATION:1\n#EXTINF:1,\na\n", "/a", "HTTP/1.1 200 OK\r\n\r\n[a")] {
        let port = holding(list, held, start);
        let (mut hls, _, client) = open(&format!("http://127.0.0.1:{port}/x")).unwrap();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            client.stopper().stop();
        });
        let began = std::time::Instant::now();
        let mut buf = [0; 64];
        while hls.read(&mut buf).is_ok() {
            hls.next_piece();
        }
        assert!((Duration::from_millis(290)..Duration::from_secs(2)).contains(&began.elapsed()), "{held}: {:?}", began.elapsed());
    }
}

/// A server that sends no more than `start` in answer to requests beginning with `held`, and holds on to them.
fn holding(list: &'static str, held: &'static str, start: &'static str) -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let mut kept = Vec::new();
        for mut conn in listener.incoming().flatten() {
            let mut request = [0; 2048];
            let n = conn.read(&mut request).unwrap_or(0);
            let asked = String::from_utf8_lossy(&request[..n]).into_owned();
            if path(&asked).starts_with(held) {
                let _ = conn.write_all(start.as_bytes());
                kept.push(conn);
            } else {
                let _ = conn.write_all(&if path(&asked) == "/a" { reply("200 OK", "", b"[a]") } else { playlist(list.into()) });
            }
        }
    });
    port
}

#[test]
fn a_lower_quality_that_cant_be_had_is_no_end() {
    let asked = Arc::new(AtomicU64::new(0));
    let (loads, tries) = (AtomicU64::new(0), asked.clone());
    let (port, _) = serve(move |request| match path(request) {
        "/x" => playlist("#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=9,RESOLUTION=1920x1080\nhigh.m3u8\n#EXT-X-STREAM-INF:BANDWIDTH=5,RESOLUTION=640x360\nlow.m3u8\n".into()),
        // There from the third time on
        "/low.m3u8" if tries.fetch_add(1, Ordering::SeqCst) < 2 => reply("503 Busy", "", b""),
        list if list.ends_with(".m3u8") => {
            let first = loads.fetch_add(1, Ordering::SeqCst);
            playlist(format!("#EXTM3U\n#EXT-X-TARGETDURATION:1\n#EXT-X-MEDIA-SEQUENCE:{first}\n{}", (first..first + 4).map(|n| format!("#EXTINF:0.05,\n{}{n}\n", &list[1..2])).collect::<String>()))
        }
        part => {
            if part.starts_with("/h") {
                std::thread::sleep(Duration::from_millis(100));
            }
            reply("200 OK", "", format!("[{}]", &part[1..2]).as_bytes())
        }
    });
    let (mut hls, ..) = open(&format!("http://127.0.0.1:{port}/x")).unwrap();
    let text: String = pieces(&mut hls, 27).into_iter().map(|(_, text)| text).collect();
    assert!(text.starts_with("[h][h][h][h][h][h]") && text.ends_with("[l][l]"), "{text}");
}
