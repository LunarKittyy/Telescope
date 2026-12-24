//! Logins, redirects and which addresses a stream may lead to.

use super::client::{join, same_server, Client, Digest, HttpError};
use super::http_tests::serve;
use super::lookup::Lookup;
use std::io::{Read, Write};
use std::time::{Duration, Instant};
use telescope_core::media::FeedStopper;
use url::Url;

#[test]
fn a_digest_login_is_answered_as_the_standard_shows() {
    // The examples of RFC 7616 (3.9.1) and RFC 2069's shape, which old cameras still ask for
    let asked = |algorithm: &str| Digest::asked(&format!("Digest realm=\"http-auth@example.org\", qop=\"auth, auth-int\", algorithm={algorithm}, nonce=\"7ypf/xlj9XXwfDPEoM4URrv/xwf94BcCAzFZH4GiTo0v\", opaque=\"FQhe/qaU925kfnzjCev0ciny7QMkPqMAFRtzCUYo5tdS\"")).unwrap();
    for (algorithm, response) in [("MD5", "8ca523f5e9506fed4657c9700eebdbec"), ("SHA-256", "753927fa0e85d155564e2e272a28d1802ca10daf4496794697cf8db5856cb6c1")] {
        let header = asked(algorithm).answer("Mufasa", "Circle of Life", "/dir/index.html", "f2/wE4q74E6zIJEtWaHKaf5wv/H5QzzpXusqGemxURZJ").unwrap();
        assert!(header.contains(&format!("response=\"{response}\"")) && header.contains("nc=00000001"), "{header}");
    }
    let mut old = Digest::asked("Digest realm=\"cam\", nonce=\"abc\"").unwrap();
    let header = old.answer("u", "p", "/", "x").unwrap();
    assert!(!header.contains("qop") && !header.contains("cnonce"), "{header}");
    // Basic and Digest in one header, and one that can't be answered
    assert_eq!(Digest::asked("Basic realm=\"a\", Digest realm=\"b\", nonce=\"c\"").unwrap().realm, "b");
    assert_eq!(Digest::asked("Digest realm=\"b\", nonce=\"c\", Basic realm=\"a\"").unwrap().realm, "b");
    for refused in ["Digest realm=\"b\"", "Digest nonce=\"c\", qop=\"auth-int\"", "Digest nonce=\"c\", algorithm=SHA-512-256", "Basic realm=\"digest\""] {
        assert_eq!(Digest::asked(refused), None, "{refused}");
    }
}

#[test]
fn the_login_goes_to_its_own_server_only_and_out_of_the_address() {
    let (client, url) = Client::new("https://admin:s3%3Acret@10.0.0.5:8443/video?x=1").unwrap();
    assert_eq!(url.as_str(), "https://10.0.0.5:8443/video?x=1");
    let login = client.login.as_ref().as_ref().unwrap();
    // admin:s3:cret
    assert_eq!(login.header(&url).as_deref(), Some("Basic YWRtaW46czM6Y3JldA=="));
    assert_eq!(login.header(&Url::parse("https://10.0.0.6:8443/video").unwrap()), None);
    assert!(Client::new("http://10.0.0.5/video").unwrap().0.login.is_none());
    let same = |from: &str, to: &str| same_server(&Url::parse(from).unwrap(), &Url::parse(to).unwrap());
    assert!(same("http://cam/video", "https://cam/video") && same("http://CAM:80/", "http://cam/x"));
    assert!(!same("https://cam/video", "http://cam/video") && !same("https://cam/", "https://cam:8443/"));
    assert!(!same("http://cam/", "https://other/"));
}

#[test]
fn a_public_server_cant_send_requests_into_the_home_network() {
    let (port, seen) = serve(|_| b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nhi".to_vec());
    let lookup = Lookup::default();
    lookup.from_home.set(false).unwrap();
    let (client, _) = Client::with("http://example.com/live.m3u8", lookup).unwrap();
    for host in ["127.0.0.1", "localhost", "[::ffff:127.0.0.1]", "2130706433"] {
        let error = client.get(&Url::parse(&format!("http://{host}:{port}/")).unwrap(), None).err().unwrap();
        assert!(error.to_string().contains("home network"), "{host}: {error}");
    }
    assert!(seen.lock().unwrap().is_empty());
    let (client, url) = Client::new(&format!("http://localhost:{port}/")).unwrap();
    assert!(client.get(&url, None).is_ok() && client.get(&Url::parse(&format!("http://127.0.0.1:{port}/")).unwrap(), None).is_ok());
}

#[test]
fn an_answer_only_leads_to_http_addresses() {
    let base = Url::parse("http://cam/live/index.m3u8?token=1").unwrap();
    for (reference, want) in [("a.ts?n=1", "http://cam/live/a.ts?n=1"), ("/x/b.ts", "http://cam/x/b.ts"), ("//other/c.ts", "http://other/c.ts"), ("https://u:p@other/d.ts#x", "https://other/d.ts")] {
        assert_eq!(join(&base, reference).unwrap().as_str(), want);
    }
    for refused in ["file:///etc/passwd", "concat:a|b", "data:video/mp2t;base64,AAAA", "rtsp://cam/x", "ftp://cam/x", "crypto+http://cam/x"] {
        assert!(join(&base, refused).is_err(), "{refused}");
    }
}

#[test]
fn a_stop_ends_a_secure_connection_the_server_holds() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let (client, url) = Client::new(&format!("https://{}/", listener.local_addr().unwrap())).unwrap();
    let stopper = client.stopper();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        stopper.stop();
    });
    let began = Instant::now();
    assert_eq!(client.get(&url, None).err(), Some(HttpError::Stopped));
    assert!((Duration::from_millis(290)..Duration::from_secs(2)).contains(&began.elapsed()), "{:?}", began.elapsed());
}

#[test]
fn a_connection_is_used_again_until_the_server_closes_it() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let (client, url) = Client::new(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
    // Two answers on each connection, with its number in them
    std::thread::spawn(move || {
        for (number, mut conn) in listener.incoming().flatten().enumerate() {
            for _ in 0..2 {
                let _ = conn.read(&mut [0; 2048]);
                let _ = write!(conn, "HTTP/1.1 200 OK\r\nContent-Length: 1\r\n\r\n{number}");
            }
        }
    });
    let answers: String = (0..4).map(|_| {
        let mut text = String::new();
        client.get(&url, None).unwrap().body.read_to_string(&mut text).unwrap();
        // Time for the server to close it
        std::thread::sleep(Duration::from_millis(50));
        text
    }).collect();
    assert_eq!(answers, "0011");
}
