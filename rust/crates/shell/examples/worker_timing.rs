//! Measure worker throughput and camera pacing with `cargo run --release --locked -p telescope-shell --example worker_timing -- [decode|pacing]`.

#[path = "../tests/worker_support/mod.rs"]
mod worker_support;

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use telescope_core::frame::{Frame, PixelFormat};
use telescope_core::media::{Codec, DecodeOptions, Decoded, Decoder, FeedEnd, FeedStopper, FramePipeline, Media, Packet, Scaler, VideoFeed};
use telescope_core::output::{Outputs, Slot, VideoOutput};
use telescope_core::stats::Hub;
use telescope_shell::worker::{Opened, Opener, StreamWorker, WorkerSetup};
use worker_support::*;

type Timeline = Arc<Mutex<Vec<(Instant, u64, f64)>>>;

struct CameraOutput {
    send_ms: u64,
    timeline: Timeline,
}

struct Camera {
    size: (u32, u32),
    send_ms: u64,
    timeline: Timeline,
}

impl VideoOutput for Camera {
    fn send(&mut self, frame: &Frame) -> Result<(), String> {
        let age_ms = telescope_core::time::monotonic_ns().saturating_sub(frame.time_ns) as f64 / 1e6;
        self.timeline.lock().unwrap().push((Instant::now(), frame.number, age_ms));
        if self.send_ms > 0 {
            std::thread::sleep(Duration::from_millis(self.send_ms));
        }
        Ok(())
    }

    fn size(&self) -> (u32, u32) {
        self.size
    }

    fn device(&self) -> String {
        "benchmark camera".into()
    }
}

impl Outputs for CameraOutput {
    fn slots(&self) -> Vec<Slot> {
        vec![Slot { slot: 0, name: "Benchmark".into(), device: "benchmark camera".into() }]
    }

    fn formats(&self) -> Vec<PixelFormat> {
        vec![PixelFormat::I420]
    }

    fn open(&self, _: u32, width: u32, height: u32, _: u32) -> Result<Box<dyn VideoOutput>, String> {
        Ok(Box::new(Camera { size: (width, height), send_ms: self.send_ms, timeline: self.timeline.clone() }))
    }
}

/// A feed that waits each gap (ms) in turn and hands over a packet stamped with the moment it came in, then waits to be stopped.
struct Stamped {
    gaps: VecDeque<u64>,
    stop: Arc<AtomicBool>,
}

impl VideoFeed for Stamped {
    fn read(&mut self) -> Result<Packet, FeedEnd> {
        loop {
            if self.stop.load(Ordering::SeqCst) {
                return Err(FeedEnd::Stopped);
            }
            match self.gaps.pop_front() {
                Some(gap) => {
                    std::thread::sleep(Duration::from_millis(gap));
                    return Ok(Packet { data: vec![1], time_ns: telescope_core::time::monotonic_ns() });
                }
                None => std::thread::sleep(Duration::from_millis(5)),
            }
        }
    }
    fn stopper(&self) -> Box<dyn FeedStopper> {
        Box::new(Stop(self.stop.clone()))
    }
}

/// What the decoders of a bench did: pictures and the time spent decoding them.
#[derive(Default)]
struct Busy {
    decodes: AtomicU64,
    busy_ns: AtomicU64,
}

/// A decoder that takes this many ms a picture; its pictures carry their packet's arrival time.
struct Timed(u64, Arc<Busy>);

impl Decoder for Timed {
    fn decode(&mut self, packet: &Packet) -> Decoded {
        let began = Instant::now();
        std::thread::sleep(Duration::from_millis(self.0));
        self.1.decodes.fetch_add(1, Ordering::Relaxed);
        self.1.busy_ns.fetch_add(began.elapsed().as_nanos() as u64, Ordering::Relaxed);
        let mut frame = grey(4, 2, 1);
        frame.time_ns = packet.time_ns;
        Decoded { newest: Some(frame), count: 1 }
    }
    fn hardware(&self) -> bool {
        false
    }
}

/// Decoding takes the first number of ms a picture, the frame steps the second.
struct TimedMedia(u64, u64, Arc<Busy>);

impl Media for TimedMedia {
    fn decoder(&self, _codec: Codec, _options: &DecodeOptions) -> Result<Box<dyn Decoder>, String> {
        Ok(Box::new(Timed(self.0, self.2.clone())))
    }
    fn scaler(&self) -> Box<dyn Scaler> {
        Box::new(Rgb)
    }
    fn pipeline(&self) -> Result<Box<dyn FramePipeline>, String> {
        Ok(Box::new(SlowStep(self.1)))
    }
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() { return 0.0; }
    sorted[((sorted.len() - 1) as f64 * p).round() as usize]
}

/// What a run of the camera loop put out, after a second of settling: new pictures a second, how long they were old when sent (median, 95th percentile), and the gaps
/// between new pictures (median, 95th percentile) in ms.
struct Out { fps: f64, age: (f64, f64), gap: (f64, f64) }

fn measure(timeline: &Timeline, from: Instant, to: Instant) -> Out {
    let timeline = timeline.lock().unwrap();
    let mut last = u64::MAX;
    let mut fresh: Vec<(Instant, f64)> = Vec::new();
    for (at, number, age) in timeline.iter() {
        if *number != last && *at >= from && *at < to {
            fresh.push((*at, *age));
        }
        last = *number;
    }
    let mut ages: Vec<f64> = fresh.iter().map(|f| f.1).collect();
    let mut gaps: Vec<f64> = fresh.windows(2).map(|w| w[1].0.duration_since(w[0].0).as_secs_f64() * 1000.0).collect();
    ages.sort_by(|a, b| a.total_cmp(b));
    gaps.sort_by(|a, b| a.total_cmp(b));
    Out { fps: fresh.len() as f64 / to.duration_since(from).as_secs_f64(), age: (percentile(&ages, 0.5), percentile(&ages, 0.95)), gap: (percentile(&gaps, 0.5), percentile(&gaps, 0.95)) }
}

/// Runs a stream of these gaps (ms) through a decoder and steps costing the given ms and a camera costing send_ms a send, for secs seconds, and reports.
fn run_bench(label: &str, own_decoder: bool, decode_ms: u64, steps_ms: u64, send_ms: u64, gaps: Vec<u64>, secs: u64) {
    let busy = Arc::new(Busy::default());
    let gaps = Mutex::new(Some(gaps));
    let b = busy.clone();
    let opener: Opener = Arc::new(move |_| {
        let feed = Stamped { gaps: gaps.lock().unwrap().take().unwrap_or_default().into(), stop: Arc::default() };
        Ok(Opened { codec: Codec::Mjpeg, feed: Box::new(feed), own_decoder: own_decoder.then(|| Box::new(Timed(decode_ms, b.clone())) as Box<dyn Decoder>), clock: None })
    });
    let timeline = Timeline::default();
    let outputs = Arc::new(CameraOutput { send_ms, timeline: timeline.clone() });
    let slot = telescope_media_free_slot(Duration::ZERO);
    let worker = StreamWorker::start(setup(opener), Arc::new(TimedMedia(decode_ms, steps_ms, busy.clone())), outputs, slot.clone(), Arc::new(|_| {})).unwrap();
    let reading = || {
        let arrived = Hub::shared().snapshot().sources.iter().find(|s| s.source_id == "p").unwrap().totals.received;
        let published = slot.latest().map_or(0, |(_, number)| number);
        (busy.decodes.load(Ordering::Relaxed), published, arrived)
    };
    std::thread::sleep(Duration::from_millis(1500));
    let from = Instant::now();
    let (d0, p0, a0) = reading();
    let busy0 = busy.busy_ns.load(Ordering::Relaxed);
    std::thread::sleep(Duration::from_secs(secs));
    let to = Instant::now();
    let wall = to.duration_since(from).as_secs_f64();
    let (decodes, published, arrived) = reading();
    let (decodes, published, arrived) = (decodes - d0, published - p0, arrived - a0);
    let unpublished = arrived.saturating_sub(published);
    let occupancy = (busy.busy_ns.load(Ordering::Relaxed) - busy0) as f64 / 1e9 / wall * 100.0;
    let out = measure(&timeline, from, to);
    worker.stop();
    println!("{label}: arrived {:.1}/s, decoded {:.1}/s, published {:.1}/s, arrived minus published {:.1}/s, total decoder busy {occupancy:.0}%, sent new {:.1}/s, age median {:.1} ms p95 {:.1} ms, gap median {:.1} ms p95 {:.1} ms",
             arrived as f64 / wall, decodes as f64 / wall, published as f64 / wall, unpublished as f64 / wall, out.fps, out.age.0, out.age.1, out.gap.0, out.gap.1);
}

fn timing_bench_heavy_decoders_and_frame_steps() {
    // Stage costs typical of 1080p and 4K MJPEG on a desktop (decode, frame steps), a saturating 200 fps source and a 30 fps one
    for (size, decode, steps) in [("1080p", 8, 6), ("4K", 35, 20), ("4K slow steps", 35, 40)] {
        for (own, how) in [(true, "one decoder"), (false, "pooled decoders")] {
            for (rate, gap) in [("200 fps", 5), ("30 fps", 33)] {
                run_bench(&format!("{size}, {how}, {rate}"), own, decode, steps, 0, vec![gap; 10_000 / gap as usize], 4);
            }
        }
    }
}

fn timing_bench_virtual_camera_pacing() {
    // 30 fps steadily, and 5 pictures 8 ms apart then 126 ms (30 fps in all), through cameras that take 1, 10, 20 and 30 ms a send
    for send in [1, 10, 20, 30] {
        run_bench(&format!("steady 30 fps, send {send} ms"), false, 0, 0, send, vec![33; 300], 6);
        let clumps: Vec<u64> = (0..300).map(|i| if i % 5 == 4 { 126 } else { 8 }).collect();
        run_bench(&format!("clumps of five, send {send} ms"), false, 0, 0, send, clumps, 6);
    }
}

fn main() {
    match std::env::args().nth(1).as_deref() {
        Some("decode") => timing_bench_heavy_decoders_and_frame_steps(),
        Some("pacing") => timing_bench_virtual_camera_pacing(),
        None => {
            timing_bench_heavy_decoders_and_frame_steps();
            timing_bench_virtual_camera_pacing();
        }
        Some(other) => panic!("unknown measurement {other:?}"),
    }
}
