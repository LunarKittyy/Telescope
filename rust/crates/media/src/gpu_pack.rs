//! A plain stream's picture on its way to the virtual camera: the card lays the decoder's NV12 out as tight I420 in one pass, and the camera
//! writes it from the memory the card put it in. No copy of the picture is made in between. The preview draws from the card's own copy.

use super::*;
use telescope_core::frame::DecodedSurface;

/// Bit of the convert shader's mode: the target takes the whole NV12 picture as tight I420, a byte a pixel.
const PACK: u32 = 256;
/// Bit of the convert shader's mode: a plane out of a picture PACK made.
const UNPACK: u32 = 512;
/// How long after the preview last drew a picture the next ones still come with planes for it.
const PREVIEW_LASTS_NS: u64 = 500_000_000;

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
    texture: wgpu::Texture,
    /// The planes for the preview, made along with it while the preview is on screen.
    planes: Option<[wgpu::Texture; 3]>,
    /// How long the card took over it.
    pub(crate) waited_ns: u64,
}

impl Drop for Packed {
    fn drop(&mut self) {
        self.bytes.gpu.give_back(std::iter::once(self.texture.clone()).chain(self.planes.take().into_iter().flatten()));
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

    /// Draws the picture into target, from the card's copy.
    pub(crate) fn paint(&self, gpu: &Gpu, target: &wgpu::Texture) -> Result<(), String> {
        let (w, h) = self.bytes.size;
        self.bytes.gpu.previewed.store(monotonic_ns(), Ordering::Relaxed);
        if let Some(planes) = &self.planes {
            return gpu.paint_held(&Shown::Planes(planes.clone(), false), (w, h), target);
        }
        let planes = gpu.guarded("unpacking a picture", || gpu.scoped(|| {
            let planes = [(w, h), (chroma(w), chroma(h)), (chroma(w), chroma(h))].map(|(w, h)| gpu.texture(w, h, wgpu::TextureFormat::R8Unorm));
            let views = [self.texture.create_view(&Default::default()), gpu.blank.clone(), gpu.blank.clone()];
            let mut enc = gpu.device.create_command_encoder(&Default::default());
            for (plane, mode) in planes.iter().zip([Mode::ToY, Mode::ToU, Mode::ToV]) {
                gpu.convert_pass_encoded(&mut enc, &views, mode, plane, self.texture.width(), (w, h), false, UNPACK);
            }
            gpu.queue.submit([enc.finish()]);
            planes
        }))?;
        let shown = Shown::Planes(planes.clone(), false);
        let painted = gpu.paint_held(&shown, (w, h), target);
        gpu.give_back(planes);
        painted
    }
}

impl Gpu {
    /// Puts a readback buffer that is unmapped again away for the next picture.
    pub(super) fn keep_download(&self, buffer: wgpu::Buffer) {
        let mut kept = self.downloads.lock().unwrap_or_else(|e| e.into_inner());
        // Only what a few sizes of picture need stays; the newest is at the end
        if kept.len() == KEPT_DOWNLOADS {
            kept.remove(0);
        }
        kept.push(buffer);
    }

    /// The decoder's picture as I420 in memory the camera can write from, made and brought down in one submission.
    pub(crate) fn pack(self: &Arc<Self>, frame: &Frame, cancel: &dyn Fn() -> bool) -> Result<Packed, String> {
        self.guarded("packing a picture", || self.pack_unguarded(frame, cancel))
    }

    fn pack_unguarded(self: &Arc<Self>, frame: &Frame, cancel: &dyn Fn() -> bool) -> Result<Packed, String> {
        let source = frame.surface().ok_or("not a decoder's picture")?.clone();
        let surface = source.as_any().downcast_ref::<crate::vaapi_import::Surface>().ok_or("not a VA-API picture")?;
        let (w, h) = (frame.width, frame.height);
        // Rows of a multiple of 256 leave no gaps in the buffer
        let across = w.next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let down = (PixelFormat::I420.size(w, h) as u32).div_ceil(across);
        let size = across as u64 * down as u64;
        let planes = surface.import(&self.device, &self.import_capabilities).inspect_err(|why| surface.disable(why))?;
        let kept = {
            let mut kept = self.downloads.lock().unwrap_or_else(|e| e.into_inner());
            kept.iter().position(|b| b.size() == size).map(|i| kept.swap_remove(i))
        };
        let held = source.clone();
        let began = monotonic_ns();
        let previewed = began.saturating_sub(self.previewed.load(Ordering::Relaxed)) < PREVIEW_LASTS_NS;
        let (texture, i420, buffer, index) = self.scoped(|| -> Result<_, String> {
            let buffer = kept.unwrap_or_else(|| self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("download"),
                size,
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            }));
            // wgpu refuses one encoder that mixes its own commands with raw ones, so the two barriers get encoders of their own
            let mut acquire = self.device.create_command_encoder(&Default::default());
            crate::vaapi_import::Surface::ownership(&self.device, &mut acquire, &planes, true)?;
            let texture = self.texture(across, down, wgpu::TextureFormat::R8Unorm);
            let views = [planes[0].create_view(&Default::default()), planes[1].create_view(&Default::default()), self.blank.clone()];
            let mut enc = self.device.create_command_encoder(&Default::default());
            self.convert_pass_encoded(&mut enc, &views, Mode::ToY, &texture, across, (w, h), false, PACK | FROM_NV12 | surface.colour());
            let i420 = previewed.then(|| [(w, h), (chroma(w), chroma(h)), (chroma(w), chroma(h))].map(|(w, h)| self.texture(w, h, wgpu::TextureFormat::R8Unorm)));
            for (plane, mode) in i420.iter().flatten().zip([Mode::ToY, Mode::ToU, Mode::ToV]) {
                self.convert_pass_encoded(&mut enc, &views, mode, plane, 1, (w, h), false, FROM_NV12 | surface.colour());
            }
            enc.copy_texture_to_buffer(texture.as_image_copy(), wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(across), rows_per_image: None },
            }, texture.size());
            let mut release = self.device.create_command_encoder(&Default::default());
            crate::vaapi_import::Surface::ownership(&self.device, &mut release, &planes, false)?;
            let index = self.queue.submit([acquire.finish(), enc.finish(), release.finish()]);
            // Keep both the decoder's AVFrame and its imported images until the submission has finished
            self.queue.on_submitted_work_done(move || drop((held, planes)));
            Ok((texture, i420, buffer, index))
        })??;
        span("submit", began);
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
        Ok(Packed { bytes: Arc::new(Bytes { gpu: self.clone(), buffer: Some(buffer), size: (w, h), ram: OnceLock::new() }), texture, planes: i420, waited_ns })
    }
}
