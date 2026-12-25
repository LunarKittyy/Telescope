//! A plain stream's picture or a layout on its way to the virtual camera: the card lays it out as tight I420 in one pass, and the camera
//! writes it from the memory the card put it in. No copy of the picture is made in between. The preview draws from the card's own copy.

use super::*;
use telescope_core::frame::DecodedSurface;
use telescope_core::orientation::Orientation;

/// Bit of the convert shader's mode: the target takes the whole NV12 picture as tight I420, a byte a pixel.
const PACK: u32 = 256;
/// Bit of the convert shader's mode: a plane out of a picture PACK made.
const UNPACK: u32 = 512;
/// How long after the preview last drew a picture the next ones still come with planes for it.
const PREVIEW_LASTS_NS: u64 = 500_000_000;

/// The shader that lays a picture out in one go, with the convert shader's colour maths.
const LAY: &str = concat!(include_str!("shaders/encoding.wgsl"), include_str!("shaders/convert.wgsl"), include_str!("shaders/pack.wgsl"));

/// The pipeline that lays pictures out, built for the first one.
pub(super) struct Kit {
    layout: wgpu::BindGroupLayout,
    pipeline_layout: wgpu::PipelineLayout,
    module: wgpu::ShaderModule,
    /// One for each way a picture is turned and each encoding, made when first needed.
    pipelines: Mutex<HashMap<(Orientation, u32), wgpu::ComputePipeline>>,
    planes: wgpu::ComputePipeline,
    rgba: wgpu::ComputePipeline,
}

/// Where the card put a picture's bytes, mapped for as long as anyone holds this.
struct Bytes {
    gpu: Arc<Gpu>,
    /// Taken only when it's let go of.
    buffer: Option<wgpu::Buffer>,
    size: (u32, u32),
    /// A copy in ordinary memory, made for whoever asks for a frame of its own.
    ram: OnceLock<Frame>,
}

impl std::fmt::Debug for Bytes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PackedPicture").field("size", &self.size).finish()
    }
}

impl DecodedSurface for Bytes {
    fn ram(&self) -> &Frame {
        self.ram.get_or_init(|| {
            let mut out = Vec::new();
            let there = self.read(&mut |bytes| {
                out = spare_room(bytes.len());
                out.extend_from_slice(bytes);
            });
            if there { Frame::new(self.size.0, self.size.1, PixelFormat::I420, out) } else { Frame::dark(self.size.0, self.size.1, PixelFormat::I420) }
        })
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn landed(&self) -> Option<&Frame> {
        // Only a copy in memory: nothing waits for the card
        Some(self.ram())
    }

    fn read(&self, with: &mut dyn FnMut(&[u8])) -> bool {
        let Some(mapped) = self.buffer.as_ref().and_then(|b| b.slice(..).get_mapped_range().ok()) else { return false };
        with(&mapped[..PixelFormat::I420.size(self.size.0, self.size.1)]);
        true
    }
}

impl Drop for Bytes {
    fn drop(&mut self) {
        if let Some(buffer) = self.buffer.take() {
            buffer.unmap();
            self.gpu.keep_download(buffer);
        }
    }
}

/// A picture Gpu::pack made.
pub(crate) struct Packed {
    bytes: Arc<Bytes>,
    /// The card's copy of them, unless they were written straight to memory.
    texture: Option<wgpu::Texture>,
    /// The planes for the preview, made along with it while the preview is on screen.
    planes: OnceLock<[wgpu::Texture; 3]>,
    /// The window's small picture of it.
    small: Shrunk,
    /// How long the card took over it.
    pub(crate) waited_ns: u64,
}

impl Drop for Packed {
    fn drop(&mut self) {
        self.bytes.gpu.give_back(self.texture.take().into_iter().chain(self.planes.take().into_iter().flatten()));
    }
}

impl telescope_core::media::CardPicture for Packed {
    fn land(&self) -> Frame {
        self.bytes.ram().clone()
    }

    fn landed(&self) -> Option<Frame> {
        Some(self.land())
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn in_place(&self) -> Option<Arc<dyn DecodedSurface>> {
        Some(self.bytes.clone())
    }
}

impl Packed {
    pub(crate) fn paintable(&self, gpu: &Gpu) -> bool {
        self.bytes.gpu.serial == gpu.serial
    }

    pub(super) fn size(&self) -> (u32, u32) {
        self.bytes.size
    }

    /// The picture's planes on the card, taken out of its copy when they weren't made along with it. The next pictures come with them.
    pub(super) fn planes(&self) -> Result<[wgpu::Texture; 3], String> {
        let (gpu, (w, h)) = (&self.bytes.gpu, self.bytes.size);
        gpu.previewed.store(monotonic_ns(), Ordering::Relaxed);
        if let Some(planes) = self.planes.get() {
            return Ok(planes.clone());
        }
        let planes = gpu.guarded("unpacking a picture", || gpu.scoped(|| {
            let planes = [(w, h), (chroma(w), chroma(h)), (chroma(w), chroma(h))].map(|(w, h)| gpu.texture(w, h, wgpu::TextureFormat::R8Unorm));
            let Some(texture) = &self.texture else {
                // One written straight to memory goes up from there
                let (y, u, v) = self.bytes.ram().i420_planes().ok_or("no picture in memory")?;
                planes.iter().zip([y, u, v]).for_each(|(plane, bytes)| gpu.write_plane(plane, bytes, plane.width()));
                return Ok(planes);
            };
            let views = [texture.create_view(&Default::default()), gpu.blank.clone(), gpu.blank.clone()];
            let mut enc = gpu.device.create_command_encoder(&Default::default());
            for (plane, mode) in planes.iter().zip([Mode::ToY, Mode::ToU, Mode::ToV]) {
                gpu.convert_pass_encoded(&mut enc, &views, mode, plane, texture.width(), (w, h), false, UNPACK);
            }
            gpu.submit([enc.finish()]);
            Ok::<_, String>(planes)
        })?)?;
        // Two that asked at once made the same ones
        Ok(self.planes.get_or_init(|| planes).clone())
    }

    pub(super) fn small(&self) -> &Shrunk {
        &self.small
    }

    /// Draws the picture into target, from the card's copy.
    pub(crate) fn paint(&self, gpu: &Gpu, target: &wgpu::Texture) -> Result<(), String> {
        gpu.paint_held(&Shown::Planes(self.planes()?, false), self.bytes.size, target)
    }
}

impl Gpu {
    /// Puts a readback buffer that is unmapped again away for the next picture.
    pub(super) fn keep_download(&self, buffer: wgpu::Buffer) {
        if self.resting.load(Ordering::SeqCst) {
            return;
        }
        let mut kept = self.downloads.lock().unwrap_or_else(|e| e.into_inner());
        // Only what a few sizes of picture need stays; the newest is at the end
        if kept.len() == KEPT_DOWNLOADS {
            kept.remove(0);
        }
        kept.push(buffer);
    }

    fn pack_kit(&self) -> &Kit {
        self.pack_kit.get_or_init(|| {
            let stage = wgpu::ShaderStages::COMPUTE;
            let texture = |binding| wgpu::BindGroupLayoutEntry {
                binding, visibility: stage, count: None,
                ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false },
            };
            let buffer = |binding, ty| wgpu::BindGroupLayoutEntry { binding, visibility: stage, count: None, ty: wgpu::BindingType::Buffer { ty, has_dynamic_offset: false, min_binding_size: None } };
            let layout = self.device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some("pack"), entries: &[
                texture(0), texture(1), texture(2),
                wgpu::BindGroupLayoutEntry { binding: 3, visibility: stage, ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering), count: None },
                buffer(4, wgpu::BufferBindingType::Uniform), buffer(5, wgpu::BufferBindingType::Storage { read_only: false }),
            ] });
            let module = self.device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("pack"), source: wgpu::ShaderSource::Wgsl(LAY.into()) });
            let pipeline_layout = self.device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some("pack"), bind_group_layouts: &[Some(&layout)], immediate_size: 0 });
            let make = |label, entry| self.device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(label), layout: Some(&pipeline_layout), module: &module, entry_point: Some(entry), compilation_options: Default::default(), cache: None,
            });
            let (planes, rgba) = (make("pack planes", "pack_planes_main"), make("pack rgba", "pack_rgba_main"));
            Kit { layout, pipeline_layout, planes, rgba, module, pipelines: Mutex::default() }
        })
    }

    /// Whether this card can write a picture of this size straight into memory the camera reads.
    pub(crate) fn lays_out(&self, (w, h): (u32, u32)) -> bool {
        !self.pack_refused.load(Ordering::Relaxed) && self.device.features().contains(wgpu::Features::MAPPABLE_PRIMARY_BUFFERS)
            && w.is_multiple_of(8) && h.is_multiple_of(2)
            && PixelFormat::I420.size(w, h) as u64 <= self.device.limits().max_storage_buffer_binding_size
    }

    /// The pass that lays the decoder's picture out in `buffer`, w x h once it's read `way`.
    fn lay_out(&self, enc: &mut wgpu::CommandEncoder, views: &[wgpu::TextureView; 3], buffer: &wgpu::Buffer, (w, h): (u32, u32), way: Orientation, colour: u32) {
        let kit = self.pack_kit();
        let pipeline = kit.pipelines.lock().unwrap_or_else(|e| e.into_inner()).entry((way, colour)).or_insert_with(|| self.device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("pack"), layout: Some(&kit.pipeline_layout), module: &kit.module, entry_point: Some("pack_main"),
            compilation_options: wgpu::PipelineCompilationOptions { constants: &[("way", way.bits() as f64), ("colour", colour as f64)], ..Default::default() }, cache: None,
        })).clone();
        let mut settings: [u32; 12] = [colour, 0, w, h, 0, 0, 0, 0, 0, 0, 0, 0];
        let encoding = crate::yuv::Encoding { matrix: if colour & 16 != 0 { 1 } else { 5 }, full_range: colour & 32 != 0 };
        settings[4..].copy_from_slice(&crate::yuv::card_terms(encoding).map(|t| t as u32));
        let uniform = self.uniform(bytemuck::cast_slice(&settings));
        let bind = self.device.create_bind_group(&wgpu::BindGroupDescriptor { label: Some("pack"), layout: &kit.layout, entries: &[
            wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&views[0]) },
            wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&views[1]) },
            wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&views[2]) },
            wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::Sampler(&self.linear) },
            wgpu::BindGroupEntry { binding: 4, resource: uniform.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 5, resource: buffer.as_entire_binding() },
        ] });
        let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor { label: Some("pack"), timestamp_writes: None });
        pass.set_pipeline(&pipeline);
        pass.set_bind_group(0, &bind, &[]);
        pass.dispatch_workgroups(w.div_ceil(64), h.div_ceil(8), 1);
    }

    /// Dispatches `pipeline` (`pack_planes_main` or `pack_rgba_main`) writing tight I420 directly into `buffer`.
    fn lay_out_with(&self, enc: &mut wgpu::CommandEncoder, pipeline: &wgpu::ComputePipeline, views: &[wgpu::TextureView; 3], buffer: &wgpu::Buffer, (w, h): (u32, u32)) {
        let kit = self.pack_kit();
        let settings: [u32; 12] = [0, 0, w, h, 0, 0, 0, 0, 0, 0, 0, 0];
        let uniform = self.uniform(bytemuck::cast_slice(&settings));
        let bind = self.device.create_bind_group(&wgpu::BindGroupDescriptor { label: Some("pack"), layout: &kit.layout, entries: &[
            wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&views[0]) },
            wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&views[1]) },
            wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&views[2]) },
            wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::Sampler(&self.linear) },
            wgpu::BindGroupEntry { binding: 4, resource: uniform.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 5, resource: buffer.as_entire_binding() },
        ] });
        let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor { label: Some("pack"), timestamp_writes: None });
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &bind, &[]);
        pass.dispatch_workgroups(w.div_ceil(64), h.div_ceil(8), 1);
    }

    /// The decoder's picture as I420 in memory the camera can write from, made and brought down in one submission.
    pub(crate) fn pack(self: &Arc<Self>, frame: &Frame, wish: &Arc<Wish>, cancel: &dyn Fn() -> bool) -> Result<Packed, String> {
        let direct = self.lays_out((frame.width, frame.height));
        let taken_in = std::cell::Cell::new(false);
        let packed = self.guarded("packing a picture", || self.pack_unguarded(frame, wish, cancel, &taken_in));
        // A picture the card couldn't take in at all says nothing about the pass
        if let (true, true, false, Err(why)) = (direct, taken_in.get(), cancel(), &packed) {
            if !self.pack_refused.swap(true, Ordering::Relaxed) {
                log::warn!("The graphics card can't lay pictures out for the camera in one pass ({why}); the older way takes over");
            }
        }
        packed
    }

    fn pack_unguarded(self: &Arc<Self>, frame: &Frame, wish: &Arc<Wish>, cancel: &dyn Fn() -> bool, taken_in: &std::cell::Cell<bool>) -> Result<Packed, String> {
        let (source, way) = unturned(frame.surface().ok_or("not a decoder's picture")?);
        let source = source.clone();
        let surface = source.as_any().downcast_ref::<crate::vaapi_import::Surface>().ok_or("not a VA-API picture")?;
        let (w, h) = (frame.width, frame.height);
        let read = FROM_NV12 | surface.colour() | way.bits() << TURNED_SHIFT;
        // Rows of a multiple of 256 leave no gaps in the buffer
        let across = w.next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let down = (PixelFormat::I420.size(w, h) as u32).div_ceil(across);
        let direct = self.lays_out((w, h));
        let size = if direct { PixelFormat::I420.size(w, h) as u64 } else { across as u64 * down as u64 };
        let usage = if direct { wgpu::BufferUsages::STORAGE } else { wgpu::BufferUsages::COPY_DST } | wgpu::BufferUsages::MAP_READ;
        let planes = surface.import(&self.device, &self.import_capabilities).inspect_err(|why| surface.disable(why))?;
        taken_in.set(true);
        let held = source.clone();
        let began = monotonic_ns();
        let previewed = began.saturating_sub(self.previewed.load(Ordering::Relaxed)) < PREVIEW_LASTS_NS;
        let (texture, i420, small, buffer, index) = self.scoped(|| -> Result<_, String> {
            let buffer = self.landing(size, usage);
            // wgpu refuses one encoder that mixes its own commands with raw ones, so the two barriers get encoders of their own
            let mut acquire = self.device.create_command_encoder(&Default::default());
            crate::vaapi_import::Surface::ownership(&self.device, &mut acquire, &planes, true)?;
            let views = [planes[0].create_view(&Default::default()), planes[1].create_view(&Default::default()), self.blank.clone()];
            let mut enc = self.device.create_command_encoder(&Default::default());
            let texture = if direct {
                self.lay_out(&mut enc, &views, &buffer, (w, h), way, surface.colour());
                None
            } else {
                let texture = self.texture(across, down, wgpu::TextureFormat::R8Unorm);
                self.convert_pass_encoded(&mut enc, &views, Mode::ToY, &texture, across, (w, h), false, PACK | read);
                Some(texture)
            };
            let small = self.small(wish);
            // Only samples the planes would hold unchanged are read straight from the decoder's picture
            let straight = read == FROM_NV12;
            let i420 = (previewed || small.is_some() && !straight).then(|| [(w, h), (chroma(w), chroma(h)), (chroma(w), chroma(h))].map(|(w, h)| self.texture(w, h, wgpu::TextureFormat::R8Unorm)));
            for (plane, mode) in i420.iter().flatten().zip([Mode::ToY, Mode::ToU, Mode::ToV]) {
                self.convert_pass_encoded(&mut enc, &views, mode, plane, 1, (w, h), false, read);
            }
            if let Some(small) = &small {
                match &i420 {
                    Some(planes) => self.paint_into(&mut enc, &Shown::Planes(planes.clone(), false), (w, h), &small.texture),
                    None => self.convert_pass(&mut enc, &views, Mode::Nv12, &small.texture, taps_for((w, h), &small.texture), (w, h)),
                }
            }
            if let Some(texture) = &texture {
                copy_down(&mut enc, texture, &buffer);
            }
            let mut release = self.device.create_command_encoder(&Default::default());
            crate::vaapi_import::Surface::ownership(&self.device, &mut release, &planes, false)?;
            let index = self.submit([acquire.finish(), enc.finish(), release.finish()]);
            // Keep both the decoder's AVFrame and its imported images until the submission has finished
            self.queue.on_submitted_work_done(move || drop((held, planes)));
            Ok((texture, i420, small, buffer, index))
        })??;
        span("submit", began);
        self.map_packed(buffer, index, (w, h), texture, (i420, Shrunk { wish: wish.clone(), picture: small }), cancel)
    }

    /// Sends a picture off with a copy the camera can write from, None for one that isn't I420.
    pub(crate) fn pack_held(self: &Arc<Self>, held: &mut Held, wish: &Arc<Wish>, cancel: &dyn Fn() -> bool) -> Result<Option<Arc<dyn telescope_core::media::CardPicture>>, String> {
        if held.format != PixelFormat::I420 {
            return Ok(None);
        }
        self.guarded("packing a picture for the camera", || {
            held.usable()?;
            let size = held.size();
            let direct = self.lays_out(size);
            let began = monotonic_ns();
            let (planes, texture, buffer) = self.scoped(|| {
                self.draw_small(held, wish);
                if direct {
                    let kit = self.pack_kit();
                    let buffer = self.landing(PixelFormat::I420.size(size.0, size.1) as u64, wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::MAP_READ);
                    if let Some(planes) = held.planes.clone() {
                        let views = planes.each_ref().map(|t| t.create_view(&Default::default()));
                        self.lay_out_with(&mut held.enc, &kit.planes, &views, &buffer, size);
                        (Some(planes), None, buffer)
                    } else {
                        let rgba = self.ensure_rgba(held);
                        let views = [rgba.create_view(&Default::default()), self.blank.clone(), self.blank.clone()];
                        self.lay_out_with(&mut held.enc, &kit.rgba, &views, &buffer, size);
                        (None, None, buffer)
                    }
                } else {
                    let planes = held.planes.clone().unwrap_or_else(|| {
                        let rgba = self.ensure_rgba(held);
                        self.planes_of(&mut held.enc, &rgba)
                    });
                    let (texture, buffer) = self.packing(size);
                    let views = planes.each_ref().map(|t| t.create_view(&Default::default()));
                    self.convert_pass_encoded(&mut held.enc, &views, Mode::ToY, &texture, texture.width(), size, false, PACK);
                    copy_down(&mut held.enc, &texture, &buffer);
                    (Some(planes), Some(texture), buffer)
                }
            })?;
            let index = self.send(held)?;
            span("submit", began);
            let packed = self.map_packed(buffer, index, size, texture, (planes, std::mem::take(&mut held.small)), cancel)?;
            // The planes are the packed picture's from here on
            held.planes = None;
            held.waited_ns += packed.waited_ns;
            Ok(Some(Arc::new(packed) as Arc<dyn telescope_core::media::CardPicture>))
        })
    }

    /// What a picture of this size is packed into on the card, and the memory it comes down to.
    fn packing(&self, (w, h): (u32, u32)) -> (wgpu::Texture, wgpu::Buffer) {
        // Rows of a multiple of 256 leave no gaps in the buffer
        let across = w.next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let down = (PixelFormat::I420.size(w, h) as u32).div_ceil(across);
        let buffer = self.landing(across as u64 * down as u64, wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ);
        (self.texture(across, down, wgpu::TextureFormat::R8Unorm), buffer)
    }

    /// Memory a picture comes down to, one put away earlier when its size and use fit.
    fn landing(&self, size: u64, usage: wgpu::BufferUsages) -> wgpu::Buffer {
        let kept = {
            let mut kept = self.downloads.lock().unwrap_or_else(|e| e.into_inner());
            kept.iter().position(|b| b.size() == size && b.usage() == usage).map(|i| kept.swap_remove(i))
        };
        kept.unwrap_or_else(|| self.device.create_buffer(&wgpu::BufferDescriptor { label: Some("download"), size, usage, mapped_at_creation: false }))
    }

    /// Waits for a packed picture and lays its bytes open.
    fn map_packed(self: &Arc<Self>, buffer: wgpu::Buffer, index: wgpu::SubmissionIndex, size: (u32, u32), texture: Option<wgpu::Texture>, (planes, small): (Option<[wgpu::Texture; 3]>, Shrunk), cancel: &dyn Fn() -> bool) -> Result<Packed, String> {
        let began = monotonic_ns();
        let (tx, rx) = std::sync::mpsc::channel();
        buffer.slice(..).map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        self.wait_for(index, cancel)?;
        self.card_ok()?;
        rx.recv().map_err(|e| e.to_string())?.map_err(|e| e.to_string())?;
        span("gpu_wait", began);
        transfers::landed();
        let waited_ns = monotonic_ns().saturating_sub(began);
        Ok(Packed { bytes: Arc::new(Bytes { gpu: self.clone(), buffer: Some(buffer), size, ram: OnceLock::new() }), texture, planes: planes.map_or_else(OnceLock::new, OnceLock::from), small, waited_ns })
    }
}

/// The texture's bytes into the buffer, its rows following each other without gaps.
fn copy_down(enc: &mut wgpu::CommandEncoder, texture: &wgpu::Texture, buffer: &wgpu::Buffer) {
    enc.copy_texture_to_buffer(texture.as_image_copy(), wgpu::TexelCopyBufferInfo {
        buffer,
        layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(texture.width()), rows_per_image: None },
    }, texture.size());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pack_held_compute_matches_land_byte_for_byte() {
        let Some(gpu) = Gpu::shared() else { return eprintln!("no graphics card; skipped") };
        if gpu.is_software() || !gpu.lays_out((64, 36)) {
            return eprintln!("no direct compute pack support; skipped");
        }
        let (w, h) = (64u32, 36u32);
        let data: Vec<u8> = (0..PixelFormat::I420.size(w, h)).map(|i| ((i * 29 + 13) % 240) as u8).collect();
        let frame = Frame::new(w, h, PixelFormat::I420, data);
        // Path 1: held has I420 planes (pack_planes_main)
        let mut h1 = gpu.lift(&frame).unwrap();
        let mut h1_ref = gpu.lift(&frame).unwrap();
        let packed_planes = gpu.pack_held(&mut h1, &Arc::default(), &|| false).unwrap().unwrap();
        gpu.put_down(h1);
        let landed_planes = gpu.land(&mut h1_ref).unwrap();
        gpu.put_down(h1_ref);
        assert_eq!(packed_planes.land().data, landed_planes.data, "pack_planes_main differs from land()");
        // Path 2: held has RGBA texture after a shader (pack_rgba_main)
        let mut h2 = gpu.lift(&frame).unwrap();
        let mut h2_ref = gpu.lift(&frame).unwrap();
        let _ = gpu.ensure_rgba(&mut h2);
        let _ = gpu.ensure_rgba(&mut h2_ref);
        if let Some(p) = h2.planes.take() { gpu.give_back(p); }
        if let Some(p) = h2_ref.planes.take() { gpu.give_back(p); }
        let packed_rgba = gpu.pack_held(&mut h2, &Arc::default(), &|| false).unwrap().unwrap();
        gpu.put_down(h2);
        let landed_rgba = gpu.land(&mut h2_ref).unwrap();
        gpu.put_down(h2_ref);
        assert_eq!(packed_rgba.land().data, landed_rgba.data, "pack_rgba_main differs from land()");
    }

    /// A measurement: PACK_QUARTERS (0 to 3), PACK_COLOUR (0, 16, 32), PACK_ROUNDS; prints what one 1080p picture takes laid out in one go and the way before it.
    /// cargo test -p telescope-media --lib -- --ignored --nocapture laying_a_picture_out
    #[test]
    #[ignore = "a measurement"]
    fn laying_a_picture_out() {
        let env = |name: &str, or: &str| std::env::var(name).unwrap_or_else(|_| or.into());
        let gpu = Gpu::shared().expect("a card");
        let (w, h) = (1920u32, 1080u32);
        let colour: u32 = env("PACK_COLOUR", "0").parse().unwrap();
        let rounds: usize = env("PACK_ROUNDS", "300").parse().unwrap();
        let way = Orientation::turned(env("PACK_QUARTERS", "0").parse().unwrap());
        println!("card {:?}, one go {}", gpu.adapter_name, gpu.lays_out((w, h)));
        let plane = |w: u32, h: u32, format, bytes: u32| {
            let t = gpu.device.create_texture(&wgpu::TextureDescriptor { label: None, size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 }, mip_level_count: 1, sample_count: 1,
                dimension: wgpu::TextureDimension::D2, format, usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST, view_formats: &[] });
            gpu.write_plane(&t, &(0..w * h * bytes).map(|i| (i * 7 + i / 911) as u8).collect::<Vec<_>>(), w * bytes);
            t
        };
        let planes = [plane(w, h, wgpu::TextureFormat::R8Unorm, 1), plane(w / 2, h / 2, wgpu::TextureFormat::Rg8Unorm, 2)];
        let views = [planes[0].create_view(&Default::default()), planes[1].create_view(&Default::default()), gpu.blank.clone()];
        let size = PixelFormat::I420.size(w, h) as u64;
        for direct in [true, false] {
            let (across, down) = (2048, (size as u32).div_ceil(2048));
            let usage = if direct { wgpu::BufferUsages::STORAGE } else { wgpu::BufferUsages::COPY_DST } | wgpu::BufferUsages::MAP_READ;
            let buffer = gpu.device.create_buffer(&wgpu::BufferDescriptor { label: None, size: if direct { size } else { across as u64 * down as u64 }, usage, mapped_at_creation: false });
            let mut camera = vec![0u8; size as usize];
            let (mut card, mut read) = (Vec::new(), Vec::new());
            for _ in 0..rounds {
                let mut enc = gpu.device.create_command_encoder(&Default::default());
                if direct {
                    gpu.lay_out(&mut enc, &views, &buffer, way.size((w, h)), way, colour);
                } else {
                    let texture = gpu.texture(across, down, wgpu::TextureFormat::R8Unorm);
                    gpu.convert_pass_encoded(&mut enc, &views, Mode::ToY, &texture, across, (w, h), false, PACK | FROM_NV12 | colour);
                    enc.copy_texture_to_buffer(texture.as_image_copy(), wgpu::TexelCopyBufferInfo { buffer: &buffer, layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(across), rows_per_image: None } }, texture.size());
                    gpu.give_back([texture]);
                }
                let began = monotonic_ns();
                let index = gpu.submit([enc.finish()]);
                buffer.slice(..).map_async(wgpu::MapMode::Read, |r| r.unwrap());
                gpu.wait_for(index, &|| false).unwrap();
                card.push(monotonic_ns() - began);
                let began = monotonic_ns();
                camera.copy_from_slice(&buffer.slice(..).get_mapped_range().unwrap()[..size as usize]);
                read.push(monotonic_ns() - began);
                buffer.unmap();
            }
            for (name, times) in [("card and wait", &mut card), ("read by the camera", &mut read)] {
                times.sort_unstable();
                println!("{} {name}: p50 {:.3} ms, p99 {:.3} ms", if direct { "one go " } else { "as #1109" }, times[times.len() / 2] as f64 / 1e6, times[times.len() * 99 / 100] as f64 / 1e6);
            }
        }
    }
}
