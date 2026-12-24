//! `telescope-rs camera-check CLIP.h264 --device /dev/videoN [--seconds 40] [--clip-fps 60] [--turn 90]`: says whether this computer holds a
//! stream. The clip comes in at its own rate as from a phone, goes through the app's real stream worker into the virtual camera, and a
//! second thread reads that camera like any app would. It counts pictures that differ, so a picture sent twice isn't taken for two.

use std::io::Read;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use telescope_core::frame::FrameStage;
use telescope_core::host::View;
use telescope_core::media::{Codec, FeedEnd, FeedStopper, Packet, StagedStep, VideoFeed};
use telescope_core::services::Services;
use telescope_shell::worker::{Opened, StreamWorker, WorkerEvent, WorkerSetup};

/// Left out of the count: the camera opens and the decoder settles.
const WARM_UP: Duration = Duration::from_secs(5);

/// The clip as whole pictures, over and over, each on its own moment.
struct ClipFeed {
    units: Arc<Vec<Vec<u8>>>,
    next: usize,
    start: Option<Instant>,
    fps: f64,
    stopped: Arc<AtomicBool>,
}

struct Stop(Arc<AtomicBool>);

impl FeedStopper for Stop {
    fn stop(&self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

impl VideoFeed for ClipFeed {
    fn read(&mut self) -> Result<Packet, FeedEnd> {
        let start = *self.start.get_or_insert_with(Instant::now);
        let due = start + Duration::from_secs_f64(self.next as f64 / self.fps);
        std::thread::sleep(due.saturating_duration_since(Instant::now()));
        if self.stopped.load(Ordering::SeqCst) {
            return Err(FeedEnd::Stopped);
        }
        let data = self.units[self.next % self.units.len()].clone();
        self.next += 1;
        Ok(Packet { data, time_ns: telescope_core::time::monotonic_ns() })
    }

    fn stopper(&self) -> Box<dyn FeedStopper> {
        Box::new(Stop(self.stopped.clone()))
    }
}

/// An Annex B clip split where each picture's delimiter is (00 00 01 09).
fn pictures(clip: &[u8]) -> Vec<Vec<u8>> {
    let mut starts: Vec<usize> = clip.windows(4).enumerate().filter(|(_, w)| *w == [0, 0, 1, 9]).map(|(i, _)| if i > 0 && clip[i - 1] == 0 { i - 1 } else { i }).collect();
    starts.push(clip.len());
    starts.windows(2).map(|w| clip[w[0]..w[1]].to_vec()).collect()
}

/// A few thousand bytes from all over the picture, which tells two pictures of a moving clip apart.
fn print_of(picture: &[u8]) -> u64 {
    picture.iter().step_by(997).fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ *b as u64).wrapping_mul(0x100_0000_01b3))
}

/// Reads the camera until told to stop: when each new picture was there.
fn read_camera(device: String, size: usize, stop: Arc<AtomicBool>) -> std::io::Result<Vec<Instant>> {
    let mut camera = std::fs::File::open(&device)?;
    let (mut picture, mut last, mut seen) = (vec![0u8; size], 0, Vec::new());
    while !stop.load(Ordering::SeqCst) {
        let n = camera.read(&mut picture)?;
        let print = print_of(&picture[..n]);
        if n > 0 && print != last {
            seen.push(Instant::now());
            last = print;
        }
    }
    Ok(seen)
}

/// Seconds of processor time this program has used.
fn processor() -> f64 {
    // SAFETY: getrusage fills the zeroed struct it is given
    let usage = unsafe {
        let mut usage: libc::rusage = std::mem::zeroed();
        libc::getrusage(libc::RUSAGE_SELF, &mut usage);
        usage
    };
    let seconds = |t: libc::timeval| t.tv_sec as f64 + t.tv_usec as f64 / 1e6;
    seconds(usage.ru_utime) + seconds(usage.ru_stime)
}

/// What the camera's reader got, in milliseconds and pictures a second.
#[derive(Debug, PartialEq)]
struct Held {
    fps: f64,
    gap_p50: f64,
    gap_p99: f64,
    gap_max: f64,
    /// Gaps of more than one and a half pictures, which can be seen.
    late: usize,
}

fn held(seen: &[Instant], seconds: f64, fps: f64) -> Option<Held> {
    let mut gaps: Vec<f64> = seen.windows(2).map(|w| (w[1] - w[0]).as_secs_f64() * 1000.0).collect();
    if gaps.is_empty() {
        return None;
    }
    let late = gaps.iter().filter(|g| **g > 1500.0 / fps).count();
    gaps.sort_by(f64::total_cmp);
    let at = |share: f64| gaps[((gaps.len() - 1) as f64 * share) as usize];
    Some(Held { fps: seen.len() as f64 / seconds, gap_p50: at(0.5), gap_p99: at(0.99), gap_max: at(1.0), late })
}

/// Holds: nearly every picture came through, and no more than one in a hundred was visibly late.
fn verdict(h: &Held, fps: f64, seconds: f64) -> bool {
    h.fps >= fps * 0.98 && h.late as f64 <= fps * seconds * 0.01
}

pub fn run(words: &[String], device: Option<String>, seconds: u64, services: &Services) -> Result<(), String> {
    let usage = "Usage: telescope-rs camera-check CLIP.h264 --device /dev/videoN [--seconds 40] [--clip-fps 60] [--turn 90]";
    let option = |name: &str| words.iter().position(|w| w == name).and_then(|i| words.get(i + 1)).and_then(|v| v.parse::<i32>().ok());
    let clip = words.first().filter(|w| !w.starts_with("--")).ok_or(usage)?;
    let device = device.ok_or(usage)?;
    let fps = option("--clip-fps").unwrap_or(60).clamp(1, 240) as f64;
    let units = Arc::new(pictures(&std::fs::read(clip).map_err(|e| format!("{clip}: {e}"))?));
    if units.len() < 2 {
        return Err(format!("{clip} has no H.264 pictures with delimiters"));
    }
    let view = View { rotation: option("--turn"), ..View::default() };
    let steps = telescope_core::view_step::steps(&view).into_iter().map(|step| StagedStep { owner: "view".into(), stage: FrameStage::View, step }).collect();
    let opener = {
        let units = units.clone();
        Arc::new(move |_: &telescope_core::media::OpenStop| {
            let feed: Box<dyn VideoFeed> = Box::new(ClipFeed { units: units.clone(), next: 0, start: None, fps, stopped: Arc::default() });
            Ok(Opened::from((Codec::H264, feed)))
        })
    };
    let setup = WorkerSetup { label: "check".into(), url: "clip".into(), opener, width: None, height: None, fps: fps as u32, canvas: (None, None), slot: 0,
        source_id: "camera-check".into(), hardware_decode: true, hardware_default: false, plugin_source: true, waiting_text: None, vision: None, steps, gate: None, idle: None };
    let opened: Arc<Mutex<Option<(u32, u32)>>> = Arc::default();
    let events = {
        let opened = opened.clone();
        Arc::new(move |event: WorkerEvent| match event {
            WorkerEvent::VcamOpened(w, h) => *opened.lock().unwrap() = Some((w, h)),
            WorkerEvent::CameraFailed(why) => eprintln!("The virtual camera failed: {why}"),
            _ => {}
        })
    };
    // The decoder opens on the card that is known by then, and in the app the window has opened it
    crate::pick_graphics_card();
    println!("Graphics card: {}", telescope_media::gpu::Gpu::shared().map_or("none that can be used".into(), |gpu| gpu.adapter_name.clone()));
    let slot = services.media.stream_frames().ok_or("no frames in this build")?.new_slot();
    let worker = StreamWorker::start(setup, services.media.clone(), services.outputs.clone(), slot, events)?;
    let until = Instant::now() + Duration::from_secs(20);
    let (w, h) = loop {
        if let Some(size) = *opened.lock().unwrap() {
            break size;
        }
        if Instant::now() > until {
            worker.stop();
            return Err("The virtual camera never opened".into());
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    let stop = Arc::new(AtomicBool::new(false));
    let reader = {
        let (device, stop) = (device.clone(), stop.clone());
        std::thread::spawn(move || read_camera(device, telescope_core::PixelFormat::I420.size(w, h), stop))
    };
    println!("{w} x {h} at {fps} fps into {device} for {seconds} s, please wait");
    std::thread::sleep(WARM_UP);
    let (began, used) = (Instant::now(), processor());
    std::thread::sleep(Duration::from_secs(seconds));
    let (took, used) = (began.elapsed().as_secs_f64(), processor() - used);
    let ended = Instant::now();
    let status = services.media.decoding_status();
    stop.store(true, Ordering::SeqCst);
    let seen = reader.join().map_err(|_| "the reader failed")?.map_err(|e| format!("{device} couldn't be read: {e}"))?;
    worker.stop();
    let counted: Vec<Instant> = seen.into_iter().filter(|t| *t >= began && *t <= ended).collect();
    println!("Decoding: {}", if status.backends.is_empty() { "on the processor".into() } else { status.backends.join(", ") });
    let path = status.decoded_pictures.unwrap_or_else(|| "are in memory from the start".into());
    println!("Decoded pictures {path}{}", if path == "stay on the card" { "" } else { " (NOT the quick way)" });
    println!("Colours: {}", status.stream_colours.unwrap_or_default());
    println!("{}", telescope_core::perf::stage_line().unwrap_or_default());
    println!("Processor: {:.0}% of one core, the reader included", used / took * 100.0);
    let Some(h) = held(&counted, took, fps) else { return Err("No picture came out of the camera".into()) };
    println!("The app reading the camera got {:.1} different pictures a second, {:.1} ms apart (p99 {:.1}, longest {:.1}), {} visibly late", h.fps, h.gap_p50, h.gap_p99, h.gap_max, h.late);
    println!("{}", if verdict(&h, fps, took) { "RESULT: it holds" } else { "RESULT: it does NOT hold" });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_clip_is_split_into_its_pictures() {
        let clip = [&[0, 0, 0, 1, 9, 16, 0, 0, 1, 0x65, 1][..], &[0, 0, 0, 1, 9, 48, 0, 0, 1, 0x41, 2][..]].concat();
        let made = pictures(&clip);
        assert_eq!(made.len(), 2);
        assert_eq!(made.concat(), clip);
    }

    #[test]
    fn only_a_steady_full_rate_counts_as_holding() {
        let start = Instant::now();
        let every = |ms: f64, n: usize| (0..n).map(|i| start + Duration::from_secs_f64(i as f64 * ms / 1000.0)).collect::<Vec<_>>();
        let steady = held(&every(1000.0 / 60.0, 600), 10.0, 60.0).unwrap();
        assert!(verdict(&steady, 60.0, 10.0), "{steady:?}");
        let half = held(&every(1000.0 / 30.0, 300), 10.0, 60.0).unwrap();
        assert!(!verdict(&half, 60.0, 10.0), "{half:?}");
        // Every picture comes, but in pairs: the rate is right and it still stutters
        let pairs: Vec<_> = (0..600).map(|i| start + Duration::from_secs_f64((i / 2) as f64 / 30.0 + (i % 2) as f64 * 0.001)).collect();
        assert!(!verdict(&held(&pairs, 10.0, 60.0).unwrap(), 60.0, 10.0));
        assert_eq!(held(&[], 10.0, 60.0), None);
    }
}
