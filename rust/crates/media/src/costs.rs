//! What pictures cost on the card, for the effects' cost table: with the `costs` feature every pass is timed, without it nothing here does anything.

#[cfg(not(feature = "costs"))]
mod off {
    pub(crate) struct Timed;

    impl Timed {
        pub(crate) fn writes(&self) -> wgpu::RenderPassTimestampWrites<'_> {
            unreachable!("only made with the costs feature")
        }
    }

    pub(crate) fn features(_: &wgpu::Adapter) -> wgpu::Features {
        wgpu::Features::empty()
    }

    pub(crate) fn on_device(_: &wgpu::Device, _: &wgpu::Queue) {}

    pub(crate) fn pass(_: &wgpu::Texture) -> Option<Timed> {
        None
    }
}

#[cfg(not(feature = "costs"))]
pub(crate) use off::*;
#[cfg(feature = "costs")]
pub(crate) use on::*;
#[cfg(feature = "costs")]
pub use on::{processor_ns, take, Cost};

#[cfg(feature = "costs")]
mod on {
    use std::sync::Mutex;

    /// Most passes counted between two takes.
    const MOST: u32 = 2048;

    /// Processor time of the whole program so far, threads that have ended included; 0 where there's no such clock.
    pub fn processor_ns() -> u64 {
        #[cfg(unix)]
        {
            let mut t = libc::timespec { tv_sec: 0, tv_nsec: 0 };
            // SAFETY: t is a timespec for the call to fill in
            unsafe { libc::clock_gettime(libc::CLOCK_PROCESS_CPUTIME_ID, &mut t) };
            t.tv_sec as u64 * 1_000_000_000 + t.tv_nsec as u64
        }
        #[cfg(not(unix))]
        0
    }

    struct Meter {
        device: wgpu::Device,
        queue: wgpu::Queue,
        queries: Option<wgpu::QuerySet>,
        passes: u32,
        pixels: u64,
    }

    static METER: Mutex<Option<Meter>> = Mutex::new(None);

    pub(crate) struct Timed {
        queries: wgpu::QuerySet,
        first: u32,
    }

    impl Timed {
        pub(crate) fn writes(&self) -> wgpu::RenderPassTimestampWrites<'_> {
            wgpu::RenderPassTimestampWrites { query_set: &self.queries, beginning_of_pass_write_index: Some(self.first), end_of_pass_write_index: Some(self.first + 1) }
        }
    }

    pub(crate) fn features(adapter: &wgpu::Adapter) -> wgpu::Features {
        adapter.features() & wgpu::Features::TIMESTAMP_QUERY
    }

    pub(crate) fn on_device(device: &wgpu::Device, queue: &wgpu::Queue) {
        let queries = device.features().contains(wgpu::Features::TIMESTAMP_QUERY).then(|| device.create_query_set(&wgpu::QuerySetDescriptor { label: None, ty: wgpu::QueryType::Timestamp, count: MOST * 2 }));
        *METER.lock().unwrap() = Some(Meter { device: device.clone(), queue: queue.clone(), queries, passes: 0, pixels: 0 });
    }

    pub(crate) fn pass(target: &wgpu::Texture) -> Option<Timed> {
        let mut meter = METER.lock().unwrap();
        let m = meter.as_mut()?;
        let first = m.passes * 2;
        m.passes += 1;
        m.pixels += target.width() as u64 * target.height() as u64;
        m.queries.clone().filter(|_| m.passes <= MOST).map(|queries| Timed { queries, first })
    }

    /// What was drawn on the card since the last take.
    #[derive(Clone, Copy, Debug, Default)]
    pub struct Cost {
        pub passes: u32,
        pub pixels: u64,
        /// How long the card was drawing, None on one that can't tell the time.
        pub card_ns: Option<u64>,
        /// Card memory held now.
        pub held: u64,
    }

    /// Counts and times what was submitted since the last take, waiting for the card to finish it.
    pub fn take() -> Cost {
        let mut meter = METER.lock().unwrap();
        let Some(m) = meter.as_mut() else { return Cost::default() };
        let (passes, pixels) = (std::mem::take(&mut m.passes), std::mem::take(&mut m.pixels));
        let held = m.device.generate_allocator_report().map_or(0, |r| r.total_allocated_bytes);
        let card_ns = m.queries.as_ref().filter(|_| passes > 0 && passes <= MOST).map(|queries| {
            let size = passes as u64 * 16;
            let buffer = |usage| m.device.create_buffer(&wgpu::BufferDescriptor { label: None, size, usage, mapped_at_creation: false });
            let resolved = buffer(wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC);
            let read = buffer(wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ);
            let mut enc = m.device.create_command_encoder(&Default::default());
            enc.resolve_query_set(queries, 0..passes * 2, &resolved, 0);
            enc.copy_buffer_to_buffer(&resolved, 0, &read, 0, Some(size));
            m.queue.submit([enc.finish()]);
            read.slice(..).map_async(wgpu::MapMode::Read, |r| r.expect("the card's times"));
            m.device.poll(wgpu::PollType::wait_indefinitely()).expect("the card finishes");
            let bytes = read.slice(..).get_mapped_range().expect("the card's times");
            let mut spans: Vec<(u64, u64)> = bytes.as_chunks::<16>().0.iter().map(|b| (u64::from_le_bytes(b[..8].try_into().unwrap()), u64::from_le_bytes(b[8..].try_into().unwrap()))).collect();
            spans.sort_unstable();
            // Passes the card ran side by side count once
            let (mut busy, mut until) = (0, 0);
            for (from, to) in spans {
                busy += to.saturating_sub(from.max(until));
                until = until.max(to);
            }
            (busy as f64 * m.queue.get_timestamp_period() as f64) as u64
        });
        Cost { passes, pixels, card_ns, held }
    }
}
