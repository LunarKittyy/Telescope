//! The video behind a camera's web page: what the page itself names, then the paths common apps and boards use. One request at a time, only to
//! the page's own host, and only for addresses that are pictures or video, so nothing on the device changes.

use super::camera::Trouble;
use super::client::{join, Client, HttpError};
use super::http::{self, Opened};
use std::io::Read;
use std::time::{Duration, Instant};
use url::Url;

/// How long the device has for each answer, and for all of them.
const PATIENCE: Duration = Duration::from_millis(if cfg!(test) { 300 } else { 2_000 });
const LOOKING: Duration = Duration::from_secs(if cfg!(test) { 2 } else { 12 });
/// The most read of a page, and the most addresses taken from it.
const MAX_PAGE: u64 = 256 * 1024;
const MAX_NAMED: usize = 4;
/// Two pictures of a camera differ, two answers for a logo don't. Some cameras keep one for a moment.
const NEXT_PICTURE: Duration = Duration::from_millis(500);

/// IP Webcam and DroidCam, small boards, the ESP32 camera example, mjpg-streamer, OctoPrint.
const USUAL: [(Option<u16>, &str); 5] = [(None, "/video"), (None, "/stream"), (Some(81), "/stream"), (None, "/?action=stream"), (None, "/webcam/?action=stream")];

/// Where the page's video is, opened. The error is what to tell the person when there is none.
pub fn find(client: &Client, page: &Url, wanted: (u32, u32)) -> Result<(Url, Opened), Trouble> {
    let (client, until) = (client.looking_at(page, PATIENCE), Instant::now() + LOOKING);
    let (at, text) = read_page(&client, page, until).unwrap_or_else(|| (page.clone(), String::new()));
    let mut places = named(&at, &text);
    places.retain(|url| client.reaches(url));
    places.truncate(MAX_NAMED);
    for (port, path) in USUAL {
        let mut url = at.clone();
        if port.is_none() || at.scheme() == "http" && url.set_port(port).is_ok() {
            places.extend(url.join(path));
        }
    }
    let (mut tried, mut pictures, mut locked) = (vec![page.clone(), at], Vec::new(), false);
    for url in places {
        if tried.contains(&url) || Instant::now() > until {
            continue;
        }
        tried.push(url.clone());
        match http::open(&client, &url, wanted) {
            Ok(Opened::Still(feed)) => pictures.push((url, feed)),
            Ok(opened) => return Ok((url, opened)),
            Err(HttpError::Stopped) => return Err(HttpError::Stopped.into()),
            Err(error) => locked |= error == HttpError::Unauthorized,
        }
    }
    for (url, mut feed) in pictures {
        client.wait(NEXT_PICTURE)?;
        let first = feed.read().ok();
        let Ok(Opened::Still(mut again)) = http::open(&client, &url, wanted) else { continue };
        if let (Some(first), Ok(next)) = (first, again.read()) {
            if first.data != next.data {
                return Ok((url, Opened::Still(again)));
            }
        }
    }
    Err(if locked { HttpError::Unauthorized } else { HttpError::WebPage }.into())
}

/// The page and where it came from after redirects.
fn read_page(client: &Client, page: &Url, until: Instant) -> Option<(Url, String)> {
    let mut answer = client.get(page, None).ok()?;
    answer.body.by = Some(until);
    let mut text = Vec::new();
    // One that breaks off still named what came
    let _ = answer.body.take(MAX_PAGE).read_to_end(&mut text);
    Some((answer.url, String::from_utf8_lossy(&text).into_owned()))
}

/// The video and picture addresses in a page, the likeliest first.
fn named(page: &Url, text: &str) -> Vec<Url> {
    let mut found: Vec<(bool, Url)> = Vec::new();
    for tag in text.split('<').skip(1) {
        let name: String = tag.chars().take_while(char::is_ascii_alphanumeric).collect::<String>().to_ascii_lowercase();
        let attribute = match name.as_str() {
            "img" | "video" | "source" => "src",
            "a" => "href",
            _ => continue,
        };
        let Some(url) = value(tag, attribute).and_then(|value| join(page, &value.replace("&amp;", "&")).ok()) else { continue };
        let stream = is_stream(&url);
        // The browser asks for a picture by itself, but a link may do anything
        if (stream || name != "a") && !is_drawing(&url) && !found.iter().any(|(_, there)| *there == url) {
            found.push((stream || name != "img", url));
        }
    }
    found.sort_by_key(|(stream, _)| !stream);
    found.into_iter().map(|(_, url)| url).collect()
}

/// An attribute's value in a tag's text.
fn value<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let lower = tag.to_ascii_lowercase();
    let end = tag.find('>').unwrap_or(tag.len());
    let at = lower.match_indices(name).map(|(at, _)| at).find(|at| {
        *at < end && lower[..*at].ends_with(|c: char| c.is_ascii_whitespace()) && lower[at + name.len()..].trim_start().starts_with('=')
    })?;
    let rest = tag[at + name.len()..].trim_start().strip_prefix('=')?.trim_start();
    let value = match rest.chars().next()? {
        quote @ ('"' | '\'') => rest[1..].split(quote).next()?,
        _ => rest.split(|c: char| c.is_ascii_whitespace() || c == '>').next()?,
    };
    Some(value.trim()).filter(|value| !value.is_empty())
}

/// A path that is known for a stream and can't be a command.
fn is_stream(url: &Url) -> bool {
    let last = url.path().trim_end_matches('/').rsplit('/').next().unwrap_or("").to_ascii_lowercase();
    let (stem, kind) = last.split_once('.').unwrap_or((&last, ""));
    let known = ["video", "videofeed", "video_feed", "videostream", "stream", "live", "mjpg", "mjpeg", "mjpegfeed"].contains(&stem);
    match url.query() {
        None | Some("") => known && ["", "cgi", "mjpg", "mjpeg"].contains(&kind) || ["mjpg", "mjpeg", "m3u8", "flv"].contains(&kind),
        Some(query) => query == "action=stream",
    }
}

/// A picture no camera makes.
fn is_drawing(url: &Url) -> bool {
    [".png", ".svg", ".gif", ".ico", ".webp"].iter().any(|kind| url.path().to_ascii_lowercase().ends_with(kind))
}
