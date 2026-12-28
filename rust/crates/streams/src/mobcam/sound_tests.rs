//! Moblin's sound next to its picture, from the stand-in phone to what an app hears. `TELESCOPE_SOUND_SECONDS` runs each for longer, to see
//! whether the two drift apart.

use super::fake_phone::{audio_at, audio_config, clip, config, frame_at, hello, message, pitch, FakePhone, Timing, Video, CLOCK_US, FRAME_US, HUM, SHADE};
use super::protocol::SoundFormat;
use super::sound::Sound;
use super::tests::{source, IDR, RECORD};
use super::*;
use crate::usbmux::fake::{self, usb_phone};
use std::io::Write;
use std::net::TcpListener;
use std::thread;
use telescope_audio::worker::{AudioWorker, MicSink, OpenSink};
use telescope_core::h264::Standard;
use telescope_core::media::{DecodeOptions, FrameReader};
use telescope_core::testing::FakeHost;
use telescope_media::FfmpegMedia;

/// When a flash was seen or a beep heard, and which of the loop's it was.
type Seen = (Instant, usize);

/// A beep being heard: when it started, its samples so far and how often they changed sides.
#[derive(Clone, Copy)]
struct Beep {
    began: Instant,
    samples: u32,
    turns: u32,
    above: bool,
}

/// Enough of a beep to tell its pitch, in samples.
const TELLING: u32 = 1200;

/// The virtual microphone's stand-in: takes sound at the speed it plays and notes when each beep starts.
#[derive(Default)]
struct Listener {
    began: Option<Instant>,
    samples: u64,
    quiet: u64,
    beep: Option<Beep>,
    beeps: Arc<Mutex<Vec<Seen>>>,
    heard: Arc<Mutex<Vec<i16>>>,
}

impl MicSink for Listener {
    fn write(&mut self, samples: &[i16]) -> std::io::Result<()> {
        let began = *self.began.get_or_insert_with(Instant::now);
        let at = |sample: u64| began + Duration::from_micros(sample * 1000 / 48);
        for (n, sample) in samples.iter().enumerate() {
            let loud = sample.unsigned_abs() >= 2000;
            if loud && self.quiet > 1200 {
                self.beep = Some(Beep { began: at(self.samples + n as u64), samples: 0, turns: 0, above: *sample > 0 });
            }
            self.quiet = if loud { 0 } else { self.quiet + 1 };
            let Some(beep) = &mut self.beep else { continue };
            beep.samples += 1;
            if loud && beep.above != (*sample > 0) {
                (beep.turns, beep.above) = (beep.turns + 1, *sample > 0);
            }
            if beep.samples == TELLING {
                let heard = f64::from(beep.turns) / 2.0 * 48_000.0 / f64::from(TELLING);
                let which = (0..8).min_by_key(|&flash| (pitch(flash) - heard).abs() as u64).unwrap();
                self.beeps.lock().unwrap().push((beep.began, which));
                self.beep = None;
            }
        }
        self.samples += samples.len() as u64;
        self.heard.lock().unwrap().extend(samples);
        thread::sleep(at(self.samples).saturating_duration_since(Instant::now()));
        Ok(())
    }
}

/// How much later than its flash each beep was heard, in ms. A microphone whose clock runs fast records them earlier and earlier, which isn't Telescope's doing.
fn offsets(flashes: &[Seen], beeps: &[Seen], began: Instant, fast_ppm: u64) -> Vec<f64> {
    let ms = |to: &Instant, from: &Instant| to.saturating_duration_since(*from).as_secs_f64() * 1000.0;
    let late = |beep: &Instant, flash: &Instant| ms(beep, flash) - ms(flash, beep) + ms(flash, &began) * fast_ppm as f64 / 1e6;
    flashes.iter()
        .filter_map(|(flash, which)| beeps.iter().filter(|beep| beep.1 == *which).map(|(beep, _)| late(beep, flash)).min_by(|a, b| a.abs().total_cmp(&b.abs())))
        .collect()
}

/// Whether the last beeps came with their flashes, as far as anyone notices.
fn close(offsets: &[f64]) -> bool {
    offsets.len() >= 3 && offsets[offsets.len() - 3..].iter().filter(|offset| !(-45.0..=125.0).contains(*offset)).count() <= 1
}

/// What the app does with an added phone: its stream, opened again when it's lost, and the Microphone card's worker once there's sound.
struct App {
    plugin: MobcamPlugin,
    host: FakeHost,
    reader: Option<Box<dyn FrameReader>>,
    worker: Option<AudioWorker>,
    flashes: Vec<Seen>,
    beeps: Arc<Mutex<Vec<Seen>>>,
    heard: Arc<Mutex<Vec<i16>>>,
    dark: bool,
    /// When the phone's clocks started, and how much faster its microphone's runs.
    began: Instant,
    fast_ppm: u64,
    _mux: fake::FakeMux,
}

impl App {
    fn new(port: u16, began: Instant, fast_ppm: u64) -> App {
        let mux = fake::start(vec![usb_phone(1)], move |socket| fake::proxy(socket, port));
        let mut plugin = MobcamPlugin::new(Arc::new(FfmpegMedia), true).with_cables(Cables::of(mux.daemon.clone())).without_discovery();
        let mut host = FakeHost::new();
        plugin.setup(&mut host);
        assert!(!plugin.mics().has(SOURCE_ID), "nothing is known about its sound yet");
        App { plugin, host, reader: None, worker: None, flashes: Vec::new(), beeps: Arc::default(), heard: Arc::default(), dark: false, began, fast_ppm, _mux: mux }
    }

    fn open(&self) -> Option<Box<dyn FrameReader>> {
        let (codec, feed) = self.host.stream_sources[0].open_feed().ok()?;
        let decoder = FfmpegMedia.decoder(codec, &DecodeOptions { hardware: false }).unwrap();
        Some(FfmpegMedia.frame_reader(feed, decoder).unwrap())
    }

    /// Streams for `long`, or up to two minutes more until sound and picture are close, since a busy computer leaves the sound late for a few
    /// seconds. Gives how much later than its flash each beep since then was heard, in ms.
    fn play(&mut self, long: Duration) -> Vec<f64> {
        self.play_until(long, close)
    }

    /// The same up to when the offsets are `good`.
    fn play_until(&mut self, long: Duration, good: impl Fn(&[f64]) -> bool) -> Vec<f64> {
        let (began, first) = (Instant::now(), self.flashes.len());
        loop {
            let offsets = offsets(&self.flashes[first..], &self.beeps.lock().unwrap(), self.began, self.fast_ppm);
            if began.elapsed() >= long && (good(&offsets) || began.elapsed() >= long + Duration::from_secs(120)) {
                return offsets;
            }
            self.show_next();
        }
    }

    /// Streams until the next flash.
    fn play_to_flash(&mut self) {
        let flashes = self.flashes.len();
        while self.flashes.len() == flashes {
            self.show_next();
        }
    }

    fn show_next(&mut self) {
        let Some(reader) = &mut self.reader else {
            self.reader = self.open();
            return;
        };
        let Ok(read) = reader.read() else {
            self.reader = None;
            return;
        };
        let luma = read.frame.data[(read.frame.width * (read.frame.height + 1) / 2) as usize];
        let bright = luma > 128;
        if bright && self.dark {
            let shade = f64::from(SHADE) * 219.0 / 255.0;
            self.flashes.push((Instant::now(), (f64::from(235u8.saturating_sub(luma)) / shade).round() as usize));
        }
        self.dark = !bright;
        if self.worker.is_none() && self.plugin.mics().has(SOURCE_ID) {
            self.listen();
        }
    }

    fn listen(&mut self) {
        let (mics, beeps, heard) = (self.plugin.mics(), self.beeps.clone(), self.heard.clone());
        assert_eq!(mics.mic_of(SOURCE_ID), Some(MicOf::Stream));
        let open_sink: OpenSink = Arc::new(move || Ok(Box::new(Listener { beeps: beeps.clone(), heard: heard.clone(), ..Listener::default() })));
        let mut worker = AudioWorker::with(&mics.key(SOURCE_ID), Arc::new(move |stop| mics.open_stoppable(SOURCE_ID, stop).unwrap()), open_sink,
                                           Arc::new(|_, _| {}), Duration::from_millis(200), Box::new(|| Ok(None)));
        worker.start();
        self.worker = Some(worker);
    }
}

fn say(name: &str, offsets: &[f64]) {
    let middle = |part: &[f64]| {
        let mut part = part.to_vec();
        part.sort_by(f64::total_cmp);
        part.get(part.len() / 2).copied().unwrap_or(f64::NAN)
    };
    let settled = &offsets[offsets.len().min(3)..];
    let (least, most) = settled.iter().fold((f64::MAX, f64::MIN), |(a, b), &x| (a.min(x), b.max(x)));
    let part = offsets.len().min(10);
    eprintln!("{name}: {} beeps, sound after picture by {:.0} ms in the first {part}, {:.0} ms in the last {part}, {least:.0} to {most:.0} from the fourth on; all: {:.0?}",
              offsets.len(), middle(&offsets[..part]), middle(&offsets[offsets.len() - part..]), &offsets[..offsets.len().min(20)]);
}

fn together(name: &str, aac: bool, timing: Timing) {
    let Some((video, audio)) = clip(aac, Standard::H264, false, if aac { 8 } else { 6 }) else { return };
    let phone = FakePhone::start_with(video, Some(audio), timing);
    let mut app = App::new(phone.port, Instant::now(), timing.fast_ppm);
    let seconds = std::env::var("TELESCOPE_SOUND_SECONDS").ok().and_then(|s| s.parse().ok()).unwrap_or(1.5);
    let before = app.play(Duration::from_secs_f64(seconds));
    say(name, &before);
    assert!(close(&before), "{name}: {before:?}");

    phone.cut();
    let after = app.play(Duration::from_secs(1));
    say(&format!("{name}, after the cable was out"), &after);
    assert!(close(&after), "{name}, after the cable was out: {after:?}");

    // The card heard of it, once
    let posts = app.host.take_posted();
    assert_eq!(posts, [(P_SOUND.to_string(), Value::from(SOURCE_ID))]);
    app.plugin.on_event(&mut app.host, &Event::Posted { owner: PLUGIN_NAME.into(), token: P_SOUND.into(), data: posts[0].1.clone() });
    assert!(app.host.events.iter().any(|e| matches!(e, Event::SourceSoundFound { source_id } if source_id == SOURCE_ID)));
}

#[test]
fn aac_is_heard_with_its_picture_also_after_the_cable_was_out() {
    together("AAC", true, Timing { encoding: Duration::from_millis(40), fast_ppm: 100 });
}

#[test]
fn opus_is_heard_with_a_picture_that_takes_long_to_encode() {
    together("Opus, slow pictures", false, Timing { encoding: Duration::from_millis(150), fast_ppm: 0 });
}

/// The longest the hum was gone, in ms, and the sharpest bend in the sound, which a click makes.
fn hole_and_bend(heard: &[i16]) -> (usize, i32) {
    let level = HUM * 32767.0 / 2.0;
    let gone = |part: &[i16]| part.iter().all(|&sample| f64::from(sample).abs() < level);
    let hole = heard.chunks(48).map(gone).fold((0, 0), |(most, now), gone| if gone { (most.max(now + 1), now + 1) } else { (most, 0) }).0;
    let bend = heard.windows(3).map(|part| (i32::from(part[0]) - 2 * i32::from(part[1]) + i32::from(part[2])).abs()).max();
    (hole, bend.unwrap_or(0))
}

/// Notes how long the computer keeps this program waiting, by a thread that sleeps a few milliseconds at a time.
struct Stalls(Arc<Mutex<Duration>>);

impl Stalls {
    fn watch() -> Stalls {
        let longest = Arc::new(Mutex::new(Duration::ZERO));
        let noted = Arc::downgrade(&longest);
        thread::spawn(move || {
            const NAP: Duration = Duration::from_millis(5);
            while noted.strong_count() > 0 {
                let began = Instant::now();
                thread::sleep(NAP);
                let Some(longest) = noted.upgrade() else { return };
                let mut longest = longest.lock().unwrap();
                *longest = longest.max(began.elapsed().saturating_sub(NAP));
            }
        });
        Stalls(longest)
    }

    fn longest(&self) -> Duration {
        *self.0.lock().unwrap()
    }
}

/// Moblin sends no pictures for up to half a second while it changes to another size and its sound goes on.
fn another_size(standard: Standard) {
    let Some((video, audio)) = clip(true, standard, true, 1) else { return };
    let larger = Video::flashes(standard, (640, 480), 32, 1).unwrap();
    let phone = FakePhone::start_with(video.clone(), Some(audio), Timing { encoding: Duration::from_millis(40), fast_ppm: 0 });
    let mut app = App::new(phone.port, Instant::now(), 0);
    say("Before another size", &app.play(Duration::ZERO));
    // Once is enough, since a busy computer makes sound late too. A failed try on a computer that stood still or was behind already says nothing about Telescope
    let (started, mut failed) = (Instant::now(), 0);
    for size in [&larger, &video].into_iter().cycle() {
        // Late sound catches up a little at a time while nobody pauses, and has to before a try
        app.play_until(Duration::ZERO, |offsets| offsets.last().is_some_and(|late| late.abs() < 30.0));
        app.play_to_flash();
        let (from, stalls) = (app.heard.lock().unwrap().len(), Stalls::watch());
        *phone.video.lock().unwrap() = size.clone();
        app.play_to_flash();
        let until = Instant::now() + Duration::from_millis(400);
        // A busy computer has heard less by then than what is looked at below
        while Instant::now() < until || app.heard.lock().unwrap().len() < from + 45_600 {
            assert!(until.elapsed() < Duration::from_secs(20), "the sound stopped after the change");
            app.show_next();
        }
        let late = offsets(&app.flashes[app.flashes.len() - 1..], &app.beeps.lock().unwrap(), app.began, 0);
        // Between the beeps, so a click stands out, and the same stretch of the last round, a loop of 51,200 samples earlier
        let (now, last) = {
            let heard = app.heard.lock().unwrap();
            (hole_and_bend(&heard[from + 14_400..from + 45_600]), hole_and_bend(&heard[from + 14_400 - 51_200..from + 45_600 - 51_200]))
        };
        let stall = stalls.longest();
        eprintln!("another size: sound after picture by {late:.0?} ms, gone for {} ms, bent by {} ({} before), the computer stood still for {stall:.0?}", now.0, now.1, last.1);
        // A computer that stood still makes the sound late by as long, and can leave a hole as long
        let allowed = 40.0 + stall.as_secs_f64() * 1000.0;
        let hole = 10 + stall.as_millis().min(40) as usize;
        if late.iter().any(|late| late.abs() < allowed) && now.0 < hole && now.1 <= 2 * last.1.max(20) {
            return;
        }
        // Sound that was broken before the change already isn't the change's doing
        let broken = last.0 >= 10 || last.1 > 40;
        failed += u32::from(stall < Duration::from_millis(40) && !broken);
        assert!(failed < 3 && started.elapsed() < Duration::from_secs(120), "late, with a hole or with a click after every change");
    }
}

#[test]
fn sound_stays_with_its_picture_at_another_size() {
    another_size(Standard::H264);
}

#[test]
fn h265_stays_with_its_sound_at_another_size() {
    another_size(Standard::H265);
}

/// Opus for 20 ms of silence.
const QUIET: &[u8] = &[0xF8, 0xFF, 0xFE];
/// What it decodes to, in bytes.
const PIECE: usize = 1920;
const MS: u64 = 1_000_000;

/// A connection's sound with someone listening, and the mic that shows what was handed on.
fn listened() -> (Sound, Arc<mic::Mic>) {
    let mic = Arc::new(mic::Mic::with_silence(&SOUND, Duration::from_secs(60)));
    let listening = mic.clone();
    thread::spawn(move || {
        // Kept, so the mic stays listened to without anyone taking its sound
        std::mem::forget(listening.listen(&OpenStop::default()));
    });
    while !mic.listened() {
        thread::sleep(Duration::from_millis(1));
    }
    let mut sound = Sound::new(Arc::new(FfmpegMedia), mic.connection(), Box::new(|| {}));
    sound.configure(Some(SoundFormat::Opus));
    (sound, mic)
}

#[test]
fn sound_waits_for_its_picture_within_limits() {
    let (mut sound, mic) = listened();
    sound.take(QUIET, 0, 0);
    assert_eq!(mic.queued(), 0, "there's no picture yet");
    sound.picture(1000 * MS, 0);
    for ahead in [0, 40, 60, 80] {
        sound.take(QUIET, (1000 + ahead) * MS, 0);
    }
    assert_eq!(mic.queued(), 2 * PIECE, "the picture is behind");
    sound.picture(1033 * MS, 33 * MS);
    assert_eq!(mic.queued(), 3 * PIECE);
    sound.picture(1066 * MS, 66 * MS);
    assert_eq!(mic.queued(), 4 * PIECE);
    // No picture for a while: it waits for as long as one usually takes
    sound.take(QUIET, 1140 * MS, 80 * MS);
    sound.take(QUIET, 1160 * MS, 99 * MS);
    assert_eq!(mic.queued(), 4 * PIECE);
    sound.take(QUIET, 1180 * MS, 120 * MS);
    assert_eq!(mic.queued(), 6 * PIECE);
    // Far ahead, it waits 300 ms and no longer
    sound.take(QUIET, 1700 * MS, 140 * MS);
    sound.take(QUIET, 1720 * MS, 439 * MS);
    assert_eq!(mic.queued(), 7 * PIECE);
    sound.take(QUIET, 1740 * MS, 441 * MS);
    assert_eq!(mic.queued(), 8 * PIECE);
    // Stamps that have nothing to do with the pictures' hold nothing up
    let (mut sound, mic) = listened();
    sound.picture(1000 * MS, 0);
    for stamp in [0, 5_000 * MS, u64::MAX] {
        sound.take(QUIET, stamp, 0);
    }
    assert_eq!(mic.queued(), 3 * PIECE);
}

#[test]
fn a_phone_that_floods_the_sound_fills_no_memory() {
    let (mut sound, mic) = listened();
    sound.picture(0, 0);
    // All at one moment, so nothing has waited long
    for _ in 0..20_000 {
        sound.take(QUIET, 500 * MS, 0);
        assert!(sound.held_bytes() <= 96_000 + PIECE);
    }
    assert!(mic.queued() <= 57_600);
}

#[test]
fn sound_that_makes_no_sense_leaves_the_picture_alone() {
    let broken = [
        message(5, &[]), message(5, &[0, 0, 0]), message(5, &[0, 0, 0, 0xbb, 0x80, 2, 0, 0, 0, 9, 0x11]), audio_config(7, &[1, 2, 3]), audio_config(0, &[]),
        audio_config(0, &[0xff; 60_000]), audio_config(1, b"OpusHead"), audio_at(CLOCK_US, &[0xff; 60_000]), audio_config(0, &[0x11, 0x90]),
        message(6, &[]), message(6, &[1; 7]), audio_at(CLOCK_US, &[]), audio_at(CLOCK_US, &[0; 40]), audio_at(u64::MAX, &[0xff; 60_000]), message(77, &[1; 100]),
    ];
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let mut source = source(listener.local_addr().unwrap().port());
    // Nothing of it is ever heard, so that's how long the listener waits
    source.mic = Arc::new(mic::Mic::with_silence(&SOUND, Duration::from_secs(1)));
    let sent = broken.concat();
    let peer = thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        let mut bytes = [hello(), sent.clone(), config(0, (1280, 720), RECORD)].concat();
        for round in 0..50 {
            bytes.extend(frame_at(CLOCK_US + round * FRAME_US, IDR, true));
            bytes.extend(&sent);
        }
        let _ = socket.write_all(&bytes);
        socket
    });
    // With someone listening, so everything reaches a decoder
    let mic = source.mic.clone();
    let listening = thread::spawn(move || drop(mic.listen(&OpenStop::default())));
    let (_, mut feed) = source.open_feed().unwrap();
    for _ in 0..50 {
        feed.read().unwrap();
    }
    drop(peer.join().unwrap());
    listening.join().unwrap();
}
