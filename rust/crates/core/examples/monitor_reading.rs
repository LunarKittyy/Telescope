//! From `rust/`, run `cargo run --release -p telescope-core --example monitor_reading`. Add `-- --graphics` for GPU readings without process names.

use std::time::Instant;
use telescope_core::monitor::{likely_cause, Monitor};

fn main() {
    let mut monitor = Monitor::new();
    monitor.read();
    std::thread::sleep(std::time::Duration::from_millis(1000));
    let began = Instant::now();
    let reading = monitor.read();
    println!("Reading took {:?}", began.elapsed());
    if std::env::args().skip(1).any(|arg| arg == "--graphics") {
        let shares: Vec<_> = reading.gpu_busiest.iter().map(|process| process.percent).collect();
        println!("GPU total: {:?}, this process: {:?}, busiest shares: {shares:?}", reading.gpu_percent, reading.own_gpu_percent);
        let began = Instant::now();
        for _ in 0..50 {
            std::hint::black_box(monitor.read());
        }
        println!("{:?} per monitor reading", began.elapsed() / 50);
    } else {
        println!("{reading:#?}");
        println!("{:?}", likely_cause(&reading));
    }
}
