//! How long 3D stereo packing and headset JPEG encoding take per frame.
//!
//! Run with:
//! `cargo bench -p telescope-effects --bench stereo_speed`

use std::sync::Arc;
use std::time::Instant;
use telescope_core::frame::{Frame, PixelFormat};
use telescope_effects::cpu::Rgb;
use telescope_effects::stereo::{self, render, Look, Tune};
use telescope_effects::stereo_headset::encode;
use telescope_effects::stereo_match::Lut;

fn eye(seed: u8, format: PixelFormat) -> Frame {
    let (w, h) = (1920u32, 1080u32);
    let data: Vec<u8> = (0..format.size(w, h))
        .map(|i| (i as u32).wrapping_mul(2654435761).wrapping_add(seed as u32).to_le_bytes()[2])
        .collect();
    Frame::new(w, h, format, data)
}

fn lut() -> Arc<Lut> {
    Arc::new(Lut(std::array::from_fn(|c| {
        std::array::from_fn(|i| ((i as f32 / 255.0).powf(0.9 + c as f32 * 0.05) * 255.0) as u8)
    })))
}

fn time_pack(name: &str, look: Look, tune: &Tune, format: PixelFormat) {
    let (l, r) = (eye(1, format), eye(2, format));
    let like = l.clone();
    for _ in 0..5 {
        render(&l, &r, look, (1920, 1080), tune, &like).unwrap();
    }
    let mut times: Vec<f64> = (0..60)
        .map(|_| {
            let t = Instant::now();
            let out = render(&l, &r, look, (1920, 1080), tune, &like).unwrap();
            std::hint::black_box(&out);
            t.elapsed().as_secs_f64() * 1000.0
        })
        .collect();
    times.sort_by(|a, b| a.total_cmp(b));
    println!("{name:<34} {format:?}: p50 {:.2} ms, p90 {:.2} ms, max {:.2} ms", times[30], times[54], times[59]);
}

fn time_headset() {
    let soft_eye = |seed: u8| {
        let data: Vec<u8> = (0..1920 * 1080 * 4)
            .map(|i| {
                let (c, x, y) = ((i % 4) as f32, ((i / 4) % 1920) as f32, ((i / 4) / 1920) as f32);
                let noise = ((i as u32).wrapping_mul(2654435761) >> 28) as f32 - 8.0;
                let v = 128.0 + 70.0 * ((x + seed as f32 * 11.0) / 37.0 + c).sin() * (y / 53.0).cos() + noise;
                if c == 3.0 { 255 } else { v.clamp(0.0, 255.0) as u8 }
            })
            .collect();
        Frame::new(1920, 1080, PixelFormat::Rgba, data)
    };
    let (l, r) = (soft_eye(1), soft_eye(2));
    let (left, right) = (Rgb::from_frame(&l).unwrap(), Rgb::from_frame(&r).unwrap());
    let tune = Tune { depth: 1.0, height: 0.5, size: 92.3, tilt_left: -0.8, tilt_right: 1.2, lut: None };
    for (name, tune) in [("plain", Tune::default()), ("fine tune", tune)] {
        for (label, size) in [("3840x1080", (3840, 1080)), ("1920x1080", (1920, 1080))] {
            let mut pack = Vec::new();
            let mut encoded = Vec::new();
            let mut bytes = 0;
            for round in 0..25 {
                let t = Instant::now();
                let packed = stereo::side_by_side(&left, &right, size.0, size.1, &tune);
                let packing = t.elapsed().as_secs_f64() * 1000.0;
                let t = Instant::now();
                let jpeg = encode(&packed, 85).unwrap();
                let encoding = t.elapsed().as_secs_f64() * 1000.0;
                if round >= 5 {
                    pack.push(packing);
                    encoded.push(encoding);
                    bytes = jpeg.len();
                }
            }
            pack.sort_by(|a, b| a.total_cmp(b));
            encoded.sort_by(|a, b| a.total_cmp(b));
            println!("headset {name:<10} {label}: pack p50 {:.1} ms, encode p50 {:.1} ms (p90 {:.1}), {} KB", pack[10], encoded[10], encoded[18], bytes / 1024);
        }
    }
}

fn main() {
    let plain = Tune::default();
    let everything = Tune { depth: 1.0, height: 0.5, size: 92.3, tilt_left: -0.8, tilt_right: 1.2, lut: Some(lut()) };
    let sized = Tune { size: 92.3, lut: Some(lut()), ..Tune::default() };
    for format in [PixelFormat::I420, PixelFormat::Rgba] {
        time_pack("side by side, plain", Look::SideBySide, &plain, format);
        time_pack("side by side, size + lut", Look::SideBySide, &sized, format);
        time_pack("side by side, everything", Look::SideBySide, &everything, format);
        time_pack("red/cyan, everything", Look::RedCyan, &everything, format);
    }
    time_headset();
}
