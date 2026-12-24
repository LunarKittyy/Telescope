//! Playing an HLS playlist at its live end: which part comes next, waiting for it, and jumping ahead when too far behind. FFmpeg gets the parts
//! one after the other as if they were one connection. Its own HLS reader isn't used: it wants to do the downloading, can't without a
//! TLS library of its own, starts three parts late and knows no low latency.

use super::client::{join, Answer, Client, HttpError};
use super::playlist::{pick, Bytes, Media, Playlist, Variant};
use std::collections::VecDeque;
use std::io::{self, Read};
use std::sync::Arc;
use std::time::{Duration, Instant};
use telescope_core::media::{Container, Pace, Piece, StreamBytes};
use url::Url;

/// The largest playlist taken: hours of short parts.
const MAX_PLAYLIST: u64 = 4 * 1024 * 1024;
const PLAYLIST_TIME: Duration = Duration::from_secs(15);
/// The least a part gets to arrive in.
const PART_TIME: Duration = Duration::from_secs(30);
/// Failed requests in a row that end the stream.
const MAX_FAILS: u32 = 3;
/// Segments in a row that took longer to load than they play, after which a lower quality is picked.
const SLOW: u32 = 2;
/// Further behind than this many of the longest segments, it goes on at the live end.
const TOO_LATE: f64 = 3.0;
/// Seconds until a playlist without anything new is asked for again: half a segment, as players do, can be long enough to stop the picture.
const ASK_AGAIN: f64 = 1.0;
/// The shortest wait before a playlist that hasn't changed is asked for again.
const LEAST_WAIT: Duration = Duration::from_millis(100);

/// The qualities to fall back to when the connection is too slow.
struct Ladder {
    base: Url,
    variants: Vec<Variant>,
    wanted: (u32, u32),
    /// The one playing.
    bandwidth: u64,
}

struct Loading {
    since: Instant,
    /// How long it plays, for a whole segment.
    plays: Option<f64>,
}

pub struct Hls {
    client: Client,
    url: Url,
    media: Media,
    /// When the playlist was last asked for.
    asked: Instant,
    /// When it last had something new, and whether the last answer had.
    moved: Instant,
    new: bool,
    /// The segment and the part of it to load next; None starts at the live end.
    next: Option<(u64, usize)>,
    /// What goes with the part to load next, in order.
    queue: VecDeque<(Bytes, Option<f64>)>,
    body: Option<super::client::Body>,
    loading: Option<Loading>,
    /// What the piece being read was made of; None forces a new one.
    current: Option<(Option<Arc<Bytes>>, u32)>,
    /// A new piece begins, which the reader has to ask for.
    begins: Option<Piece>,
    ladder: Option<Ladder>,
    slow: u32,
    fails: u32,
    pace: Pace,
}

/// A whole playlist, refused past its size and time limits.
fn read_playlist(mut answer: Answer) -> Result<(Playlist, Url), HttpError> {
    answer.body.by = Some(Instant::now() + PLAYLIST_TIME);
    let mut data = Vec::new();
    answer.body.take(MAX_PLAYLIST + 1).read_to_end(&mut data).map_err(|e| HttpError::Unreachable(e.to_string()))?;
    if data.len() as u64 > MAX_PLAYLIST {
        return Err(HttpError::Unreachable("the playlist is too long".into()));
    }
    if !Playlist::starts(&data) {
        return Err(HttpError::Unreachable("the address stopped giving a playlist".into()));
    }
    Ok((Playlist::read(&String::from_utf8_lossy(&data))?, answer.url))
}

/// The address asked with the server told to answer once this part is there.
fn blocking(url: &Url, (segment, part): (u64, usize)) -> Url {
    let mut url = url.clone();
    url.query_pairs_mut().append_pair("_HLS_msn", &segment.to_string()).append_pair("_HLS_part", &part.to_string());
    url
}

/// Opens a playlist whose first answer is here: the picture's parts and the sound's where they come by themselves.
pub fn open(client: &Client, first: Answer, wanted: (u32, u32), pace: &Pace) -> Result<(Hls, Option<Hls>), HttpError> {
    let (variants, base) = match read_playlist(first)? {
        (Playlist::Media(media), url) => return Ok((Hls::new(client.clone(), url, media, pace.clone())?, None)),
        (Playlist::Master(variants), base) => (variants, base),
    };
    let variant = pick(&variants, wanted, None)?;
    let mut video = Hls::at(client, &join(&base, &variant.uri)?, pace.clone())?;
    // Sound that can't be had is no reason to go without a picture
    let sound = variant.sound.as_ref().and_then(|uri| Hls::at(client, &join(&base, uri).ok()?, Pace::default()).ok());
    let bandwidth = variant.bandwidth;
    video.ladder = Some(Ladder { base, variants, wanted, bandwidth });
    Ok((video, sound))
}

impl Hls {
    fn at(client: &Client, url: &Url, pace: Pace) -> Result<Hls, HttpError> {
        match read_playlist(client.get(url, None)?)? {
            (Playlist::Media(media), url) => Hls::new(client.clone(), url, media, pace),
            (Playlist::Master(_), _) => Err(HttpError::Unreachable("a playlist leads to another list of qualities".into())),
        }
    }

    fn new(client: Client, url: Url, media: Media, pace: Pace) -> Result<Hls, HttpError> {
        if media.ended {
            return Err(HttpError::Recording);
        }
        let now = Instant::now();
        let mut hls = Hls {
            client, url, media: Media::default(), asked: now, moved: now, new: true, next: None, queue: VecDeque::new(), body: None, loading: None, current: None, begins: None, ladder: None,
            slow: 0, fails: 0, pace,
        };
        hls.renew(media)?;
        // The first piece is known before anything is read
        hls.advance()?;
        Ok(hls)
    }

    /// The playlist as just loaded takes the last one's place.
    fn renew(&mut self, media: Media) -> Result<(), HttpError> {
        if media.encrypted {
            return Err(HttpError::Encrypted);
        }
        let size = |m: &Media| (m.first, m.segments.len(), m.segments.last().map(|s| s.parts.len()));
        self.new = size(&media) != size(&self.media);
        if self.new {
            self.moved = Instant::now();
        }
        self.media = media;
        // What has to be in hand while waiting for the next piece
        let longest = self.media.segments.iter().rev().take(3).map(|s| self.plays(s.duration)).fold(0.0, f64::max);
        self.pace.set(Duration::from_secs_f64(self.media.part_target.unwrap_or(if longest > 0.0 { longest } else { self.media.target })));
        Ok(())
    }

    /// A length as the playlist says it, or the longest there is where it says none.
    fn plays(&self, duration: f64) -> f64 {
        if duration > 0.0 { duration } else { self.media.target }
    }

    fn reload(&mut self) -> Result<(), HttpError> {
        if self.moved.elapsed().as_secs_f64() > self.media.target * 3.0 + 6.0 {
            return Err(self.client.failed(HttpError::Unreachable("the playlist has nothing new".into())));
        }
        let mut url = self.url.clone();
        if let (Some(next), true, true) = (self.next, self.media.blocks, self.media.part_target.is_some()) {
            if !self.new {
                self.client.wait(LEAST_WAIT)?;
            }
            url = blocking(&url, next);
        } else {
            let last = self.media.segments.last().map_or(self.media.target, |s| self.plays(s.duration));
            let wait = self.media.part_target.unwrap_or(if self.new { last } else { (self.media.target / 2.0).min(ASK_AGAIN) });
            self.client.wait(Duration::from_secs_f64(wait).max(LEAST_WAIT).saturating_sub(self.asked.elapsed()))?;
        }
        self.asked = Instant::now();
        match self.client.get(&url, None).and_then(read_playlist) {
            Ok((Playlist::Media(media), _)) => self.renew(media),
            Ok(_) => Err(HttpError::Unreachable("a playlist leads to another list of qualities".into())),
            Err(e) => {
                self.new = false;
                self.fail(e)
            }
        }
    }

    /// Puts up with a few failures in a row.
    fn fail(&mut self, error: HttpError) -> Result<(), HttpError> {
        self.fails += 1;
        if self.fails >= MAX_FAILS || error == HttpError::Stopped {
            return Err(self.client.failed(error));
        }
        self.client.wait(LEAST_WAIT * 3)
    }

    /// The newest place to start: the last part that begins with a keyframe, or the last whole segment.
    fn live_end(&self) -> Option<(u64, usize)> {
        let numbered = || self.media.segments.iter().enumerate().rev().map(|(at, s)| (s, self.media.first + at as u64));
        let part = numbered().find_map(|(s, number)| Some((number, s.parts.iter().rposition(|p| p.independent)?)));
        part.or_else(|| numbered().find(|(s, _)| s.bytes.is_some()).map(|(_, number)| (number, 0)))
    }

    /// Seconds of the stream that are there from this place on.
    fn behind(&self, (number, part): (u64, usize)) -> f64 {
        let from = (number - self.media.first) as usize;
        self.media.segments.iter().enumerate().skip(from).map(|(at, s)| {
            let parts: f64 = s.parts.iter().skip(if at == from { part } else { 0 }).map(|p| p.duration).sum();
            if s.bytes.is_some() && (part == 0 || at != from) { self.plays(s.duration) } else { parts }
        }).sum()
    }

    /// Decides what to load next, waiting for it. False once the stream has ended.
    fn advance(&mut self) -> Result<bool, HttpError> {
        loop {
            let end = self.media.first + self.media.segments.len() as u64;
            // Too far behind, no longer listed, or a server that started counting again
            let lost = self.next.is_some_and(|next| next.0 < self.media.first || next.0 > end || self.behind(next) > self.media.target * TOO_LATE);
            if lost || self.next.is_none() {
                self.next = self.live_end();
                self.current = None;
            }
            let there = self.next.and_then(|(number, part)| Some((number, part, self.media.segments.get((number - self.media.first) as usize)?)));
            let Some((number, part, segment)) = there else {
                if self.media.ended {
                    return Ok(false);
                }
                self.reload()?;
                continue;
            };
            let (bytes, plays, after) = match (&segment.bytes, segment.parts.get(part)) {
                (Some(whole), _) if part == 0 => (whole.clone(), Some(self.plays(segment.duration)), (number + 1, 0)),
                (_, Some(piece)) => (piece.bytes.clone(), None, (number, part + 1)),
                (Some(_), None) => {
                    // Its parts are all loaded, or no longer listed one by one
                    if segment.parts.is_empty() {
                        self.current = None;
                    }
                    self.next = Some((number + 1, 0));
                    continue;
                }
                (None, None) if self.media.ended => return Ok(false),
                (None, None) => {
                    self.reload()?;
                    continue;
                }
            };
            let made_of = (segment.map.clone(), segment.round);
            if self.current.as_ref() != Some(&made_of) {
                self.begins = Some(Piece { container: if made_of.0.is_some() { Container::Mp4 } else { Container::MpegTs }, round: made_of.1 });
                self.queue.extend(made_of.0.as_deref().map(|map| (map.clone(), None)));
                self.current = Some(made_of);
            }
            self.queue.push_back((bytes, plays));
            self.next = Some(after);
            return Ok(true);
        }
    }

    /// Starts loading what's first in the queue.
    fn load(&mut self) -> Result<(), HttpError> {
        let Some((bytes, plays)) = self.queue.pop_front() else { return Ok(()) };
        let since = Instant::now();
        // An address that may not be opened is no part that got lost
        let url = join(&self.url, &bytes.uri).map_err(|e| self.client.failed(e))?;
        let answer = self.client.get(&url, bytes.range).and_then(|answer| {
            if bytes.range.is_some() && !answer.partial { Err(HttpError::Unreachable("the server doesn't give a part of a file".into())) } else { Ok(answer) }
        });
        match answer {
            Ok(mut answer) => {
                answer.body.by = Some(Instant::now() + PART_TIME.max(Duration::from_secs_f64(self.media.target * 6.0)));
                self.body = Some(answer.body);
                self.loading = Some(Loading { since, plays });
                Ok(())
            }
            Err(e) => self.skip(e),
        }
    }

    /// What was being loaded is lost: the next part starts afresh.
    fn skip(&mut self, error: HttpError) -> Result<(), HttpError> {
        self.fail(error)?;
        self.queue.clear();
        self.current = None;
        self.reload()
    }

    /// A part has been read to its end.
    fn loaded(&mut self) -> Result<(), HttpError> {
        self.fails = 0;
        let Some(Loading { since, plays: Some(plays) }) = self.loading.take() else { return Ok(()) };
        self.slow = if since.elapsed().as_secs_f64() > plays { self.slow + 1 } else { 0 };
        if self.slow < SLOW {
            return Ok(());
        }
        self.slow = 0;
        let Some(ladder) = &mut self.ladder else { return Ok(()) };
        let Ok(lower) = pick(&ladder.variants, ladder.wanted, Some(ladder.bandwidth)) else { return Ok(()) };
        // One that can't be had now is tried again after the next slow ones
        let answer = join(&ladder.base, &lower.uri).and_then(|url| self.client.get(&url, None)).and_then(read_playlist);
        let Ok((Playlist::Media(media), url)) = answer else { return Ok(()) };
        if media.encrypted || media.ended {
            return Ok(());
        }
        telescope_core::diagnostics::events().add("INFO", "Network stream: the connection is too slow for this quality, going on with a lower one");
        ladder.bandwidth = lower.bandwidth;
        (self.url, self.current) = (url, None);
        self.renew(media)
    }
}

impl Read for Hls {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            if self.begins.is_some() {
                return Ok(0);
            }
            if let Some(body) = &mut self.body {
                match body.read(buf) {
                    Ok(0) => {
                        self.body = None;
                        self.loaded()?;
                    }
                    Ok(n) => return Ok(n),
                    Err(e) => {
                        self.body = None;
                        self.skip(HttpError::Unreachable(e.to_string()))?;
                    }
                }
            } else if !self.queue.is_empty() {
                self.load()?;
            } else if !self.advance()? {
                return Ok(0);
            }
        }
    }
}

impl StreamBytes for Hls {
    fn next_piece(&mut self) -> Option<Piece> {
        self.begins.take()
    }
}
