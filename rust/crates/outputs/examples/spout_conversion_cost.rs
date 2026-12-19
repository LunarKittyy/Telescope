//! On Windows, from `rust/`, run `cargo run --release -p telescope-outputs --example spout_conversion_cost`.

#[cfg(windows)]
fn main() {
    use std::hint::black_box;
    use std::time::{Duration, Instant};
    use telescope_outputs::convert::bgra_to_i420;
    use telescope_outputs::spout_shared::poll::Deadline;
    use telescope_outputs::spout_shared::win::{open_shared_texture, sender_info, Info, sender::TextureSender};

    let (width, height) = (1920, 1080);
    let name = format!("Telescope conversion timing {}", std::process::id());
    let mut sender = TextureSender::new(&name, width, height).unwrap();
    let pixels = (0..width as usize * height as usize * 4).map(|i| (i * 31 % 251) as u8).collect::<Vec<_>>();
    sender.send(&pixels).unwrap();
    let Info::Found(info) = sender_info(&name) else { panic!("the timing sender was not listed") };
    let (gpu, texture) = open_shared_texture(info.share_handle).unwrap();
    let staging = gpu.staging(&texture, 4).unwrap();
    let converter = gpu.converter(&texture).unwrap();
    for on_card in [false, true] {
        let mut total = Duration::ZERO;
        for index in 0..110 {
            let start = Instant::now();
            let deadline = Deadline::within(Duration::from_secs(1));
            if on_card {
                gpu.copy_to_converter(&converter, &texture).unwrap();
                black_box(gpu.convert(&converter, &deadline).unwrap());
            } else {
                gpu.copy(&staging, &texture);
                let bgra = gpu.read(&staging, &deadline).unwrap();
                black_box(bgra_to_i420(&bgra, width, height));
            }
            if index >= 10 {
                total += start.elapsed();
            }
        }
        let device = if on_card { "Graphics card" } else { "CPU" };
        println!("{device} on {}: {:.2} ms per frame", gpu.adapter, total.as_secs_f64() * 10.0);
    }
    drop(sender);
}

#[cfg(not(windows))]
fn main() {
    eprintln!("Spout texture conversion timing requires Windows.");
}
