// Local probe, not committed: drives the real cable link for one phone and prints what it does.
use std::time::{Duration, Instant};
use telescope_link::aoa::Accessories;

fn main() {
    let serial = std::env::var("TELESCOPE_AOA_SERIAL").expect("TELESCOPE_AOA_SERIAL");
    let secs: u64 = std::env::args().nth(1).and_then(|s| s.parse().ok()).unwrap_or(120);
    let aoa = Accessories::system();
    aoa.remember([serial.clone()]);
    let start = Instant::now();
    let mut last = String::new();
    while start.elapsed() < Duration::from_secs(secs) {
        aoa.reachable(&[]);
        let now = format!("linked={} plugged={} waiting={}", aoa.linked(&serial), aoa.plugged_in(&serial), aoa.waiting());
        if now != last {
            println!("[{:>5.1}s] {now}", start.elapsed().as_secs_f32());
            last = now;
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    aoa.shutdown(Instant::now() + Duration::from_secs(5));
}
