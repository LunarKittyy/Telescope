//! Everything sent to the card goes through here, to leave a window alone that is setting itself up on it.
use super::*;

impl Gpu {
    /// The only way work is sent to the card.
    #[allow(clippy::disallowed_methods)]
    pub(super) fn submit<I: IntoIterator<Item = wgpu::CommandBuffer>>(&self, work: I) -> wgpu::SubmissionIndex {
        telescope_core::busy::sending_to_card(|| self.queue.submit(work))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    /// Asks what wgpu does before it sets a window up: it waits for all work, then gives up when more came in meanwhile.
    #[test]
    fn nothing_is_sent_while_a_window_sets_itself_up() {
        let Some(gpu) = Gpu::shared() else { return eprintln!("no graphics card here") };
        let size = 4 << 20;
        let buffer = |usage| gpu.device.create_buffer(&wgpu::BufferDescriptor { label: None, size, usage, mapped_at_creation: false });
        let (from, to) = (buffer(wgpu::BufferUsages::COPY_SRC), buffer(wgpu::BufferUsages::COPY_DST));
        let (stop, sent) = (AtomicBool::new(false), AtomicU64::new(0));
        let (mut tries, mut done) = (0, 0);
        std::thread::scope(|s| {
            for _ in 0..2 {
                s.spawn(|| while !stop.load(Ordering::Relaxed) {
                    let mut enc = gpu.device.create_command_encoder(&Default::default());
                    enc.copy_buffer_to_buffer(&from, 0, &to, 0, size);
                    let index = gpu.submit([enc.finish()]);
                    sent.fetch_add(1, Ordering::Relaxed);
                    let _ = gpu.wait_for(index, &|| false);
                });
            }
            let until = Instant::now() + Duration::from_secs(10);
            while tries < 100 && Instant::now() < until {
                let before = sent.load(Ordering::Relaxed);
                telescope_core::busy::alone_on_card(&mut || done += matches!(gpu.device.poll(wgpu::PollType::wait_indefinitely()), Ok(wgpu::PollStatus::QueueEmpty)) as u32);
                tries += 1;
                while sent.load(Ordering::Relaxed) == before && Instant::now() < until {
                    std::thread::yield_now();
                }
            }
            stop.store(true, Ordering::Relaxed);
        });
        assert!(tries > 0 && done == tries, "{done} of {tries}");
    }
}
