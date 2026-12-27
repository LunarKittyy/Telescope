//! A window that opens looks for graphics cards while the streams use theirs.

use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::{Duration, Instant};

/// Opens a card the way the window and the pipeline do, with names on what it makes as in a debug build.
fn open() -> Option<(wgpu::Device, wgpu::Queue)> {
    let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
    desc.backends = wgpu::Backends::VULKAN;
    desc.flags = wgpu::InstanceFlags::DEBUG;
    let instance = wgpu::Instance::new(desc);
    let adapter = pollster::block_on(instance.enumerate_adapters(wgpu::Backends::VULKAN)).into_iter().next()?;
    pollster::block_on(adapter.request_device(&Default::default())).ok()
}

/// The Vulkan loader crashed when a stream named something while another thread looked for cards, opened one or closed one.
#[test]
fn a_stream_goes_on_while_a_card_is_opened_and_closed() {
    let Some((device, _queue)) = open() else { return eprintln!("no graphics card; skipped") };
    let ended = AtomicBool::new(false);
    let start = Instant::now();
    std::thread::scope(|threads| {
        threads.spawn(|| while !ended.load(Relaxed) {
            drop(device.create_buffer(&wgpu::BufferDescriptor { label: Some("frame"), size: 64, usage: wgpu::BufferUsages::COPY_DST, mapped_at_creation: false }));
            let _ = device.poll(wgpu::PollType::Poll);
        });
        while start.elapsed() < Duration::from_secs(1) {
            drop(open());
        }
        ended.store(true, Relaxed);
    });
}
