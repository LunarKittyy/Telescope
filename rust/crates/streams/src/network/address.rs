//! What people type for a network stream, checked before it goes anywhere near FFmpeg.

use telescope_core::media::NetworkStream;

const MAX_URL: usize = 2048;
const RTSP_PORT: u16 = 554;

/// `rtsp://[user:password@]host[:port][/path][?query]`, with the scheme in lower case. Only plain RTSP: there is no TLS in the bundled FFmpeg.
pub fn parse_rtsp(text: &str) -> Result<NetworkStream, String> {
    let text = text.trim();
    if text.len() > MAX_URL {
        return Err(format!("the address is longer than {MAX_URL} characters"));
    }
    if text.bytes().any(|b| !b.is_ascii_graphic()) {
        return Err("the address has spaces, control characters or letters outside ASCII (use percent codes)".into());
    }
    let (scheme, rest) = text.split_once("://").ok_or("the address has to start with rtsp://")?;
    if scheme.eq_ignore_ascii_case("rtsps") {
        return Err("rtsps:// (encrypted RTSP) isn't supported".into());
    }
    if !scheme.eq_ignore_ascii_case("rtsp") {
        return Err("the address has to start with rtsp://".into());
    }
    if rest.contains('#') {
        return Err("the address has a # in it".into());
    }
    let end = rest.find(['/', '?']).unwrap_or(rest.len());
    let authority = &rest[..end];
    let (_, host_port) = authority.rsplit_once('@').unwrap_or(("", authority));
    host_and_port(host_port, RTSP_PORT)?;
    Ok(NetworkStream::Rtsp { url: format!("rtsp://{rest}") })
}

/// `http://` or `https://` with an optional `user:password@` (Basic), host, port, path and query, the scheme in lower case.
pub fn parse_http(text: &str) -> Result<NetworkStream, String> {
    let text = text.trim();
    if text.len() > MAX_URL {
        return Err(format!("the address is longer than {MAX_URL} characters"));
    }
    if text.bytes().any(|b| !b.is_ascii_graphic()) {
        return Err("the address has spaces, control characters or letters outside ASCII (use percent codes)".into());
    }
    let (scheme, rest) = text.split_once("://").ok_or("the address has to start with http:// or https://")?;
    let secure = scheme.eq_ignore_ascii_case("https");
    if !secure && !scheme.eq_ignore_ascii_case("http") {
        return Err("the address has to start with http:// or https://".into());
    }
    if rest.contains('#') {
        return Err("the address has a # in it".into());
    }
    let end = rest.find(['/', '?']).unwrap_or(rest.len());
    let authority = &rest[..end];
    let (_, host_port) = authority.rsplit_once('@').unwrap_or(("", authority));
    host_and_port(host_port, if secure { 443 } else { 80 })?;
    Ok(NetworkStream::Http { url: format!("{}://{rest}", if secure { "https" } else { "http" }) })
}

/// (host, port) of `host`, `host:port`, `[v6]` or `[v6]:port`, the default port when left out.
fn host_and_port(text: &str, default_port: u16) -> Result<(&str, u16), String> {
    let (host, port) = if let Some(inner) = text.strip_prefix('[') {
        let (host, after) = inner.split_once(']').ok_or("the address has an unclosed [")?;
        if host.is_empty() || !host.bytes().all(|b| b.is_ascii_hexdigit() || b == b':' || b == b'.') || !host.contains(':') {
            return Err("the address has a bad IPv6 host".into());
        }
        match after {
            "" => (host, None),
            _ => (host, Some(after.strip_prefix(':').ok_or("the address has something after the ]")?)),
        }
    } else {
        let (host, port) = match text.split_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (text, None),
        };
        if host.is_empty() || !host.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.' || b == b'_') {
            return Err("the address has no valid host".into());
        }
        (host, port)
    };
    // No camera can be at these
    if let Ok(ip) = host.parse::<std::net::IpAddr>() {
        let ip = ip.to_canonical();
        if ip.is_unspecified() || ip.is_multicast() || matches!(ip, std::net::IpAddr::V4(a) if a.is_broadcast()) {
            return Err("the address has no valid host".into());
        }
    }
    let port = match port {
        None => default_port,
        Some(port) => parse_port(port)?,
    };
    Ok((host, port))
}

/// A TCP or UDP port to listen on, 1 to 65535.
pub fn parse_port(text: &str) -> Result<u16, String> {
    let text = text.trim();
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return Err("a port is a number from 1 to 65535".into());
    }
    match text.parse::<u16>() {
        Ok(0) | Err(_) => Err("a port is a number from 1 to 65535".into()),
        Ok(port) => Ok(port),
    }
}

/// The address as logs and plugins may see it: no user name or password.
pub fn shown(stream: &NetworkStream) -> String {
    match stream {
        NetworkStream::Rtsp { url } | NetworkStream::Http { url } => {
            let (scheme, rest) = url.split_once("://").unwrap_or(("rtsp", url));
            let end = rest.find(['/', '?']).unwrap_or(rest.len());
            let (authority, tail) = rest.split_at(end);
            let host = authority.rsplit_once('@').map_or(authority, |(_, host)| host);
            // A query often carries a token too
            let path = tail.split_once('?').map_or(tail, |(path, _)| path);
            format!("{scheme}://{host}{path}")
        }
        NetworkStream::SrtListen { port } => format!("srt://0.0.0.0:{port}"),
        NetworkStream::RtmpListen { port } => format!("rtmp://0.0.0.0:{port}"),
    }
}


#[cfg(test)]
mod tests {
    use super::*;

    fn rtsp(url: &str) -> NetworkStream {
        NetworkStream::Rtsp { url: url.into() }
    }

    #[test]
    fn plain_rtsp_addresses_are_taken_as_typed() {
        for url in ["rtsp://192.168.1.20:8554/stream", "rtsp://camera.local/live", "rtsp://[fe80::1]:8554/", "rtsp://admin:s3cret@10.0.0.5/ch1?x=1", "rtsp://host"] {
            assert_eq!(parse_rtsp(url), Ok(rtsp(url)), "{url}");
        }
        assert_eq!(parse_rtsp("  RTSP://Phone:8554/a \n"), Ok(rtsp("rtsp://Phone:8554/a")));
    }

    #[test]
    fn other_schemes_and_odd_addresses_are_refused_with_a_reason() {
        for (url, why) in [
            ("", "start with rtsp://"),
            ("192.168.1.20:8554", "start with rtsp://"),
            ("http://camera/stream", "start with rtsp://"),
            ("file:///etc/passwd", "start with rtsp://"),
            ("rtsps://camera/stream", "isn't supported"),
            ("rtsp://", "no valid host"),
            ("rtsp:///stream", "no valid host"),
            ("rtsp://host:0/x", "port"),
            ("rtsp://host:65536/x", "port"),
            ("rtsp://host:abc/x", "port"),
            ("rtsp://host name/x", "spaces"),
            ("rtsp://host/\u{e9}", "ASCII"),
            ("rtsp://host/x\ny", "control"),
            ("rtsp://[::1/x", "unclosed"),
            ("rtsp://[zz]/x", "IPv6"),
            ("rtsp://[::1]x/x", "after the ]"),
            ("rtsp://host/x#frag", "#"),
            ("rtsp://ho$t/x", "no valid host"),
            ("rtsp://255.255.255.255/x", "no valid host"),
            ("rtsp://0.0.0.0:8554/x", "no valid host"),
            ("rtsp://239.0.0.1/x", "no valid host"),
            ("rtsp://[::]/x", "no valid host"),
        ] {
            let error = parse_rtsp(url).unwrap_err();
            assert!(error.contains(why), "{url:?}: {error}");
        }
        assert!(parse_rtsp(&format!("rtsp://host/{}", "a".repeat(MAX_URL))).unwrap_err().contains("longer"));
    }

    #[test]
    fn http_addresses_are_taken_as_typed() {
        for url in ["http://192.168.1.20:8080/video", "https://camera.local/mjpeg", "http://[fe80::1]:81/stream", "http://admin:s3cret@10.0.0.5/video?x=1", "http://host", "http://pi.local/webcam/?action=stream"] {
            assert_eq!(parse_http(url), Ok(NetworkStream::Http { url: url.into() }), "{url}");
        }
        assert_eq!(parse_http("  HTTP://Phone:8080/a \n"), Ok(NetworkStream::Http { url: "http://Phone:8080/a".into() }));
    }

    #[test]
    fn other_http_addresses_are_refused_with_a_reason() {
        for (url, why) in [
            ("", "start with http"),
            ("192.168.1.20:8080/video", "start with http"),
            ("rtsp://camera/stream", "start with http"),
            ("ftp://camera/stream", "start with http"),
            ("http://", "no valid host"),
            ("http:///video", "no valid host"),
            ("http://host:0/x", "port"),
            ("http://host:99999/x", "port"),
            ("http://host name/x", "spaces"),
            ("http://host/x#frag", "#"),
            ("http://0.0.0.0/x", "no valid host"),
        ] {
            let error = parse_http(url).unwrap_err();
            assert!(error.contains(why), "{url:?}: {error}");
        }
    }

    #[test]
    fn ports_are_numbers_from_1_to_65535() {
        assert_eq!(parse_port("9710"), Ok(9710));
        assert_eq!(parse_port(" 65535 "), Ok(65535));
        for bad in ["", "0", "65536", "-1", "+5", "1e3", "80 80", "http"] {
            assert!(parse_port(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn what_is_shown_has_no_password_or_token() {
        assert_eq!(shown(&rtsp("rtsp://admin:s3cret@10.0.0.5:554/ch1?token=abc")), "rtsp://10.0.0.5:554/ch1");
        assert_eq!(shown(&rtsp("rtsp://10.0.0.5/ch1")), "rtsp://10.0.0.5/ch1");
        assert_eq!(shown(&NetworkStream::Http { url: "https://admin:s3cret@10.0.0.5:8443/video?key=abc".into() }), "https://10.0.0.5:8443/video");
        assert_eq!(shown(&NetworkStream::SrtListen { port: 9000 }), "srt://0.0.0.0:9000");
        assert_eq!(shown(&NetworkStream::RtmpListen { port: 1935 }), "rtmp://0.0.0.0:1935");
    }
}
