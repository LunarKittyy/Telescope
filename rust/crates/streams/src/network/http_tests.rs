use super::*;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
use telescope_core::media::FeedEnd;

pub(super) fn jpeg(tag: u8) -> Vec<u8> {
    let mut data = vec![0xff, 0xd8];
    data.extend(std::iter::repeat_n(tag, 200));
    data.extend([0xff, 0xd9]);
    data
}

/// Serves `answer(request)` to each connection on a local port, one request per connection, and keeps the requests.
pub(super) fn serve(answer: impl Fn(&str) -> Vec<u8> + Send + 'static) -> (u16, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    std::thread::spawn(move || {
        for mut conn in listener.incoming().flatten() {
            let mut request = Vec::new();
            let mut byte = [0u8; 1];
            while !request.ends_with(b"\r\n\r\n") && conn.read(&mut byte).unwrap_or(0) == 1 {
                request.push(byte[0]);
            }
            let request = String::from_utf8_lossy(&request).into_owned();
            let reply = answer(&request);
            log.lock().unwrap().push(request);
            let _ = conn.write_all(&reply);
        }
    });
    (port, seen)
}

pub(super) fn reply(status: &str, kind: &str, body: &[u8]) -> Vec<u8> {
    let mut out = format!("HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nConnection: close\r\n\r\n").into_bytes();
    out.extend(body);
    out
}

pub(super) fn multipart(pictures: &[Vec<u8>]) -> Vec<u8> {
    let mut body = Vec::new();
    for p in pictures {
        body.extend(format!("--frame\r\nContent-Type: image/jpeg\r\nContent-Length: {}\r\n\r\n", p.len()).as_bytes());
        body.extend(p);
        body.extend(b"\r\n");
    }
    body.extend(b"--frame--\r\n");
    reply("200 OK", "multipart/x-mixed-replace; boundary=frame", &body)
}

fn http_source(url: String) -> NetworkSource {
    NetworkSource::new(tests::Scripted::new(vec![]), NetworkStream::Http { url })
}

#[test]
fn a_multipart_stream_gives_one_jpeg_per_packet_and_sends_the_login() {
    let pictures = [jpeg(1), jpeg(2), jpeg(3)];
    let sent = pictures.to_vec();
    let (port, seen) = serve(move |_| multipart(&sent));
    let source = http_source(format!("http://user:p%40ss@127.0.0.1:{port}/video"));
    let (codec, mut feed) = source.open_feed().ok().unwrap();
    assert_eq!(codec, Codec::Mjpeg);
    for picture in &pictures {
        assert_eq!(&feed.read().unwrap().data, picture);
    }
    assert_eq!(feed.read().unwrap_err(), FeedEnd::Closed);
    assert_eq!(source.waiting_text(), "");
    let request = seen.lock().unwrap()[0].clone();
    assert!(request.starts_with("GET /video HTTP/1.1"), "{request}");
    // "user:p@ss" in Basic
    assert!(request.contains("uthorization: Basic dXNlcjpwQHNz"), "{request}");
    assert!(!request.contains("p%40ss"), "the login isn't in the path or the host");
}

/// A camera that sends /video on to `target` and wants the login there.
fn redirects_to(target: String) -> (u16, Arc<Mutex<Vec<String>>>) {
    serve(move |request| {
        if request.starts_with("GET /video ") {
            format!("HTTP/1.1 301 Moved\r\nLocation: {target}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").into_bytes()
        } else if request.contains("uthorization: Basic") {
            multipart(&[jpeg(1)])
        } else {
            reply("401 Unauthorized", "text/plain", b"")
        }
    })
}

#[test]
fn a_redirect_keeps_the_login_only_on_the_same_camera() {
    let (port, _) = redirects_to("/video/".into());
    assert!(http_source(format!("http://admin:pw@127.0.0.1:{port}/video")).open_feed().is_ok());
    // Another port or another host name never hears it
    let (other, heard) = redirects_to(String::new());
    for target in [format!("http://127.0.0.1:{other}/x"), format!("http://localhost:{other}/x")] {
        let (port, _) = redirects_to(target.clone());
        assert!(http_source(format!("http://admin:pw@127.0.0.1:{port}/video")).open_feed().is_err(), "{target}");
    }
    let heard = heard.lock().unwrap();
    assert!(!heard.is_empty() && heard.iter().all(|r| !r.contains("uthorization")), "{heard:?}");
}

#[test]
fn a_single_jpeg_answer_is_polled_for_more() {
    let count = Arc::new(AtomicUsize::new(0));
    let n = count.clone();
    let (port, _) = serve(move |_| reply("200 OK", "image/jpeg", &jpeg(n.fetch_add(1, Ordering::SeqCst) as u8)));
    let source = http_source(format!("http://127.0.0.1:{port}/capture"));
    let (codec, mut feed) = source.open_feed().ok().unwrap();
    assert_eq!(codec, Codec::Mjpeg);
    assert_eq!(source.fps(), 5, "the rate a snapshot address is asked at");
    let started = std::time::Instant::now();
    let tags: Vec<u8> = (0..3).map(|_| feed.read().unwrap().data[2]).collect();
    assert_eq!(tags, [0, 1, 2]);
    assert!(started.elapsed() >= Duration::from_millis(350), "polled at a modest rate, not as fast as it can");
}

#[test]
fn a_snapshot_address_that_stops_answering_ends_the_feed() {
    let count = Arc::new(AtomicUsize::new(0));
    let n = count.clone();
    let (port, _) = serve(move |_| {
        if n.fetch_add(1, Ordering::SeqCst) == 0 { reply("200 OK", "image/jpeg", &jpeg(9)) } else { reply("500 Oops", "text/plain", b"no") }
    });
    let (_, mut feed) = http_source(format!("http://127.0.0.1:{port}/capture")).open_feed().ok().unwrap();
    assert!(feed.read().is_ok());
    assert!(matches!(feed.read(), Err(FeedEnd::Error(_))));
}

#[test]
fn each_failure_says_what_to_change() {
    for (status, kind, want) in [
        ("401 Unauthorized", "text/plain", "turned down the user name or password"),
        ("403 Forbidden", "text/plain", "user name or password"),
        ("404 Not Found", "text/html", "Check the path"),
        ("200 OK", "text/html; charset=utf-8", "is a web page"),
        ("200 OK", "video/mp4", "is a web page"),
        ("503 Service Unavailable", "text/plain", "error (503)"),
    ] {
        let (port, _) = serve(move |_| reply(status, kind, b"<html>"));
        let source = http_source(format!("http://127.0.0.1:{port}/video"));
        let error = source.open_feed().err().unwrap();
        assert!(error.starts_with("Network stream: "), "{error}");
        assert!(source.waiting_text().contains(want), "{status} {kind}: {}", source.waiting_text());
    }
    for (body, kind, want) in [
        (&b"nothing of the kind"[..], "text/plain", "doesn't send video that Telescope can read (text/plain)"), (b"", "", "doesn't send video that Telescope can read."),
        (b"<MPD>", "application/dash+xml", "sends DASH"), (b"#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=1,CODECS=\"av01.0.08M.08\"\na.m3u8\n", "", "is in AV1"),
        (b"#EXTM3U\n#EXTINF:4,\na.ts\n#EXT-X-ENDLIST\n", "text/plain", "is a recording"), (b"#EXTM3U\n#EXT-X-KEY:METHOD=AES-128,URI=\"k\"\n#EXTINF:4,\na.ts\n", "", "encrypted streams"),
        (b"#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=1,CODECS=\"hvc1.2\"\na.m3u8\n", "", "is in H.265 with 10 bits"), (b"#EXTM3U\n#EXTINF:4,\nfile:///etc/passwd\n", "", "Can't reach the camera"),
    ] {
        let (port, _) = serve(move |_| reply("200 OK", kind, body));
        let source = http_source(format!("http://127.0.0.1:{port}/video"));
        assert!(source.open_feed().is_err());
        assert!(source.waiting_text().contains(want), "{want}: {}", source.waiting_text());
    }
    // A file on a web server has a length and a date
    let (port, _) = serve(|_| b"HTTP/1.1 200 OK\r\nContent-Length: 12\r\nLast-Modified: Thu, 24 Dec 2026 10:00:00 GMT\r\nConnection: close\r\n\r\n\0\0\0\x1cftypisom".to_vec());
    let source = http_source(format!("http://127.0.0.1:{port}/film.mp4"));
    assert!(source.open_feed().is_err());
    assert!(source.waiting_text().contains("is a recording"), "{}", source.waiting_text());
}

#[test]
fn a_digest_login_is_answered_and_a_wrong_password_is_said_so() {
    let ask = |realm: &str| format!("HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Digest realm=\"{realm}\", qop=\"auth\", nonce=\"n1\"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").into_bytes();
    let (port, seen) = serve(move |request| if request.contains("uthorization: Digest username=\"admin\"") && request.contains("uri=\"/video?x=1\"") { multipart(&[jpeg(1)]) } else { ask("cam") });
    assert!(http_source(format!("http://admin:pw@127.0.0.1:{port}/video?x=1")).open_feed().is_ok());
    assert!(!seen.lock().unwrap().iter().any(|r| r.contains("Digest") && r.contains("pw")));
    let (port, seen) = serve(move |_| ask("cam"));
    let source = http_source(format!("http://admin:pw@127.0.0.1:{port}/video"));
    assert!(source.open_feed().is_err());
    assert!(source.waiting_text().contains("user name or password"), "{}", source.waiting_text());
    assert_eq!(seen.lock().unwrap().len(), 2, "asked once more with the answer and no more than that");
}

#[test]
fn an_mjpeg_stream_with_a_wrong_type_plays() {
    let (port, _) = serve(|_| {
        let answer = multipart(&[jpeg(1), jpeg(2)]);
        let body = answer.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4;
        reply("200 OK", "application/octet-stream", &answer[body..])
    });
    let (codec, mut feed) = http_source(format!("http://127.0.0.1:{port}/video")).open_feed().ok().unwrap();
    assert_eq!((codec, feed.read().unwrap().data), (Codec::Mjpeg, jpeg(1)));
}

#[test]
fn an_address_nothing_listens_on_says_the_camera_can_not_be_reached() {
    let port = telescope_core::testing::free_port();
    let source = http_source(format!("http://127.0.0.1:{port}/video"));
    assert!(source.open_feed().is_err());
    assert!(source.waiting_text().contains("Can't reach the camera"), "{}", source.waiting_text());
}

#[test]
fn a_stop_during_the_open_ends_it_with_no_card_text() {
    let (port, _) = serve(|_| multipart(&[jpeg(1)]));
    let open = OpenStop::default();
    open.stop();
    let source = http_source(format!("http://127.0.0.1:{port}/video"));
    assert_eq!(source.open_feed_stoppable(&open).err().unwrap(), "Network stream: stopped");
    assert_eq!(source.waiting_text(), "");
}

#[test]
fn a_camera_that_trickles_is_stopped_at_once_and_given_up_on() {
    let trickles = |head: &'static str| {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for mut conn in listener.incoming().flatten() {
                std::thread::spawn(move || {
                    let _ = conn.read(&mut [0; 1024]);
                    let _ = conn.write_all(&[format!("HTTP/1.1 200 OK\r\nContent-Type: {head}").as_bytes(), &[0xff, 0xd8]].concat());
                    while conn.write_all(b"x").is_ok() {
                        std::thread::sleep(Duration::from_millis(100));
                    }
                });
            }
        });
        let source = http_source(format!("http://127.0.0.1:{port}/video"));
        let read = |stop_after: Option<Duration>| {
            let open = OpenStop::default();
            let stop = open.clone();
            if let Some(after) = stop_after {
                std::thread::spawn(move || {
                    std::thread::sleep(after);
                    stop.stop();
                });
            }
            let started = std::time::Instant::now();
            // A snapshot address's first picture is read by the open, a stream's by the first read
            let ended = source.open_feed_stoppable(&open).map(|(_, mut feed)| {
                let stopper = feed.stopper();
                if let Some(after) = stop_after {
                    std::thread::spawn(move || {
                        std::thread::sleep(after);
                        stopper.stop();
                    });
                }
                feed.read().map(|_| ())
            });
            (started.elapsed(), ended.map_err(|e| e.to_string()))
        };
        let (took, ended) = read(Some(Duration::from_millis(300)));
        assert!(took < Duration::from_millis(1500), "{head}: {took:?} {ended:?}");
        assert!(matches!(&ended, Ok(Err(FeedEnd::Stopped))) || ended == Err("Network stream: stopped".into()), "{ended:?}");
        let (took, ended) = read(None);
        assert!(took < Duration::from_secs(5), "{head}: {took:?}");
        assert!(matches!(&ended, Ok(Err(FeedEnd::Error(why))) if why.contains("too long")) || matches!(&ended, Err(why) if why.contains("too long")), "{ended:?}");
    };
    std::thread::scope(|scope| {
        for head in ["multipart/x-mixed-replace; boundary=frame\r\n\r\n--frame\r\n\r\n", "image/jpeg\r\n\r\n"] {
            scope.spawn(move || trickles(head));
        }
    });
}

#[test]
fn an_http_source_is_named_and_shown_without_its_password() {
    let source = http_source("http://admin:hunter2@10.0.0.2:8080/video?key=abc".into());
    assert_eq!(source.url(), "http://10.0.0.2:8080/video");
    assert!(source.control_client().is_none());
    assert_eq!(source.fps(), 30);
}
