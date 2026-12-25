//! A stream that comes in parts of a few seconds (HLS), played at its own speed: threads of their own take the parts apart as they arrive, and
//! the reader gets each picture when it's due with the sound of that moment. What is in hand is kept as short as the parts allow.

use super::*;
use std::sync::{Condvar, Mutex, MutexGuard};
use telescope_core::media::Pace;

/// How long the parts may stay away on top of a few of their lengths.
const PATIENCE: Duration = Duration::from_secs(10);
/// The most pictures waiting, as bytes and as time.
const MAX_QUEUED: usize = 48 * 1024 * 1024;
const MAX_QUEUED_NS: i64 = 40_000_000_000;
/// The most sound waiting, a minute of it.
const MAX_SOUND: usize = 60 * 96_000;
/// Two pictures further apart than this aren't timed by one clock, or something between them was left out.
const MAX_GAP_NS: i64 = 2_000_000_000;
/// The most sound handed on at once (20 ms, bytes of 48 kHz mono s16le).
const SOUND_PIECE: usize = 1920;
/// Pictures wait for sound that keeps coming later than they do, up to this long. Later still, it isn't timed by the same clock.
const MAX_SOUND_LATE_NS: i64 = 1_000_000_000;
/// What is in hand on top of one part: to start with, and at most after it ran out.
const SPARE: Duration = Duration::from_millis(500);
const MAX_SPARE: Duration = Duration::from_secs(8);
/// Running out this soon after a jump ahead means the jump went too far.
const JUMP_PROVEN_NS: u64 = 60_000_000_000;
/// The least worth jumping ahead for.
const LEAST_JUMP_NS: i64 = 400_000_000;
/// Later than this is running out, sooner is how threads run.
const LATE_NS: u64 = 30_000_000;

struct Picture {
    round: u32,
    time: i64,
    key: bool,
    arrived: u64,
    data: Vec<u8>,
}

#[derive(Default)]
struct Queues {
    pictures: VecDeque<Picture>,
    /// Bytes in pictures.
    held: usize,
    sounds: VecDeque<(u32, i64, Vec<u8>)>,
    sound_held: usize,
    /// The round of the last sound and when the one after it begins.
    sound_next: Option<(u32, i64)>,
    end: Option<FeedEnd>,
}

/// What the threads that read and the one that plays share.
#[derive(Default)]
pub(super) struct Line {
    queues: Mutex<Queues>,
    changed: Condvar,
    sink: Mutex<Option<Box<dyn SoundSink>>>,
    stopped: AtomicBool,
}

impl Line {
    fn queues(&self) -> MutexGuard<'_, Queues> {
        self.queues.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn sink<T>(&self, with: impl FnOnce(&mut dyn SoundSink) -> T) -> Option<T> {
        self.sink.lock().unwrap_or_else(|e| e.into_inner()).as_mut().map(|sink| with(sink.as_mut()))
    }

    fn stop(&self) {
        let _queues = self.queues();
        self.stopped.store(true, Ordering::Release);
        self.changed.notify_all();
    }

    fn end(&self, end: FeedEnd) {
        self.queues().end.get_or_insert(end);
        self.changed.notify_all();
    }

    pub(super) fn sound(&self, round: u32, time: Option<i64>, pcm: Vec<u8>) {
        let mut queues = self.queues();
        // Some senders only time a few of their packets
        let follows = queues.sound_next.filter(|(last, _)| *last == round).map(|(_, time)| time);
        let Some(mut time) = time.or(follows) else { return };
        // A packet can hold a third of a second, which goes out bit by bit like its pictures
        for piece in pcm.chunks(SOUND_PIECE) {
            queues.sounds.push_back((round, time, piece.to_vec()));
            time = time.saturating_add(piece.len() as i64 * 1_000_000_000 / 96_000);
        }
        queues.sound_next = Some((round, time));
        queues.sound_held += pcm.len();
        while queues.sound_held > MAX_SOUND {
            queues.sound_held -= queues.sounds.pop_front().map_or(0, |s| s.2.len());
        }
        self.changed.notify_all();
    }

    /// Queues a picture once there's room for it.
    fn picture(&self, picture: Picture) {
        let full = |q: &mut Queues| {
            let ahead = q.pictures.front().map_or(0, |first| if first.round == picture.round { picture.time.saturating_sub(first.time) } else { 0 });
            !q.pictures.is_empty() && (q.held + picture.data.len() > MAX_QUEUED || ahead > MAX_QUEUED_NS) && !self.stopped.load(Ordering::Acquire)
        };
        let mut queues = self.changed.wait_while(self.queues(), full).unwrap_or_else(|e| e.into_inner());
        queues.held += picture.data.len();
        queues.pictures.push_back(picture);
        self.changed.notify_all();
    }
}

/// The stream's listener as its reading threads reach it, once there is one.
struct Listener(Arc<Line>);

impl SoundSink for Listener {
    fn wanted(&mut self) -> bool {
        self.0.sink(|sink| sink.wanted()).unwrap_or(false)
    }

    fn push(&mut self, _pcm: &[u8]) {}

    fn cannot_play(&mut self, codec: &str) {
        self.0.sink(|sink| sink.cannot_play(codec));
    }
}

fn track(line: &Arc<Line>, round: u32) -> Track {
    Track { sink: Box::new(Listener(line.clone())), index: None, decoder: None, said: false, to: To::Line(line.clone(), round) }
}

/// Reads a piece's pictures and sound into the line until it's over.
fn read_piece(feed: &mut NetFeed, round: u32, line: &Arc<Line>) -> FeedEnd {
    feed.sound = Some(track(line, round));
    loop {
        match feed.next() {
            Ok(packet) => {
                // One without a time is due with the one before it
                let time = feed.picture_time.unwrap_or_else(|| line.queues().pictures.back().map_or(0, |p| p.time));
                line.picture(Picture { round, time, key: feed.converter.can_start_at(&packet.data), arrived: packet.time_ns, data: packet.data });
            }
            Err(end) => return end,
        }
    }
}

fn read_pictures(mut feed: NetFeed, mut round: u32, line: &Arc<Line>) -> FeedEnd {
    loop {
        match read_piece(&mut feed, round, line) {
            FeedEnd::Closed => {}
            end => return end,
        }
        let codec = feed.codec();
        feed.input.close();
        let (Some(download), notes, patience) = (feed.input.download.take(), feed.notes.clone(), feed.patience) else { return FeedEnd::Closed };
        drop(feed);
        (feed, round) = match open_piece(download, &notes, patience) {
            // Opened again, it gets a decoder for what it sends now
            Ok((next, _)) if next.codec() != codec => return FeedEnd::Error(format!("network stream: the video changed to {}", next.converter.config().standard().name())),
            Ok(next) => next,
            Err(NetworkError::Unsupported(codec)) => return FeedEnd::Error(format!("network stream: unsupported video ({codec})")),
            Err(NetworkError::Failed(why)) => return FeedEnd::Error(format!("network stream: {why}")),
            Err(_) => return FeedEnd::Closed,
        };
    }
}

/// Reads the sound that comes by itself. The stream goes on without it when it ends.
fn read_sound(mut download: Box<Download>, line: &Arc<Line>) {
    while let Ok((mut input, round)) = open_download(download) {
        let mut track = track(line, round);
        // SAFETY: the packet is freed here and the input stays open while it's read
        unsafe {
            let mut packet = ff::av_packet_alloc();
            input.control.wait_for_ever();
            while !packet.is_null() && input.read(packet) >= 0 {
                track.take(input.ctx, packet);
                ff::av_packet_unref(packet);
            }
            ff::av_packet_free(&mut packet);
        }
        input.close();
        match input.download.take() {
            Some(next) if next.error.is_none() => download = next,
            _ => return,
        }
    }
}

/// Where the stream is: this moment of its own clock was shown at that of ours.
#[derive(Clone, Copy, Debug)]
struct Clock {
    round: u32,
    media: i64,
    wall: u64,
}

impl Clock {
    fn due(&self, time: i64) -> u64 {
        self.wall.saturating_add_signed(time.saturating_sub(self.media))
    }

    fn position(&self, now: u64) -> i64 {
        self.media.saturating_add(now as i64 - self.wall as i64)
    }
}

/// When each picture is shown.
struct Player {
    pace: Pace,
    clock: Option<Clock>,
    /// The last picture's own time.
    last: i64,
    /// What has to be in hand on top of one part, and when that was last put to the test.
    spare: Duration,
    jumped: Option<u64>,
}

impl Player {
    fn new(pace: Pace) -> Player {
        Player { pace, clock: None, last: 0, spare: SPARE, jumped: None }
    }

    /// Drops what lies before a keyframe that has enough behind it to go on from, when there's more in hand than needed.
    fn jump(&mut self, queues: &mut Queues, now: u64) -> u32 {
        let (Some(first), Some(newest)) = (queues.pictures.front(), queues.pictures.back()) else { return 0 };
        let need = (self.pace.get() + self.spare).as_nanos() as i64;
        let enough = |p: &Picture| p.key && p.round == newest.round && newest.time.saturating_sub(p.time) >= need;
        let Some(at) = queues.pictures.iter().rposition(enough).filter(|at| *at > 0) else { return 0 };
        let gain = if first.round == newest.round { queues.pictures[at].time.saturating_sub(first.time) } else { 0 };
        if gain < LEAST_JUMP_NS.max(self.pace.get().as_nanos() as i64 / 4) {
            return 0;
        }
        for dropped in queues.pictures.drain(..at) {
            queues.held -= dropped.data.len();
        }
        self.clock = None;
        self.jumped = Some(now);
        at as u32
    }

    /// When the picture is due, the clock set by it where it starts one.
    fn due(&mut self, picture: &Picture, now: u64) -> u64 {
        let goes_on = |clock: &Clock| clock.round == picture.round && (0..=MAX_GAP_NS).contains(&picture.time.saturating_sub(self.last));
        let Some(clock) = self.clock.filter(goes_on) else {
            self.clock = Some(Clock { round: picture.round, media: picture.time, wall: now });
            self.last = picture.time;
            return now;
        };
        let due = clock.due(picture.time);
        // It wasn't here in time: everything after it moves back as much
        let late = picture.arrived.saturating_sub(due);
        if late < LATE_NS {
            return due;
        }
        self.move_back(late, now);
        due + late
    }

    /// Something came this much later than it was due: everything after it is shown as much later.
    fn move_back(&mut self, late: u64, now: u64) {
        if let Some(clock) = &mut self.clock {
            clock.wall += late;
        }
        if self.jumped.take_if(|at| now.saturating_sub(*at) < JUMP_PROVEN_NS).is_some() {
            self.spare = (self.spare * 2).min(MAX_SPARE);
        }
    }

    /// Takes the sound that's due out of the queue; when the next is due comes along.
    fn sound(&mut self, queues: &mut Queues, now: u64) -> (Vec<Vec<u8>>, Option<u64>) {
        let mut due = Vec::new();
        while let (Some((round, time, _)), Some(clock)) = (queues.sounds.front(), self.clock) {
            let ahead = time.saturating_sub(clock.position(now));
            // Of a round to come, or of this one and early
            let early = if *round == clock.round { ahead > SOUND_LEAD_NS && ahead <= MAX_QUEUED_NS } else { round.wrapping_sub(clock.round) < u32::MAX / 2 };
            if early {
                let at = (*round == clock.round).then(|| clock.due(time.saturating_sub(SOUND_LEAD_NS)));
                return (due, at);
            }
            // What belongs to pictures that were never shown is dropped
            let in_time = *round == clock.round && *time >= clock.media && (-MAX_SOUND_LATE_NS..=SOUND_LEAD_NS).contains(&ahead);
            let Some((_, _, pcm)) = queues.sounds.pop_front() else { break };
            queues.sound_held -= pcm.len();
            if in_time {
                if ahead < -LATE_ALLOWED_NS {
                    self.move_back(ahead.unsigned_abs(), now);
                }
                due.push(pcm);
            }
        }
        (due, None)
    }
}

pub(super) struct Paced {
    line: Arc<Line>,
    control: Arc<Control>,
    player: Player,
    /// When the last picture was handed on.
    shown: u64,
    rate: FrameRate,
    skipped: Arc<std::sync::atomic::AtomicU32>,
    /// Whether decoding can start at the last picture handed on.
    key: bool,
}

impl Paced {
    pub(super) fn open(video: Box<Download>, sound: Option<Box<Download>>, pace: Pace, control: &Arc<Control>, notes: &NetworkNotes) -> Result<(Codec, Paced), NetworkError> {
        // The download watches over how long a part may take
        let (feed, round) = open_piece(video, notes, Duration::from_secs(3600))?;
        let codec = feed.codec();
        let mut rate = FrameRate::default();
        if let Some(said) = feed.stated {
            rate.stated(said);
        }
        let line = Arc::new(Line::default());
        // What is dropped on the way counts for the stream that opened it
        let spawn = |name: &str, work: Box<dyn FnOnce(&Arc<Line>) + Send>| {
            let line = line.clone();
            std::thread::Builder::new().name(name.into()).spawn(move || work(&line)).map_err(|e| NetworkError::Failed(format!("couldn't start a thread: {e}")))
        };
        spawn("stream-parts", Box::new(move |line| {
            let end = read_pictures(feed, round, line);
            line.end(end);
        }))?;
        if let Some(sound) = sound {
            // The pictures' thread would wait for a reader that never comes
            spawn("stream-sound", Box::new(move |line| read_sound(sound, line))).inspect_err(|_| Stop(control.clone(), line.clone()).stop())?;
        }
        Ok((codec, Paced { line, control: control.clone(), player: Player::new(pace), shown: monotonic_ns(), rate, skipped: Arc::default(), key: false }))
    }

    fn next(&mut self) -> Result<Packet, FeedEnd> {
        let line = self.line.clone();
        let mut queues = line.queues();
        loop {
            if self.control.stopped() {
                return Err(FeedEnd::Stopped);
            }
            let now = monotonic_ns();
            let (sound, next_sound) = self.player.sound(&mut queues, now);
            if !sound.is_empty() {
                drop(queues);
                self.line.sink(|sink| sound.iter().for_each(|pcm| sink.push(pcm)));
                queues = line.queues();
                continue;
            }
            self.skipped.fetch_add(self.player.jump(&mut queues, now), Ordering::Relaxed);
            let due = match queues.pictures.front() {
                Some(picture) => {
                    let due = self.player.due(picture, now);
                    if due <= now {
                        self.player.last = picture.time;
                        let picture = queues.pictures.pop_front().expect("it was there");
                        queues.held -= picture.data.len();
                        self.line.changed.notify_all();
                        self.shown = now;
                        self.key = picture.key;
                        self.rate.frame(due);
                        return Ok(Packet { data: picture.data, time_ns: now });
                    }
                    due
                }
                None => {
                    if let Some(end) = &queues.end {
                        return Err(end.clone());
                    }
                    let by = self.shown + (PATIENCE + self.player.pace.get() * 3).as_nanos() as u64;
                    if now >= by {
                        return Err(FeedEnd::Error("network stream: no picture for too long".into()));
                    }
                    by
                }
            };
            let wait = Duration::from_nanos(due.min(next_sound.unwrap_or(u64::MAX)).saturating_sub(now));
            queues = line.changed.wait_timeout(queues, wait).unwrap_or_else(|e| e.into_inner()).0;
        }
    }
}

struct Stop(Arc<Control>, Arc<Line>);

impl FeedStopper for Stop {
    fn stop(&self) {
        self.0.stop();
        self.1.stop();
    }
}

impl VideoFeed for Paced {
    fn read(&mut self) -> Result<Packet, FeedEnd> {
        self.next().inspect_err(|end| {
            if let FeedEnd::Error(why) = end {
                telescope_core::diagnostics::events().add("INFO", why);
            }
            self.stopper().stop();
            self.line.end(end.clone());
        })
    }

    fn stopper(&self) -> Box<dyn FeedStopper> {
        Box::new(Stop(self.control.clone(), self.line.clone()))
    }

    fn skipped_frames(&self) -> Option<Arc<std::sync::atomic::AtomicU32>> {
        Some(self.skipped.clone())
    }

    fn frame_rate(&self) -> Option<SharedRate> {
        Some(self.rate.shared())
    }

    fn is_keyframe(&self, _data: &[u8]) -> bool {
        self.key
    }

    fn send_sound_to(&mut self, sink: Box<dyn SoundSink>) {
        *self.line.sink.lock().unwrap_or_else(|e| e.into_inner()) = Some(sink);
    }
}

impl Drop for Paced {
    fn drop(&mut self) {
        self.stopper().stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: i64 = 1_000_000;

    fn picture(ms: i64, arrived: u64) -> Picture {
        Picture { round: 0, time: ms * MS, key: ms % 1000 == 0, arrived: arrived * MS as u64, data: vec![0; 10] }
    }

    /// Plays a stream of 10 pictures a second whose parts of `part` ms arrive at these times (ms): when each picture shown was filmed and shown.
    fn played(part: i64, arrivals: &[u64], until: u64) -> Vec<(i64, u64)> {
        let pace = Pace::default();
        pace.set(Duration::from_millis(part as u64));
        let (mut player, mut queues, mut shown) = (Player::new(pace), Queues::default(), Vec::new());
        for now in 0..until {
            for (n, _) in arrivals.iter().enumerate().filter(|(_, at)| **at == now) {
                queues.pictures.extend((0..part / 100).map(|i| picture(n as i64 * part + i * 100, now)));
            }
            let at = now * MS as u64;
            player.jump(&mut queues, at);
            while let Some(first) = queues.pictures.front() {
                if player.due(first, at) > at {
                    break;
                }
                player.last = first.time;
                shown.push((queues.pictures.pop_front().unwrap().time / MS, now));
            }
        }
        shown
    }

    #[test]
    fn parts_are_played_at_their_own_speed() {
        let shown = played(2000, &[0, 1900, 3950, 5900], 6000);
        assert_eq!(shown.len(), 60, "none is left out");
        assert!(shown.iter().all(|(filmed, at)| *filmed == *at as i64), "{shown:?}");
    }

    #[test]
    fn a_late_part_moves_the_rest_back_and_a_pile_is_cut_short() {
        let shown = played(1000, &[0, 1000, 2500, 3000, 4000, 5000, 6000, 7000], 7900);
        assert_eq!(shown.iter().find(|(filmed, _)| *filmed == 2000).unwrap().1, 2500);
        assert!(shown.iter().all(|(filmed, at)| *at as i64 - filmed <= 500), "{shown:?}");
        // Four parts at once after 5 seconds of nothing: on at a keyframe with one part and a bit behind it
        let shown = played(1000, &[0, 5000, 5000, 5000, 5000, 5400, 6400, 7400], 8300);
        let after: Vec<_> = shown.iter().filter(|(_, at)| *at >= 5000).collect();
        assert!(after[0].0 >= 3000, "{after:?}");
        assert!(after.windows(2).all(|w| w[1].1 - w[0].1 <= 100), "it doesn't stop again: {after:?}");
    }

    #[test]
    fn sound_comes_out_with_its_picture() {
        let (mut player, mut queues) = (Player::new(Pace::default()), Queues::default());
        let first = picture(5000, 0);
        player.due(&first, 0);
        for (round, ms) in [(0, 4000), (0, 5000), (0, 5030), (0, 5100), (1, 0)] {
            queues.sounds.push_back((round, ms * MS, vec![ms as u8; 2]));
        }
        let (now, next) = player.sound(&mut queues, 0);
        assert_eq!((now.len(), next), (2, Some(60 * MS as u64)), "an old one is dropped and an early one waits");
        assert_eq!(player.sound(&mut queues, 60 * MS as u64).0.len(), 1);
        assert_eq!(queues.sounds.len(), 1, "the next round's waits for its picture");
        player.due(&Picture { round: 1, ..picture(0, 0) }, 90 * MS as u64);
        assert_eq!(player.sound(&mut queues, 90 * MS as u64).0.len(), 1);
    }

    #[test]
    fn pictures_wait_for_sound_that_comes_later_than_they_do() {
        let (mut player, mut queues, mut heard) = (Player::new(Pace::default()), Queues::default(), Vec::new());
        player.due(&picture(0, 0), 0);
        for now in 0..3000 {
            if now % 20 == 0 && now >= 300 {
                queues.sounds.push_back((0, (now - 300) * MS, vec![0; 2]));
            }
            if !player.sound(&mut queues, (now * MS) as u64).0.is_empty() {
                heard.push(now);
            }
        }
        assert_eq!(heard.len(), 135, "none is dropped");
        assert_eq!(player.due(&Picture { round: 0, ..picture(100, 0) }, 0), 400 * MS as u64);
    }

    #[test]
    fn sound_without_a_time_follows_the_one_before_it() {
        let line = Line::default();
        for (round, time) in [(0, None), (0, Some(100 * MS)), (0, None), (1, None), (1, Some(0))] {
            line.sound(round, time, vec![0; 2880]);
        }
        let times: Vec<_> = line.queues().sounds.iter().map(|(round, time, _)| (*round, time / MS)).collect();
        assert_eq!(times, [(0, 100), (0, 120), (0, 130), (0, 150), (1, 0), (1, 20)]);
    }

    #[test]
    fn what_waits_stays_limited() {
        let line = Arc::new(Line::default());
        for n in 0..2000 {
            line.sound(0, Some(n * 21 * MS), vec![0; 4096]);
        }
        assert!(line.queues().sound_held <= MAX_SOUND);
        let filling = line.clone();
        let thread = std::thread::spawn(move || (0..1000).for_each(|n| filling.picture(picture(n * 100, 0))));
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(line.queues().pictures.len(), 401, "40 seconds");
        line.stop();
        thread.join().unwrap();
    }
}
