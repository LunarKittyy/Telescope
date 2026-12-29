use super::http_tests::{jpeg, multipart, reply, serve};
use super::*;
use std::io::Read;
use std::net::TcpListener;
use std::sync::atomic::AtomicU8;
use telescope_core::testing::FakeHost;

fn source_at(address: String) -> NetworkSource {
    let source = NetworkSource::new(tests::Scripted::new(vec![]), NetworkStream::Http { url: address.clone() });
    *source.saved() = Some(Saved::new("http", address));
    source
}

fn kept(source: &NetworkSource) -> String {
    source.saved().as_ref().unwrap().address.clone()
}

/// The paths asked for, in order.
fn asked(seen: &Arc<Mutex<Vec<String>>>) -> Vec<String> {
    seen.lock().unwrap().iter().map(|r| r.split(' ').nth(1).unwrap_or("").to_string()).collect()
}

/// A device whose page is `page` and whose stream is at `video`.
fn device(page: &'static str, video: &'static str) -> (u16, Arc<Mutex<Vec<String>>>) {
    serve(move |request| match request.split(' ').nth(1) {
        Some("/") => reply("200 OK", "text/html", page.as_bytes()),
        Some(path) if path == video => multipart(&[jpeg(1), jpeg(2)]),
        _ => reply("404 Not Found", "text/plain", b""),
    })
}

#[test]
fn the_video_a_page_names_plays_and_is_kept_as_the_address() {
    for (page, video) in [
        ("<html><IMG class=a SRC='cam/live.mjpg?x=1&amp;y=2'>", "/cam/live.mjpg?x=1&y=2"),
        ("<html><video data-src=no><source src=/own/feed></video>", "/own/feed"),
        ("<html><a href=\"/mjpeg\">Watch</a>", "/mjpeg"),
    ] {
        let (port, _) = device(page, video);
        let source = source_at(format!("http://127.0.0.1:{port}"));
        let (codec, mut feed) = source.open_feed().unwrap_or_else(|e| panic!("{page}: {e}"));
        assert_eq!((codec, feed.read().unwrap().data), (Codec::Mjpeg, jpeg(1)));
        assert_eq!(kept(&source), format!("http://127.0.0.1:{port}{video}"));
        assert_eq!((source.waiting_text(), source.trouble()), (String::new(), None));
    }
}

#[test]
fn a_usual_path_plays_when_the_page_names_nothing() {
    let (port, seen) = device("<html>IP camera", "/video");
    let source = source_at(format!("http://127.0.0.1:{port}/"));
    assert!(source.open_feed().is_ok());
    assert_eq!(kept(&source), format!("http://127.0.0.1:{port}/video"));
    assert_eq!(asked(&seen).last().unwrap(), "/video", "nothing is asked once it plays");
}

#[test]
fn the_login_is_kept_and_only_sent_to_its_own_server() {
    let (other, heard) = device("<html>", "/video");
    let page = format!("<html><img src='http://127.0.0.1:{other}/video'>");
    let (port, seen) = serve(move |request| if request.starts_with("GET / ") { reply("200 OK", "text/html", page.as_bytes()) } else { reply("404 Not Found", "", b"") });
    let source = source_at(format!("http://me:p%40ss@127.0.0.1:{port}/"));
    assert!(source.open_feed().is_ok());
    assert_eq!(kept(&source), format!("http://127.0.0.1:{other}/video"));
    assert!(heard.lock().unwrap().iter().all(|r| !r.contains("uthorization")));
    assert!(seen.lock().unwrap().iter().all(|r| r.contains("uthorization: Basic")));
    let (port, _) = device("<html>", "/video");
    let source = source_at(format!("http://me:p%40ss@127.0.0.1:{port}/"));
    assert!(source.open_feed().is_ok());
    assert_eq!(kept(&source), format!("http://me:p%40ss@127.0.0.1:{port}/video"));
}

#[test]
fn another_host_is_never_asked() {
    let (other, heard) = device("<html>", "/video");
    let page = format!("<html><img src='http://localhost:{other}/video'>");
    let (port, _) = serve(move |request| match request.split(' ').nth(1) {
        Some("/") => reply("200 OK", "text/html", page.as_bytes()),
        _ => format!("HTTP/1.1 302 Found\r\nLocation: http://localhost:{other}/video\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").into_bytes(),
    });
    let source = source_at(format!("http://127.0.0.1:{port}/"));
    assert!(source.open_feed().is_err());
    assert!(heard.lock().unwrap().is_empty());
    assert!(source.waiting_text().contains("web page"));
}

#[test]
fn a_link_that_may_do_something_is_never_followed() {
    let (port, seen) = device("<html><a href='/reboot'><a href='/stream/stop'><a href='/video?record=1'><a href='/logout.cgi'><img src=/logo.png>", "/none");
    assert!(source_at(format!("http://127.0.0.1:{port}/")).open_feed().is_err());
    let asked = asked(&seen);
    assert!(asked.iter().all(|path| ["/", "/v1/camera", "/video", "/stream", "/?action=stream", "/webcam/?action=stream"].contains(&path.as_str()) || path == camera_api::PATH), "{asked:?}");
}

#[test]
fn a_picture_only_counts_when_it_changes() {
    let taken = AtomicU8::new(0);
    for (moves, plays) in [(true, true), (false, false)] {
        let taken = AtomicU8::new(taken.load(Ordering::SeqCst));
        let (port, _) = serve(move |request| match request.split(' ').nth(1) {
            Some("/") => reply("200 OK", "text/html", b"<html><img src=/shot.jpg>"),
            Some("/shot.jpg") => reply("200 OK", "image/jpeg", &jpeg(if moves { taken.fetch_add(1, Ordering::SeqCst) } else { 7 })),
            _ => reply("404 Not Found", "", b""),
        });
        let source = source_at(format!("http://127.0.0.1:{port}/"));
        assert_eq!(source.open_feed().is_ok(), plays);
        assert_eq!(kept(&source).ends_with("/shot.jpg"), plays);
    }
}

#[test]
fn a_page_without_video_is_looked_through_once_a_start_and_offers_another_address() {
    let (port, seen) = device("<html>", "/none");
    let source = source_at(format!("http://127.0.0.1:{port}/"));
    assert!(source.open_feed().is_err());
    let once = seen.lock().unwrap().len();
    assert!(once <= 9, "{once} requests");
    assert!(source.open_feed().is_err());
    assert!(seen.lock().unwrap().len() <= once + 2, "only the address itself is asked again");
    let trouble = source.trouble().unwrap();
    assert_eq!((trouble.text.as_str(), trouble.mends), ("That address is a web page. Enter the address of the video itself, which often ends in /video.", Mends::Address));
    source.prepare(true);
    assert!(source.open_feed().is_err());
    assert!(seen.lock().unwrap().len() > once + 4);
}

#[test]
fn a_video_behind_a_login_says_so_and_keeps_saying_so() {
    let (port, _) = serve(|request| if request.starts_with("GET / ") { reply("200 OK", "text/html", b"<html>") } else { b"HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Basic realm=\"cam\"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec() });
    let source = source_at(format!("http://127.0.0.1:{port}/"));
    for _ in 0..2 {
        assert!(source.open_feed().is_err());
        assert!(source.waiting_text().contains("user name or password"), "{}", source.waiting_text());
        assert_eq!(source.trouble().unwrap().mends, Mends::Address);
    }
}

#[test]
fn a_device_that_stops_answering_doesnt_hold_the_search_up() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let mut held = Vec::new();
        for mut conn in listener.incoming().flatten() {
            let mut request = [0; 512];
            let got = conn.read(&mut request).unwrap_or(0);
            if request[..got].starts_with(b"GET / ") {
                let _ = std::io::Write::write_all(&mut conn, &reply("200 OK", "text/html", b"<html>"));
            } else if String::from_utf8_lossy(&request[..got]).contains(camera_api::PATH) {
                let _ = std::io::Write::write_all(&mut conn, &reply("404 Not Found", "", b""));
            } else {
                held.push(conn);
            }
        }
    });
    let began = std::time::Instant::now();
    let source = source_at(format!("http://127.0.0.1:{port}/"));
    assert!(source.open_feed().is_err());
    assert!(began.elapsed() < std::time::Duration::from_secs(5), "{:?}", began.elapsed());
    assert!(source.waiting_text().contains("web page"));
}

#[test]
fn a_found_address_is_saved_and_shown_by_change_address_with_the_name_kept() {
    let mut p = NetworkStreamPlugin::new(tests::Scripted::new(vec![]), None);
    let mut host = FakeHost::new();
    p.setup(&mut host);
    p.on_event(&mut host, &Event::SourceAddressEntered { kind: KIND.into(), address: "http://192.0.2.20:8080".into(), choice: "http".into() });
    let (id, was, name) = { let s = &p.added.saved[0]; (s.id.clone(), s.address.clone(), s.name()) };
    let found = |id: &str, address: &str| Event::Posted { owner: PLUGIN_NAME.into(), token: P_FOUND.into(), data: json!({"id": id, "address": address, "found": "http://192.0.2.20:8080/video"}) };
    p.on_event(&mut host, &found(&id, "http://192.0.2.99"));
    assert_eq!(p.added.saved[0].address, was, "found for an address it no longer has");
    p.on_event(&mut host, &found(&id, &was));
    assert_eq!((p.added.saved[0].address.as_str(), p.added.saved[0].name()), ("http://192.0.2.20:8080/video", name));
    p.on_event(&mut host, &Event::SourceAddressRequested { source_id: id });
    assert!(host.events.iter().any(|e| matches!(e, Event::SourceAddressOffered { address, .. } if address == "http://192.0.2.20:8080/video")));
}

#[test]
fn every_reason_says_what_it_takes_and_nothing_answering_is_none() {
    let http = |error| mends(&Trouble::Http(error));
    for error in [HttpError::Unauthorized, HttpError::NotFound, HttpError::WebPage, HttpError::Recording, HttpError::NotVideo(String::new()), HttpError::Unread("DASH"), HttpError::Certificate] {
        assert_eq!(http(error.clone()), Some(Mends::Address), "{error}");
    }
    for error in [HttpError::Codec("AV1".into()), HttpError::Encrypted, HttpError::NoVideo] {
        assert_eq!(http(error.clone()), Some(Mends::Person), "{error}");
    }
    assert_eq!(http(HttpError::Status(503)), Some(Mends::Waiting));
    assert_eq!(http(HttpError::Unreachable("refused".into())), None);
    for (error, takes) in [(NetworkError::WrongLogin, Some(Mends::Address)), (NetworkError::NotFound, Some(Mends::Address)), (NetworkError::PortInUse(1), Some(Mends::Address)),
                           (NetworkError::Unsupported("av1".into()), Some(Mends::Person)), (NetworkError::NoVideo, Some(Mends::Person)), (NetworkError::Failed("refused".into()), None)] {
        let source = NetworkSource::new(tests::Scripted::new(vec![Err(error.clone())]), NetworkStream::Rtsp { url: "rtsp://192.0.2.20/live".into() });
        assert!(source.open_feed().is_err());
        assert_eq!(source.trouble().map(|t| t.mends), takes, "{error:?}");
    }
}
