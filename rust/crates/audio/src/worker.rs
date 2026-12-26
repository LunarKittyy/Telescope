//! Plays the phone's microphone into the virtual microphone. A reader fills the jitter buffer from the phone. The output drains it, by asking
//! whenever an app takes some sound (PipeWire, Windows) or through a writer thread at the output's own pace (PulseAudio's pipe).
//!
//! Each connection is read on a thread of its own, so a hand-over can switch to the new route at once even while a
//! read on the old one is stuck: the old thread lets go as soon as its read comes back.

use telescope_core::i18n::Fields;
use crate::jitter::{JitterBuffer, CHUNK};
use crate::shape::{Controls, MakeDenoiser, Measure, Shaper};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use telescope_core::audio::{AudioFeed, AudioPacket, MicDevice, MicLevel, MicSettings, MicStream};
use telescope_core::i18n::tr;
use telescope_core::media::{FeedEnd, FeedStopper, OpenStop};

/// A lost connection is tried again this soon, then after twice as long each time...
const FIRST_RETRY: Duration = Duration::from_millis(200);
/// ...up to this.
pub const RETRY: Duration = Duration::from_secs(3);

/// Opens the phone's audio on one route; the error is what the card shows. An open that waits for audio ends when the
/// OpenStop is stopped.
pub type Opener = Arc<dyn Fn(&OpenStop) -> Result<Box<dyn AudioFeed>, String> + Send + Sync>;

/// Where the virtual microphone takes the audio (FifoSink, the Windows output, a test's stand-in).
pub trait MicSink: Send {
    /// Blocks at the output's pace.
    fn write(&mut self, samples: &[i16]) -> std::io::Result<()>;
    /// The microphone to hand the sound to when it asks for it by itself, in place of write().
    fn device(&self) -> Option<Arc<dyn MicDevice>> {
        None
    }
}

/// A microphone that asks for its sound.
pub struct Asking(pub Arc<dyn MicDevice>);

impl MicSink for Asking {
    fn write(&mut self, _samples: &[i16]) -> std::io::Result<()> {
        Ok(())
    }

    fn device(&self) -> Option<Arc<dyn MicDevice>> {
        Some(self.0.clone())
    }
}

pub type OpenSink = Arc<dyn Fn() -> Result<Box<dyn MicSink>, String> + Send + Sync>;

/// on_status(kind, text) from the worker's threads: "ok" once audio flows, "err" with the reason.
pub type OnStatus = Arc<dyn Fn(&str, &str) + Send + Sync>;

struct Route {
    url: String,
    open: Opener,
}

enum Wake {
    /// The connection with this number ended, with what to say (None: nothing, a hand-over or a stop).
    Ended(u64, Option<String>),
    /// A hand-over's connection is ready: its feed, its first audio and its URL.
    Ready(Box<dyn AudioFeed>, AudioPacket, String),
}

struct Shared {
    stop: AtomicBool,
    controls: Controls,
    buffer: Mutex<JitterBuffer>,
    measure: Mutex<Measure>,
    on_status: OnStatus,
    route: Mutex<Route>,
    /// The connection whose audio goes into the buffer; others let go.
    current: AtomicU64,
    /// Ends a read stuck on the connection going into the buffer.
    reading: Mutex<Option<Box<dyn FeedStopper>>>,
    /// Ends an open that's still waiting.
    opening: OpenStop,
    wakes: Mutex<Vec<Wake>>,
    signal: Condvar,
    retry: Duration,
    /// Audio came since the last try to connect.
    heard: AtomicBool,
}

impl Shared {
    fn wake(&self, w: Wake) {
        self.wakes.lock().unwrap_or_else(|e| e.into_inner()).push(w);
        self.signal.notify_all();
    }

    fn stopped(&self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }

    /// feed is what's read from now; the connection before it lets go of a read it's stuck in.
    fn read_from(&self, feed: &dyn AudioFeed) {
        let last = std::mem::replace(&mut *self.reading.lock().unwrap_or_else(|e| e.into_inner()), feed.stopper());
        if let Some(last) = last {
            last.stop();
        }
    }

    /// Waits up to d for a stop or a wake; true once stopped.
    fn wait(&self, d: Duration) -> bool {
        let until = Instant::now() + d;
        let mut wakes = self.wakes.lock().unwrap_or_else(|e| e.into_inner());
        while !self.stopped() && wakes.is_empty() {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            wakes = self.signal.wait_timeout(wakes, left).unwrap_or_else(|e| e.into_inner()).0;
        }
        self.stopped()
    }
}

pub struct AudioWorker {
    shared: Arc<Shared>,
    threads: Vec<JoinHandle<()>>,
    make_denoiser: Option<MakeDenoiser>,
    open_sink: OpenSink,
}

impl AudioWorker {
    pub fn new(url: &str, open: Opener, open_sink: OpenSink, on_status: OnStatus) -> AudioWorker {
        AudioWorker::with(url, open, open_sink, on_status, RETRY, Box::new(crate::denoise::make))
    }

    pub fn with(url: &str, open: Opener, open_sink: OpenSink, on_status: OnStatus, retry: Duration,
                make_denoiser: MakeDenoiser) -> AudioWorker {
        AudioWorker {
            shared: Arc::new(Shared {
                stop: AtomicBool::new(false),
                controls: Controls::default(),
                buffer: Mutex::new(JitterBuffer::default()),
                measure: Mutex::new(Measure::default()),
                on_status,
                route: Mutex::new(Route { url: url.into(), open }),
                current: AtomicU64::new(0),
                reading: Mutex::new(None),
                opening: OpenStop::default(),
                wakes: Mutex::new(Vec::new()),
                signal: Condvar::new(),
                retry,
                heard: AtomicBool::new(false),
            }),
            threads: Vec::new(),
            make_denoiser: Some(make_denoiser),
            open_sink,
        }
    }

    /// Wakes the writer too, which makes it and lets go of it.
    pub fn set_noise_reduction(&self, on: bool) {
        let _wakes = self.shared.wakes.lock().unwrap_or_else(|e| e.into_inner());
        self.shared.controls.set_noise_reduction(on);
        self.shared.signal.notify_all();
    }

    pub fn controls(&self) -> &Controls {
        &self.shared.controls
    }

    /// (peak, rms, limited) since the last call.
    pub fn take_level(&self) -> (f32, f32, bool) {
        self.shared.controls.take_level()
    }

    pub fn url(&self) -> String {
        self.shared.route.lock().unwrap_or_else(|e| e.into_inner()).url.clone()
    }

    pub fn start(&mut self) {
        // Not waited for at stop: it may be opening a phone that can't be reached, and once stopped it lets go of anything it gets
        let s = self.shared.clone();
        std::thread::Builder::new().name("mic-read".into()).spawn(move || read_loop(&s)).expect("thread");
        let s = self.shared.clone();
        let open_sink = self.open_sink.clone();
        let make = self.make_denoiser.take().unwrap_or_else(|| Box::new(|| Ok(None)));
        self.threads.push(std::thread::Builder::new().name("mic-write".into())
            .spawn(move || write_loop(&s, &open_sink, &Filler::new(s.clone()), Some(make))).expect("thread"));
    }

    pub fn stop(&mut self) {
        {
            let _wakes = self.shared.wakes.lock().unwrap_or_else(|e| e.into_inner()); // so nobody about to wait misses it
            self.shared.stop.store(true, Ordering::SeqCst);
        }
        self.shared.current.store(u64::MAX, Ordering::SeqCst);
        self.shared.signal.notify_all();
        self.shared.opening.stop();
        let reading = self.shared.reading.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(reading) = reading {
            reading.stop();
        }
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }

    /// Moves to url without a gap: opens it next to the current connection and switches once audio comes through. If
    /// it doesn't, the current one keeps going and the next reconnect goes to url.
    pub fn hand_over(&self, url: &str, open: Opener) {
        *self.shared.route.lock().unwrap_or_else(|e| e.into_inner()) = Route { url: url.into(), open: open.clone() };
        let s = self.shared.clone();
        let url = url.to_string();
        let _ = std::thread::Builder::new().name("mic-handover".into()).spawn(move || {
            let mut feed = match open(&s.opening) {
                Ok(f) => f,
                Err(_) => {
                    log::info!("Couldn't open the microphone's new connection; staying on the old one");
                    return;
                }
            };
            let Ok(first) = feed.read() else { return };
            if first.data.is_empty() || s.stopped() || s.route.lock().unwrap_or_else(|e| e.into_inner()).url != url {
                return;
            }
            s.wake(Wake::Ready(feed, first, url));
        });
    }
}

impl Drop for AudioWorker {
    fn drop(&mut self) {
        if !self.threads.is_empty() {
            self.stop();
        }
    }
}

impl AudioWorker {
    pub fn set_settings(&mut self, settings: &MicSettings) {
        MicStream::set_settings(self, settings)
    }
}

impl MicStream for AudioWorker {
    fn set_settings(&mut self, settings: &MicSettings) {
        let c = self.controls();
        c.set_muted(settings.muted);
        c.set_gain(10f32.powf(settings.gain_db / 20.0));
        c.set_limit(settings.limiter);
        c.set_auto_level(settings.auto_level);
        self.set_noise_reduction(settings.noise_reduction);
    }

    fn level(&self) -> MicLevel {
        let (peak, rms, _) = self.take_level();
        MicLevel { peak, rms }
    }

    fn stop(mut self: Box<Self>) {
        AudioWorker::stop(&mut self);
    }
}

/// Reads one connection into the buffer until it ends or another one takes over.
fn pump(s: Arc<Shared>, id: u64, mut feed: Box<dyn AudioFeed>, first: Option<AudioPacket>) {
    let mut told = false;
    let mut next = first;
    let reason = loop {
        if s.stopped() || s.current.load(Ordering::SeqCst) != id {
            break None;
        }
        let packet = match next.take().map(Ok).unwrap_or_else(|| feed.read()) {
            Ok(p) if !p.data.is_empty() => p,
            Err(FeedEnd::Stopped) => break None,
            Ok(_) | Err(_) => break Some(tr("The microphone stopped.")),
        };
        if s.stopped() || s.current.load(Ordering::SeqCst) != id {
            break None;
        }
        {
            let mut buffer = s.buffer.lock().unwrap_or_else(|e| e.into_inner());
            if feed.restarted() {
                buffer.new_feed(); // don't count the gap as audio running late
            }
            buffer.push(&packet.data, packet.at);
        }
        s.measure.lock().unwrap_or_else(|e| e.into_inner()).measure(&s.controls, &packet.data);
        if !told {
            (s.on_status)("ok", "");
            s.heard.store(true, Ordering::SeqCst);
            told = true;
        }
    };
    drop(feed);
    s.wake(Wake::Ended(id, reason));
}

fn read_loop(s: &Arc<Shared>) {
    let mut next_id = 0u64;
    let mut running: Option<u64> = None;
    let mut retry = FIRST_RETRY;
    while !s.stopped() {
        let wakes: Vec<Wake> = std::mem::take(&mut *s.wakes.lock().unwrap_or_else(|e| e.into_inner()));
        let mut problem: Option<String> = None;
        let mut ended = false;
        for w in wakes {
            match w {
                // The route moved on since this one connected (a newer hand-over, say): it lets go
                Wake::Ready(_, _, url) if s.route.lock().unwrap_or_else(|e| e.into_inner()).url != url => {}
                Wake::Ready(feed, first, _) => {
                    next_id += 1;
                    s.current.store(next_id, Ordering::SeqCst);
                    s.buffer.lock().unwrap_or_else(|e| e.into_inner()).new_feed();
                    s.measure.lock().unwrap_or_else(|e| e.into_inner()).reset();
                    running = Some(next_id);
                    s.read_from(&*feed);
                    let (s2, id) = (s.clone(), next_id);
                    let _ = std::thread::Builder::new().name("mic-read".into()).spawn(move || pump(s2, id, feed, Some(first)));
                }
                Wake::Ended(id, reason) if Some(id) == running => {
                    running = None;
                    ended = true;
                    problem = reason;
                }
                Wake::Ended(..) => {}
            }
        }
        if s.stopped() {
            break;
        }
        if running.is_none() {
            if ended {
                if let Some(p) = &problem {
                    (s.on_status)("err", p);
                }
                // a hand-over meanwhile goes ahead at once
                if s.heard.swap(false, Ordering::SeqCst) {
                    retry = FIRST_RETRY;
                }
                if s.wait(retry.min(s.retry)) {
                    break;
                }
                retry = (retry * 2).min(RETRY);
                if !s.wakes.lock().unwrap_or_else(|e| e.into_inner()).is_empty() {
                    continue;
                }
            }
            let open = s.route.lock().unwrap_or_else(|e| e.into_inner()).open.clone();
            match open(&s.opening) {
                Ok(_) if s.stopped() => break, // stopped while it opened: the connection goes unread
                Ok(feed) => {
                    next_id += 1;
                    s.current.store(next_id, Ordering::SeqCst);
                    s.buffer.lock().unwrap_or_else(|e| e.into_inner()).new_feed();
                    s.measure.lock().unwrap_or_else(|e| e.into_inner()).reset();
                    running = Some(next_id);
                    s.read_from(&*feed);
                    let (s2, id) = (s.clone(), next_id);
                    let _ = std::thread::Builder::new().name("mic-read".into()).spawn(move || pump(s2, id, feed, None));
                }
                Err(text) => {
                    if s.stopped() {
                        break;
                    }
                    s.wake(Wake::Ended(0, Some(text)));
                    running = Some(0);
                }
            }
            continue;
        }
        s.wait(Duration::from_secs(1));
    }
}

/// Takes audio out of the buffer and shapes it, for whichever output asks.
struct Filler {
    shared: Arc<Shared>,
    shaper: Shaper,
    /// Samples of the last chunk nobody took yet.
    left: Vec<i16>,
    /// When something last took any.
    taken: Option<Instant>,
}

impl Filler {
    fn new(shared: Arc<Shared>) -> Arc<Mutex<Filler>> {
        Arc::new(Mutex::new(Filler { shared, shaper: Shaper::default(), left: Vec::new(), taken: None }))
    }

    /// The next 10 ms.
    fn chunk(&mut self) -> Vec<i16> {
        let (raw, has_audio, quiet) = {
            let mut b = self.shared.buffer.lock().unwrap_or_else(|e| e.into_inner());
            let raw = b.pop(CHUNK);
            (raw, b.has_audio, b.quiet_limit())
        };
        let data = self.shaper.shape(&self.shared.controls, &raw, has_audio, quiet);
        self.shaper.mute(self.shared.controls.muted() || self.shared.stopped(), data)
    }

    fn fill(&mut self, out: &mut [i16]) {
        let mut done = 0;
        while done < out.len() {
            if self.left.is_empty() {
                self.left = self.chunk();
            }
            let n = self.left.len().min(out.len() - done);
            out[done..done + n].copy_from_slice(&self.left[..n]);
            self.left.drain(..n);
            done += n;
        }
        self.taken = Some(Instant::now());
    }

    /// Whether what was taken has ended in silence.
    fn faded(&self) -> bool {
        self.shaper.silent() && self.left.iter().all(|&s| s == 0)
    }
}

fn lock(filler: &Mutex<Filler>) -> std::sync::MutexGuard<'_, Filler> {
    filler.lock().unwrap_or_else(|e| e.into_inner())
}

/// Makes noise reduction for the filler and lets go of what it's done with, on the writer thread and with the filler free meanwhile. Gives
/// whether noise reduction is on.
fn tend(c: &Controls, filler: &Mutex<Filler>, make: &mut Option<MakeDenoiser>) -> bool {
    let done = lock(filler).shaper.take_done();
    drop(done);
    let on = c.noise_reduction();
    if on && !lock(filler).shaper.has_denoiser() {
        match make.as_mut().map(|make| make()) {
            Some(Ok(Some(made))) => lock(filler).shaper.set_denoiser(made),
            Some(Err(e)) => {
                log::error!("Couldn't start noise reduction: {e}");
                *make = None; // logged once; the audio carries on without it
            }
            _ => {}
        }
    }
    on
}

/// The longest a stopping microphone that asks for its sound gets to take the fade to silence: a cut in the middle of a word clicks. An app
/// takes some every few hundredths of a second, later on a busy computer.
const FADE_OUT: Duration = Duration::from_secs(1);

/// Nobody records from a microphone that took nothing for this long.
const TAKING: Duration = Duration::from_millis(200);

fn write_loop(s: &Shared, open_sink: &OpenSink, filler: &Arc<Mutex<Filler>>, mut make: Option<MakeDenoiser>) {
    // The output is reopened after a failure (a restarted sound server, a reader that went away)
    let mut failed = false;
    while !s.stopped() {
        let Some(problem) = write_once(s, open_sink, filler, &mut make, failed) else { break };
        if s.stopped() {
            break;
        }
        failed = true;
        (s.on_status)("err", &problem);
        let until = Instant::now() + s.retry;
        while !s.stopped() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(10).min(s.retry));
        }
    }
}

fn write_once(s: &Shared, open_sink: &OpenSink, filler: &Arc<Mutex<Filler>>, make: &mut Option<MakeDenoiser>, recovering: bool) -> Option<String> {
    let mut sink = match open_sink() {
        Ok(sink) => sink,
        Err(e) => {
            if !recovering {
                log::error!("Couldn't open the microphone output: {e}");
            }
            return Some(tr("Couldn't open the virtual microphone: {error}").field("error", &e));
        }
    };
    if recovering {
        (s.on_status)("ok", "");
    }
    let failure = match sink.device() {
        Some(device) => hand_to(s, &*device, filler, make),
        None => loop {
            // Asked before the chunk is made, so the last one written is the fade to silence
            let last = s.stopped();
            tend(&s.controls, filler, make);
            let data = lock(filler).chunk();
            match sink.write(&data) {
                Err(e) => break Some(e.to_string()),
                Ok(()) if last => break None,
                Ok(()) => {}
            }
        },
    };
    drop(sink);
    let mut filler = lock(filler);
    filler.left.clear();
    filler.shaper.drop_denoiser();
    failure.filter(|_| !s.stopped()).map(|e| {
        log::error!("Microphone output failed: {e}");
        tr("The virtual microphone stopped taking audio.")
    })
}

/// Lets a microphone that asks for its sound take it until the worker stops or the microphone is gone, which is said why.
fn hand_to(s: &Shared, device: &dyn MicDevice, filler: &Arc<Mutex<Filler>>, make: &mut Option<MakeDenoiser>) -> Option<String> {
    let f = filler.clone();
    tend(&s.controls, filler, make);
    device.fill_from(Some(Box::new(move |out| lock(&f).fill(out))));
    while !s.stopped() && device.alive() {
        let on = tend(&s.controls, filler, make);
        let wakes = s.wakes.lock().unwrap_or_else(|e| e.into_inner());
        if !s.stopped() && s.controls.noise_reduction() == on {
            drop(s.signal.wait_timeout(wakes, Duration::from_secs(1).min(s.retry)));
        }
    }
    let gone = !device.alive();
    let stopping = Instant::now();
    let fading = || {
        let filler = lock(filler);
        filler.taken.is_some_and(|at| stopping.saturating_duration_since(at) < TAKING) && !filler.faded()
    };
    while !gone && stopping.elapsed() < FADE_OUT && fading() {
        std::thread::sleep(Duration::from_millis(2));
    }
    device.fill_from(None);
    gone.then(|| "the sound server let go of it".into())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::jitter::TARGET_MS;
    use crate::shape::tests::{bytes, chunk};
    use std::collections::VecDeque;

    /// A phone connection that hands over what it has in 480-byte reads, then ends.
    pub struct Resp(VecDeque<u8>);

    impl AudioFeed for Resp {
        fn read(&mut self) -> Result<AudioPacket, FeedEnd> {
            if self.0.is_empty() {
                return Err(FeedEnd::Closed);
            }
            let n = self.0.len().min(480);
            Ok(AudioPacket { data: self.0.drain(..n).collect(), time_ns: 0, at: None })
        }
    }

    #[derive(Clone, Default)]
    pub struct Sink {
        pub data: Arc<Mutex<Vec<i16>>>,
        pub opened: Arc<AtomicBool>,
        pub closed: Arc<AtomicBool>,
    }

    struct SinkHandle(Sink, bool);

    impl MicSink for SinkHandle {
        fn write(&mut self, samples: &[i16]) -> std::io::Result<()> {
            if self.1 {
                return Err(std::io::Error::other("reader gone"));
            }
            self.0.data.lock().unwrap().extend_from_slice(samples);
            std::thread::sleep(Duration::from_millis(2));
            Ok(())
        }
    }

    impl Drop for SinkHandle {
        fn drop(&mut self) {
            self.0.closed.store(true, Ordering::SeqCst);
        }
    }

    pub fn sink_opener(sink: &Sink) -> OpenSink {
        let sink = sink.clone();
        Arc::new(move || {
            sink.opened.store(true, Ordering::SeqCst);
            Ok(Box::new(SinkHandle(sink.clone(), false)) as Box<dyn MicSink>)
        })
    }

    type Statuses = Arc<Mutex<Vec<(String, String)>>>;

    fn status(statuses: &Statuses) -> OnStatus {
        let st = statuses.clone();
        Arc::new(move |k, t| st.lock().unwrap().push((k.into(), t.into())))
    }

    fn worker(url: &str, open: Opener, sink: OpenSink) -> (AudioWorker, Statuses) {
        let statuses = Statuses::default();
        let w = AudioWorker::with(url, open, sink, status(&statuses), Duration::from_millis(50), Box::new(|| Ok(None)));
        (w, statuses)
    }

    /// Waits for as long as it takes. One that never comes is ended and named by nextest's limit for a hung test.
    pub fn until(cond: impl Fn() -> bool) {
        while !cond() {
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn contains(data: &[i16], v: i16, run: usize) -> bool {
        data.windows(run).any(|w| w.iter().all(|&x| x == v))
    }

    #[test]
    fn worker_plays_the_phone_audio_into_the_sink() {
        let pcm = bytes(&vec![16i16; 200 * 48]);
        let sink = Sink::default();
        let (mut w, statuses) = worker("https://phone/v1/audio", Arc::new(move |_| Ok(Box::new(Resp(pcm.clone().into())) as Box<dyn AudioFeed>)), sink_opener(&sink));
        w.start();
        until(|| contains(&sink.data.lock().unwrap(), 16, 8));
        w.stop();
        assert!(statuses.lock().unwrap().contains(&("ok".into(), "".into())));
        assert!(sink.closed.load(Ordering::SeqCst));
    }

    #[test]
    fn worker_reports_the_phones_reason_and_keeps_trying() {
        let calls = Arc::new(Mutex::new(0));
        let c2 = calls.clone();
        let (mut w, statuses) = worker("https://phone/v1/audio", Arc::new(move |_| {
            *c2.lock().unwrap() += 1;
            Err("Allow the microphone in Telescope on the phone".into())
        }), sink_opener(&Sink::default()));
        w.start();
        until(|| *calls.lock().unwrap() >= 2);
        w.stop();
        assert_eq!(statuses.lock().unwrap()[0], ("err".into(), "Allow the microphone in Telescope on the phone".into()));
    }

    #[test]
    fn worker_reports_an_output_that_wont_open() {
        let (mut w, statuses) = worker("https://p/v1/audio", Arc::new(|_| Ok(Box::new(Resp(VecDeque::new())) as Box<dyn AudioFeed>)),
                                       Arc::new(|| Err("no reader".into())));
        w.start();
        until(|| statuses.lock().unwrap().iter().any(|(k, t)| k == "err" && t.contains("no reader")));
        w.stop();
    }

    #[test]
    fn worker_reopens_an_output_that_stopped_taking_audio() {
        let (dying, good) = (Sink::default(), Sink::default());
        let opened = Arc::new(Mutex::new(0));
        let (d2, g2, o2) = (dying.clone(), good.clone(), opened.clone());
        let open_sink: OpenSink = Arc::new(move || {
            let mut n = o2.lock().unwrap();
            *n += 1;
            Ok(Box::new(if *n == 1 { SinkHandle(d2.clone(), true) } else { SinkHandle(g2.clone(), false) }) as Box<dyn MicSink>)
        });
        let pcm = bytes(&vec![16i16; 4000]);
        let (mut w, statuses) = worker("https://p/v1/audio", Arc::new(move |_| Ok(Box::new(Resp(pcm.clone().into())) as Box<dyn AudioFeed>)), open_sink);
        w.start();
        until(|| !good.data.lock().unwrap().is_empty());
        w.stop();
        assert!(dying.closed.load(Ordering::SeqCst));
        assert!(statuses.lock().unwrap().contains(&("err".into(), "The virtual microphone stopped taking audio.".into())));
    }

    /// A microphone an app records from: `take` is the app taking some sound.
    #[derive(Default)]
    struct Recorded {
        fill: Mutex<Option<telescope_core::audio::FillMic>>,
        gone: AtomicBool,
    }

    impl Recorded {
        fn take(&self, n: usize) -> Vec<i16> {
            let mut out = vec![0; n];
            if let Some(fill) = self.fill.lock().unwrap().as_mut() {
                fill(&mut out);
            }
            out
        }
    }

    impl MicDevice for Recorded {
        fn fill_from(&self, fill: Option<telescope_core::audio::FillMic>) {
            *self.fill.lock().unwrap() = fill;
        }
        fn alive(&self) -> bool {
            !self.gone.load(Ordering::SeqCst)
        }
    }

    #[test]
    fn a_microphone_that_asks_gets_as_much_as_it_wants_and_a_fade_at_the_end() {
        let device = Arc::new(Recorded::default());
        let (d, closed) = (device.clone(), Arc::<AtomicBool>::default());
        let (mut w, _) = worker("a", endless(1000, &closed), Arc::new(move || Ok(Box::new(Asking(d.clone())) as Box<dyn MicSink>)));
        w.start();
        let heard = Mutex::new(Vec::new());
        until(|| {
            let took = device.take(341); // not a whole number of chunks
            heard.lock().unwrap().extend_from_slice(&took);
            took.iter().all(|s| (900..1100).contains(s))
        });
        let stopping = std::thread::spawn(move || w.stop());
        let mut end = Vec::new();
        while !stopping.is_finished() {
            end.extend(device.take(341));
            std::thread::sleep(Duration::from_millis(3));
        }
        stopping.join().unwrap();
        let heard = heard.into_inner().unwrap();
        let (before, all) = (heard.len(), [heard, end].concat());
        if let Some(at) = all.windows(2).position(|w| (w[1] - w[0]).abs() >= 100) {
            panic!("a click at {at} of {}, stopped at {before}: {:?}", all.len(), &all[at.saturating_sub(3)..(at + 4).min(all.len())]);
        }
        assert!(device.fill.lock().unwrap().is_none());
    }

    #[test]
    fn a_microphone_the_sound_server_let_go_of_is_opened_again() {
        let devices: Arc<Mutex<Vec<Arc<Recorded>>>> = Arc::default();
        let (d, closed) = (devices.clone(), Arc::<AtomicBool>::default());
        let (mut w, statuses) = worker("a", endless(1000, &closed), Arc::new(move || {
            let device = Arc::new(Recorded::default());
            d.lock().unwrap().push(device.clone());
            Ok(Box::new(Asking(device)) as Box<dyn MicSink>)
        }));
        w.start();
        until(|| devices.lock().unwrap().len() == 1);
        devices.lock().unwrap()[0].gone.store(true, Ordering::SeqCst);
        until(|| devices.lock().unwrap().len() == 2);
        until(|| devices.lock().unwrap()[1].fill.lock().unwrap().is_some());
        w.stop();
        assert!(statuses.lock().unwrap().iter().any(|(k, _)| k == "err"));
    }

    #[test]
    fn noise_reduction_is_made_and_let_go_of_away_from_the_thread_an_app_waits_on() {
        type Where = Arc<Mutex<Vec<(&'static str, Option<String>)>>>;
        struct Halves(Where);
        impl crate::denoise::Denoise for Halves {
            fn process(&mut self, samples: &[f32]) -> Vec<f32> {
                samples.iter().map(|v| v / 2.0).collect()
            }
        }
        fn note(w: &Where, what: &'static str) {
            w.lock().unwrap().push((what, std::thread::current().name().map(str::to_string)));
        }
        impl Drop for Halves {
            fn drop(&mut self) {
                note(&self.0, "gone");
            }
        }
        let seen = Where::default();
        let (device, m, closed) = (Arc::new(Recorded::default()), seen.clone(), Arc::<AtomicBool>::default());
        let d = device.clone();
        let mut w = AudioWorker::with("a", endless(20, &closed), Arc::new(move || Ok(Box::new(Asking(d.clone())) as Box<dyn MicSink>)), Arc::new(|_, _| {}),
                                      Duration::from_millis(20), Box::new(move || {
            note(&m, "made");
            Ok(Some(Box::new(Halves(m.clone())) as Box<dyn crate::denoise::Denoise>))
        }));
        w.start();
        for (on, level) in [(false, 20), (true, 10), (false, 20)] {
            w.set_noise_reduction(on);
            until(|| device.take(480).iter().all(|&s| s == level));
        }
        until(|| { device.take(480); seen.lock().unwrap().len() == 2 });
        w.stop();
        assert_eq!(*seen.lock().unwrap(), [("made", Some("mic-write".to_string())), ("gone", Some("mic-write".to_string()))]);
    }

    struct Caught;

    static LOGGED: Mutex<Vec<String>> = Mutex::new(Vec::new());

    impl log::Log for Caught {
        fn enabled(&self, _: &log::Metadata) -> bool {
            true
        }
        fn log(&self, record: &log::Record) {
            LOGGED.lock().unwrap().push(record.args().to_string());
        }
        fn flush(&self) {}
    }

    #[test]
    fn noise_reduction_that_fails_to_start_is_logged_once_and_the_audio_carries_on() {
        let _ = log::set_logger(&Caught);
        log::set_max_level(log::LevelFilter::Error);
        let (sink, closed, tries) = (Sink::default(), Arc::<AtomicBool>::default(), Arc::new(AtomicU64::new(0)));
        let t = tries.clone();
        let mut w = AudioWorker::with("a", endless(1000, &closed), sink_opener(&sink), Arc::new(|_, _| {}), Duration::from_millis(20), Box::new(move || {
            t.fetch_add(1, Ordering::SeqCst);
            Err("it has no room".into())
        }));
        w.set_noise_reduction(true);
        w.start();
        until(|| sink.data.lock().unwrap().iter().filter(|&&s| s == 1000).count() > 4800);
        w.stop();
        assert_eq!(tries.load(Ordering::SeqCst), 1);
        assert_eq!(LOGGED.lock().unwrap().iter().filter(|l| l.contains("noise reduction: it has no room")).count(), 1);
    }

    #[test]
    fn meter_keeps_moving_while_nothing_reads_the_mic() {
        struct Stuck(Arc<AtomicBool>);
        impl MicSink for Stuck {
            fn write(&mut self, _s: &[i16]) -> std::io::Result<()> {
                // PipeWire suspended the mic and stopped reading the pipe
                let end = Instant::now() + Duration::from_secs(10);
                while !self.0.load(Ordering::SeqCst) && Instant::now() < end {
                    std::thread::sleep(Duration::from_millis(5));
                }
                Ok(())
            }
        }
        let resumed = Arc::new(AtomicBool::new(false));
        let r2 = resumed.clone();
        let pcm = bytes(&vec![16384i16; 48_000]);
        let (mut w, _) = worker("https://p/v1/audio", Arc::new(move |_| Ok(Box::new(Resp(pcm.clone().into())) as Box<dyn AudioFeed>)),
                               Arc::new(move || Ok(Box::new(Stuck(r2.clone())) as Box<dyn MicSink>)));
        w.start();
        let seen = Mutex::new(0f32);
        until(|| {
            let mut s = seen.lock().unwrap();
            *s = s.max(w.take_level().0); // each look resets the level
            *s > 0.4
        });
        resumed.store(true, Ordering::SeqCst);
        w.stop();
    }

    /// A phone connection that keeps sending one value until it's dropped.
    struct Endless(i16, Arc<AtomicBool>);

    impl AudioFeed for Endless {
        fn read(&mut self) -> Result<AudioPacket, FeedEnd> {
            std::thread::sleep(Duration::from_millis(5));
            Ok(AudioPacket { data: bytes(&vec![self.0; 240]), time_ns: 0, at: None })
        }
    }

    impl Drop for Endless {
        fn drop(&mut self) {
            self.1.store(true, Ordering::SeqCst);
        }
    }

    fn endless(v: i16, closed: &Arc<AtomicBool>) -> Opener {
        let closed = closed.clone();
        Arc::new(move |_| Ok(Box::new(Endless(v, closed.clone())) as Box<dyn AudioFeed>))
    }

    #[test]
    fn a_source_that_reconnected_doesnt_count_its_gap_as_late_audio() {
        /// 10 ms at a time on a clock of its own, with 150 ms before the 20th, which it may own up to as a new run.
        struct Gap(u32, bool, bool, Arc<AtomicU64>);
        impl AudioFeed for Gap {
            fn read(&mut self) -> Result<AudioPacket, FeedEnd> {
                std::thread::sleep(Duration::from_millis(1));
                self.0 += 1;
                self.3.fetch_add(if self.0 == 20 { 150 } else { 10 }, Ordering::SeqCst);
                self.2 = self.1 && self.0 == 20;
                Ok(AudioPacket { data: bytes(&vec![1; 480]), time_ns: 0, at: None })
            }

            fn restarted(&mut self) -> bool {
                std::mem::take(&mut self.2)
            }
        }
        let target = |says_so: bool| {
            let now_ms = Arc::new(AtomicU64::new(1000));
            let (fed, read) = (now_ms.clone(), now_ms.clone());
            let (mut w, _) = worker("lenslink://wifi/audio", Arc::new(move |_| {
                Ok(Box::new(Gap(0, says_so, false, fed.clone())) as Box<dyn AudioFeed>)
            }), sink_opener(&Sink::default()));
            let clock = Box::new(move || read.load(Ordering::SeqCst) as f64 / 1000.0);
            *w.shared.buffer.lock().unwrap() = JitterBuffer::new(TARGET_MS, clock, true);
            w.start();
            // Well past the gap on the feed's clock, which starts at 1 s
            until(|| now_ms.load(Ordering::SeqCst) > 1700);
            let target = w.shared.buffer.lock().unwrap().target_ms();
            w.stop();
            target
        };
        let (told, untold) = (target(true), target(false));
        assert!(told < 25 && untold > told + 80, "{told} and {untold} ms");
    }

    #[test]
    fn worker_hands_over_to_another_route_without_restarting() {
        let (wifi_closed, usb_closed) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
        let sink = Sink::default();
        let (mut w, _) = worker("https://192.168.1.5:8443/v1/audio", endless(100, &wifi_closed), sink_opener(&sink));
        w.start();
        until(|| contains(&sink.data.lock().unwrap(), 100, 8));
        w.hand_over("https://127.0.0.1:41000/v1/audio", endless(200, &usb_closed));
        until(|| wifi_closed.load(Ordering::SeqCst));
        until(|| contains(&sink.data.lock().unwrap(), 200, 8));
        w.stop();
        until(|| usb_closed.load(Ordering::SeqCst));
    }

    #[test]
    fn a_hand_over_overtaken_by_a_newer_route_is_dropped() {
        let (wifi_closed, stale_closed) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
        let sink = Sink::default();
        let (mut w, _) = worker("https://wifi/v1/audio", endless(100, &wifi_closed), sink_opener(&sink));
        w.start();
        until(|| contains(&sink.data.lock().unwrap(), 100, 8));
        // The route moved on to usb, whose connection never comes up, while an older hand-over was already on its way
        w.hand_over("https://usb/v1/audio", Arc::new(|_| Err("refused".into())));
        let first = AudioPacket { data: bytes(&chunk(300)), time_ns: 0, at: None };
        w.shared.wake(Wake::Ready(Box::new(Endless(300, stale_closed.clone())), first, "https://old/v1/audio".into()));
        until(|| stale_closed.load(Ordering::SeqCst));
        assert!(!wifi_closed.load(Ordering::SeqCst)); // the connection in use stayed
        assert!(!contains(&sink.data.lock().unwrap(), 300, 8));
        w.stop();
    }

    #[test]
    fn a_hand_over_that_cant_connect_keeps_the_old_route() {
        let closed = Arc::new(AtomicBool::new(false));
        let sink = Sink::default();
        let (mut w, statuses) = worker("https://wifi/v1/audio", endless(100, &closed), sink_opener(&sink));
        w.start();
        until(|| contains(&sink.data.lock().unwrap(), 100, 8));
        w.hand_over("https://usb/v1/audio", Arc::new(|_| Err("refused".into())));
        std::thread::sleep(Duration::from_millis(200));
        let before = sink.data.lock().unwrap().len();
        until(|| sink.data.lock().unwrap().len() > before + 2000); // still playing
        assert!(!statuses.lock().unwrap().iter().any(|(k, _)| k == "err"));
        w.stop();
    }

    /// A connection that stays open and silent until something stops it.
    #[derive(Clone, Default)]
    struct Silent {
        stopped: Arc<AtomicBool>,
        reading: Arc<AtomicBool>,
    }

    struct StopSilent(Arc<AtomicBool>);

    impl FeedStopper for StopSilent {
        fn stop(&self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }

    impl AudioFeed for Silent {
        fn read(&mut self) -> Result<AudioPacket, FeedEnd> {
            self.reading.store(true, Ordering::SeqCst);
            while !self.stopped.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(FeedEnd::Stopped)
        }

        fn stopper(&self) -> Option<Box<dyn FeedStopper>> {
            Some(Box::new(StopSilent(self.stopped.clone())))
        }
    }

    fn silent(feed: &Silent) -> Opener {
        let feed = feed.clone();
        Arc::new(move |_| Ok(Box::new(feed.clone()) as Box<dyn AudioFeed>))
    }

    #[test]
    fn stopping_ends_a_read_on_a_silent_connection() {
        let feed = Silent::default();
        let (mut w, _) = worker("browser:/audio", silent(&feed), sink_opener(&Sink::default()));
        w.start();
        until(|| feed.reading.load(Ordering::SeqCst));
        w.stop();
        until(|| feed.stopped.load(Ordering::SeqCst));
    }

    #[test]
    fn a_hand_over_ends_the_old_connections_silent_read() {
        let feed = Silent::default();
        let (mut w, _) = worker("https://wifi/v1/audio", silent(&feed), sink_opener(&Sink::default()));
        w.start();
        until(|| feed.reading.load(Ordering::SeqCst));
        w.hand_over("https://usb/v1/audio", endless(200, &Arc::new(AtomicBool::new(false))));
        until(|| feed.stopped.load(Ordering::SeqCst));
        w.stop();
    }

    #[test]
    fn handover_interrupts_a_stalled_read_instead_of_waiting_for_its_timeout() {
        /// The old route sends one chunk, then nothing, without closing, until the test is over.
        struct Stalls(bool, Arc<AtomicBool>, Arc<AtomicBool>);
        impl AudioFeed for Stalls {
            fn read(&mut self) -> Result<AudioPacket, FeedEnd> {
                if std::mem::replace(&mut self.0, false) {
                    return Ok(AudioPacket { data: bytes(&chunk(100)), time_ns: 0, at: None });
                }
                self.1.store(true, Ordering::SeqCst);
                until(|| self.2.load(Ordering::SeqCst));
                Err(FeedEnd::Closed)
            }
        }
        let (stalled, over) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
        let (st, ov) = (stalled.clone(), over.clone());
        let sink = Sink::default();
        let (mut w, _) = worker("https://phone/old", Arc::new(move |_| Ok(Box::new(Stalls(true, st.clone(), ov.clone())) as Box<dyn AudioFeed>)),
                               sink_opener(&sink));
        w.start();
        until(|| stalled.load(Ordering::SeqCst));
        w.hand_over("https://phone/new", endless(200, &Arc::new(AtomicBool::new(false))));
        until(|| contains(&sink.data.lock().unwrap(), 200, 8)); // while the old read still hangs
        over.store(true, Ordering::SeqCst);
        w.stop();
    }

    #[test]
    fn stopping_does_not_wait_for_a_connection_still_opening() {
        // A phone that can't be reached: the open only gives up at its timeout, then hands back a connection
        let (opening, feed) = (Arc::new(AtomicBool::new(false)), Silent::default());
        let (o2, f2) = (opening.clone(), feed.clone());
        let (give_up, timeout) = std::sync::mpsc::channel::<()>();
        let timeout = Mutex::new(timeout);
        let sink = Sink::default();
        let (mut w, _) = worker("https://phone/v1/audio", Arc::new(move |_| {
            o2.store(true, Ordering::SeqCst);
            let _ = timeout.lock().unwrap().recv(); // until `give_up` goes
            Ok(Box::new(f2.clone()) as Box<dyn AudioFeed>)
        }), sink_opener(&sink));
        w.start();
        // The write thread starts on its own schedule: the mic is only held once it has opened it
        until(|| opening.load(Ordering::SeqCst) && sink.opened.load(Ordering::SeqCst));
        w.stop(); // never returns if it waits for the open
        assert!(sink.closed.load(Ordering::SeqCst), "the virtual mic is let go of at once");
        // The connection the open gives back later is let go of without being read
        drop((give_up, w));
        until(|| Arc::strong_count(&feed.reading) == 1);
        assert!(!feed.reading.load(Ordering::SeqCst));
    }

    #[test]
    fn stopping_never_leaves_the_virtual_mic_held() {
        // Stopped before the write thread got going, mid-way, or after: opened means closed once stop returns
        for lag_ms in [0u64, 1, 5, 20] {
            let sink = Sink::default();
            let (mut w, _) = worker("https://phone/v1/audio", Arc::new(|_| Ok(Box::new(Silent::default()) as Box<dyn AudioFeed>)),
                                   sink_opener(&sink));
            w.start();
            std::thread::sleep(Duration::from_millis(lag_ms));
            w.stop();
            assert!(!sink.opened.load(Ordering::SeqCst) || sink.closed.load(Ordering::SeqCst), "held after a stop at {lag_ms} ms");
            std::thread::sleep(Duration::from_millis(50));
            assert!(!sink.opened.load(Ordering::SeqCst) || sink.closed.load(Ordering::SeqCst), "opened after a stop at {lag_ms} ms");
        }
    }
}
