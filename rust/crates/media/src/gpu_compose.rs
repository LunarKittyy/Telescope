//! Several pictures laid out in one on the card (shaders/compose.wgsl), from the pictures the streams already have there: the same bytes as the
//! processor's compositor makes, except that rounded corners and fades may round by one.

use super::*;
use telescope_core::compose::{chroma_area, chroma_crop, halvings, linear_taps, Area, Backdrop, Drawing, Mix, Scene, Tile};
use telescope_core::media::PipelineFrame;
#[cfg(all(target_os = "linux", ffmpeg))]
use telescope_core::orientation::Orientation;

const COMPOSE: &str = concat!(include_str!("shaders/encoding.wgsl"), include_str!("shaders/compose.wgsl"));
/// The halvings a tile's own draw can do (compose.wgsl `sample`); more get passes of their own.
const HALVED_IN_PLACE: u32 = 2;
/// A row of numbers for the shader has this many bytes a column.
const LINE_BYTES: usize = 8;

/// compose.wgsl's Tile.
type Settings = [u32; 36];

pub(super) struct Kit {
    layout: wgpu::BindGroupLayout,
    tile: wgpu::RenderPipeline,
    halve: wgpu::RenderPipeline,
    mix: wgpu::RenderPipeline,
    blank_lines: wgpu::TextureView,
}

/// What stays on the card from one finished picture to the next, for one stream.
#[derive(Default)]
pub(crate) struct Composed {
    /// The taps of the last picture and what they were made of: a layout that stands still has the same ones.
    lines: Option<(Vec<Vec<[u16; 4]>>, wgpu::Texture)>,
    /// Backdrops as planes, by the bytes they came from.
    backdrops: Vec<(Arc<Vec<u8>>, [wgpu::Texture; 3])>,
    /// Pictures that came from memory, by stream and frame number, so a slower stream's goes up once.
    uploaded: HashMap<String, (u64, [wgpu::Texture; 3])>,
}

/// Where one plane of a stream is on the card.
#[derive(Clone)]
struct Plane {
    texture: wgpu::Texture,
    /// The chroma that goes with it, for a decoder's picture in another encoding.
    chroma: Option<wgpu::Texture>,
    /// compose.wgsl plane.y: which channel, or which encoding and plane.
    drawn: u32,
    /// yuv.rs card_terms of that encoding.
    terms: [i32; 8],
    /// The last sample of the decoder's plane and how it is turned (compose.wgsl turned).
    turned: [u32; 4],
}

impl Plane {
    fn of(texture: wgpu::Texture, drawn: u32) -> Plane {
        Plane { texture, chroma: None, drawn, terms: [0; 8], turned: [0; 4] }
    }

    /// The planes of a decoder's NV12 picture of this size, in this encoding (vaapi_import.rs Surface::colour) and read this way.
    #[cfg(all(target_os = "linux", ffmpeg))]
    fn decoded([luma, chroma]: &[wgpu::Texture; 2], size: (u32, u32), colour: u32, way: Orientation) -> [Plane; 3] {
        let turned = |p: usize| {
            let (w, h) = plane_size(p, size);
            [w - 1, h - 1, way.bits(), 0]
        };
        if colour == 0 {
            let of = |p, texture: &wgpu::Texture, drawn| Plane { turned: turned(p), ..Plane::of(texture.clone(), drawn) };
            return [of(0, luma, 0), of(1, chroma, 0), of(2, chroma, 2)];
        }
        let terms = crate::yuv::card_terms(crate::yuv::Encoding { matrix: if colour & 16 != 0 { 1 } else { 5 }, full_range: colour & 32 != 0 });
        std::array::from_fn(|p| Plane { texture: luma.clone(), chroma: Some(chroma.clone()), drawn: colour | (p as u32) << 8, terms, turned: turned(p) })
    }

    /// How it is encoded and turned, as compose.wgsl's Tile has it.
    fn read_into(&self, settings: &mut Settings) {
        settings[24..32].copy_from_slice(&self.terms.map(|t| t as u32));
        settings[32..].copy_from_slice(&self.turned);
    }

    fn view(&self) -> wgpu::TextureView {
        self.texture.create_view(&Default::default())
    }

    fn other(&self) -> Option<wgpu::TextureView> {
        self.chroma.as_ref().map(|c| c.create_view(&Default::default()))
    }
}

/// A stream's planes and the picture's size.
struct Source {
    planes: [Plane; 3],
    size: (u32, u32),
}

impl Source {
    fn of(planes: [wgpu::Texture; 3], size: (u32, u32)) -> Source {
        Source { planes: planes.map(|p| Plane::of(p, 0)), size }
    }
}

/// A decoder's picture read where it is, held until the card is done with it.
pub(super) type InPlace = (Arc<dyn telescope_core::frame::DecodedSurface>, [wgpu::Texture; 2]);

/// One draw: what it reads, where its settings are.
struct Draw {
    texture: wgpu::TextureView,
    other: Option<wgpu::TextureView>,
    settings: Settings,
}

/// What a finished picture is made of, gathered plane by plane before anything is recorded.
struct Recording<'a> {
    gpu: &'a Gpu,
    size: (u32, u32),
    sources: HashMap<&'a str, Source>,
    lines: Vec<Vec<[u16; 4]>>,
    /// Textures to give back once this went to the card.
    used: Vec<wgpu::Texture>,
    /// The settings of every draw, one after the other as the card wants them.
    settings: Vec<u8>,
    stride: usize,
    passes: Vec<Pass>,
}

#[derive(Clone, Copy, PartialEq)]
enum Work {
    Tiles,
    Halve,
    Mix,
}

/// One pass into one plane.
struct Pass {
    work: Work,
    target: wgpu::Texture,
    clear: u8,
    /// Texture, other texture and offset of the settings.
    draws: Vec<(wgpu::TextureView, Option<wgpu::TextureView>, u32)>,
}

fn plane_size(p: usize, (w, h): (u32, u32)) -> (u32, u32) {
    if p == 0 { (w, h) } else { (chroma(w), chroma(h)) }
}

fn corners((area, radius): (Area, usize)) -> u32 {
    radius.min(area.2 / 2).min(area.3 / 2) as u32
}

impl Recording<'_> {
    fn planes(&mut self) -> [wgpu::Texture; 3] {
        std::array::from_fn(|p| {
            let (w, h) = plane_size(p, self.size);
            self.gpu.texture(w, h, wgpu::TextureFormat::R8Unorm)
        })
    }

    fn keep(&mut self, settings: &Settings) -> u32 {
        let at = self.settings.len();
        self.settings.extend_from_slice(bytemuck::cast_slice(settings));
        self.settings.resize(at + self.stride, 0);
        at as u32
    }

    /// The row of these numbers, shared with a row that has the same.
    fn line(&mut self, line: Vec<[u16; 4]>) -> u32 {
        let at = self.lines.iter().position(|l| *l == line).unwrap_or_else(|| {
            self.lines.push(line);
            self.lines.len() - 1
        });
        at as u32
    }

    /// A draw over the whole plane at a share of 256: a colour, or a backdrop's plane.
    fn whole(&self, p: usize, share: u32, level: Option<u8>) -> Settings {
        let (w, h) = self.size;
        let (pw, ph) = plane_size(p, self.size);
        [0, 0, w, h, 0, 0, 0, 0, 0, 0, level.map_or(256, u32::from), share, 0, 0, 0, 0, 0, 0, w, h, 1 + (p > 0) as u32, level.is_none() as u32, pw, ph, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]
    }

    /// A tile's draw in one plane, with passes before it for the halvings it can't do itself.
    fn tile(&mut self, p: usize, tile: &Tile) -> Option<Draw> {
        let source = self.sources.get(tile.source.as_str())?;
        let (mut plane, from) = (source.planes[p].clone(), plane_size(p, source.size));
        let (x0, y0, x1, y1) = if p == 0 { tile.crop } else { chroma_crop(tile.crop, (from.0 as usize, from.1 as usize)) };
        let (tw, th) = if p == 0 { (tile.inner.0.2, tile.inner.0.3) } else { let a = chroma_area(tile.inner.0); (a.2 - a.0, a.3 - a.1) };
        let (mut times, (iw, ih)) = halvings((x1 - x0, y1 - y0), (tw, th));
        let (mut left, mut top) = (x0, y0);
        let (mut w, mut h) = (x1 - x0, y1 - y0);
        while times > HALVED_IN_PLACE {
            (w, h) = (w / 2, h / 2);
            let smaller = self.gpu.texture(w as u32, h as u32, wgpu::TextureFormat::R8Unorm);
            let mut settings: Settings = [0; 36];
            (settings[2], settings[3], settings[12], settings[13]) = (w as u32, h as u32, left as u32, top as u32);
            (settings[20], settings[21], settings[22], settings[23]) = (1, plane.drawn, w as u32, h as u32);
            plane.read_into(&mut settings);
            let at = self.keep(&settings);
            self.passes.push(Pass { work: Work::Halve, target: smaller.clone(), clear: 0, draws: vec![(plane.view(), plane.other(), at)] });
            self.used.push(smaller.clone());
            (plane, left, top, times) = (Plane::of(smaller, 0), 0, 0, times - 1);
        }
        let taps = |n: usize, to: usize| -> Vec<[u16; 4]> {
            // The same size is each sample as it is
            if (iw, ih) == (tw, th) { (0..to).map(|i| [i as u16, i as u16, 2048, 0]).collect() } else { linear_taps(n, to).into_iter().map(|t| [t.0 as u16, t.1 as u16, t.2 as u16, t.3 as u16]).collect() }
        };
        // Where a row's last samples are rounded in full (image.rs exact_tail)
        let whole = tw / 16 * 16;
        let tail = if whole + 8 < tw { whole + 8 } else { whole };
        let (across, down) = (self.line(taps(iw, tw)), self.line(taps(ih, th)));
        let area = |a: Area| [a.0 as u32, a.1 as u32, a.2 as u32, a.3 as u32];
        let (o, i) = (area(tile.outer.0), area(tile.inner.0));
        let (pw, ph) = plane_size(p, self.size);
        let mut settings: Settings = [0; 36];
        plane.read_into(&mut settings);
        settings[..24].copy_from_slice(&[o[0], o[1], o[2], o[3], i[0], i[1], i[2], i[3], corners(tile.outer), corners(tile.inner), tile.border.map_or(256, |b| b[p] as u32), tile.share,
                        left as u32, top as u32, times, tail as u32, across, down, self.size.0, self.size.1, 1 + (p > 0) as u32, plane.drawn, pw, ph]);
        Some(Draw { texture: plane.view(), other: plane.other(), settings })
    }

    fn drawing(&mut self, drawing: &Drawing, kept: &mut Composed) -> [wgpu::Texture; 3] {
        let planes = self.planes();
        for (p, target) in planes.iter().enumerate() {
            let mut draws = Vec::new();
            let mut clear = 0;
            let blank = self.gpu.blank.clone();
            for (backdrop, share) in std::iter::once((&drawing.backdrop, 256)).chain(drawing.over.iter().map(|(b, s)| (b, *s))) {
                let (texture, level) = match backdrop {
                    Backdrop::Colour(c) => (blank.clone(), Some(c[p])),
                    Backdrop::Picture(data) => (self.gpu.backdrop(kept, data, self.size)[p].create_view(&Default::default()), None),
                };
                if let (Some(level), true) = (level, draws.is_empty() && share == 256) {
                    clear = level;
                    continue;
                }
                let at = self.keep(&self.whole(p, share, level));
                draws.push((texture, None, at));
            }
            for tile in &drawing.tiles {
                if let Some(draw) = self.tile(p, tile) {
                    let at = self.keep(&draw.settings);
                    draws.push((draw.texture, draw.other, at));
                }
            }
            self.passes.push(Pass { work: Work::Tiles, target: target.clone(), clear, draws });
        }
        planes
    }

    fn scene(&mut self, scene: &Scene, kept: &mut Composed) -> [wgpu::Texture; 3] {
        let (from, to, how) = match scene {
            Scene::Drawn(drawing) => return self.drawing(drawing, kept),
            Scene::Mixed { from, to, how } => (from, to, how),
        };
        let (old, new) = (self.scene(from, kept), self.drawing(to, kept));
        let planes = self.planes();
        for p in 0..3 {
            let mut settings = self.whole(p, 0, Some(0));
            match how {
                Mix::Even(share) => settings[11] = *share,
                Mix::Lines { columns, rows } => {
                    let line = |l: &Vec<(usize, usize, u32)>| l.iter().map(|c| [c.0 as u16, c.1 as u16, c.2 as u16, 0]).collect();
                    let kind = p.min(1);
                    (settings[16], settings[17], settings[21]) = (self.line(line(&columns[kind])), self.line(line(&rows[kind])), 1);
                }
            }
            let at = self.keep(&settings);
            let view = |t: &wgpu::Texture| t.create_view(&Default::default());
            self.passes.push(Pass { work: Work::Mix, target: planes[p].clone(), clear: 0, draws: vec![(view(&old[p]), Some(view(&new[p])), at)] });
        }
        self.used.extend(old.into_iter().chain(new));
        planes
    }
}

impl Gpu {
    fn compose_kit(&self) -> &Kit {
        self.compose_kit.get_or_init(|| {
            let lines = wgpu::BindGroupLayoutEntry { ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Uint, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false }, ..loaded_entry(2) };
            let settings = wgpu::BindGroupLayoutEntry {
                binding: 3,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: true, min_binding_size: std::num::NonZeroU64::new(size_of::<Settings>() as u64) },
                count: None,
            };
            let layout = self.device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some("compose"), entries: &[loaded_entry(0), loaded_entry(1), lines, settings] });
            let module = self.device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("compose"), source: wgpu::ShaderSource::Wgsl(COMPOSE.into()) });
            let pipeline_layout = self.device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some("compose"), bind_group_layouts: &[Some(&layout)], immediate_size: 0 });
            let pipeline = |entry: &str, blend: Option<wgpu::BlendState>| self.device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(entry),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState { module: &module, entry_point: Some("vs_main"), compilation_options: Default::default(), buffers: &[] },
                primitive: Default::default(),
                depth_stencil: None,
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState { format: wgpu::TextureFormat::R8Unorm, blend, write_mask: wgpu::ColorWrites::ALL })],
                }),
                multiview_mask: None,
                cache: None,
            });
            Kit {
                tile: pipeline("fs_tile", Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING)),
                halve: pipeline("fs_halve", None),
                mix: pipeline("fs_mix", None),
                blank_lines: self.lines_texture(1, 1).create_view(&Default::default()),
                layout,
            }
        })
    }

    fn lines_texture(&self, width: u32, height: u32) -> wgpu::Texture {
        self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("compose lines"),
            size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba16Uint,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        })
    }

    /// I420 bytes as three planes on the card.
    fn planes_up(&self, data: &[u8], size: (u32, u32)) -> [wgpu::Texture; 3] {
        let mut at = 0;
        std::array::from_fn(|p| {
            let (w, h) = plane_size(p, size);
            let texture = self.texture(w, h, wgpu::TextureFormat::R8Unorm);
            let bytes = (w * h) as usize;
            self.write_plane(&texture, &data[at..at + bytes], w);
            at += bytes;
            texture
        })
    }

    fn backdrop(&self, kept: &mut Composed, data: &Arc<Vec<u8>>, size: (u32, u32)) -> [wgpu::Texture; 3] {
        if let Some((_, planes)) = kept.backdrops.iter().find(|(d, _)| Arc::ptr_eq(d, data)) {
            return planes.clone();
        }
        let planes = self.planes_up(data, size);
        // The picture's and the ones it leaves, no more
        kept.backdrops.truncate(2);
        kept.backdrops.insert(0, (data.clone(), planes.clone()));
        planes
    }

    /// A stream's picture as I420 planes on this card: the ones it has there, or its bytes sent up once.
    fn source(&self, id: &str, picture: &PipelineFrame, kept: &mut Composed, in_place: &mut Vec<InPlace>) -> Result<Source, String> {
        let size = (picture.metadata().width, picture.metadata().height);
        if let Some((surface, planes)) = self.decoders(picture, size) {
            kept.uploaded.remove(id);
            in_place.push(surface);
            return Ok(Source { planes, size });
        }
        if let Some(planes) = later::on_card(picture).filter(|c| c.paintable(self) && c.shown.1 == size && c.shape.2 == PixelFormat::I420).map(|c| c.planes()) {
            kept.uploaded.remove(id);
            return Ok(Source::of(planes, size));
        }
        #[cfg(all(target_os = "linux", ffmpeg))]
        if let Some(planes) = picture.picture().and_then(|p| p.as_any().downcast_ref::<Packed>()).filter(|p| p.paintable(self) && p.size() == size).map(|p| p.planes()).transpose()? {
            kept.uploaded.remove(id);
            return Ok(Source::of(planes, size));
        }
        let number = picture.metadata().number;
        if let Some((_, planes)) = kept.uploaded.get(id).filter(|(n, planes)| *n == number && number != 0 && (planes[0].width(), planes[0].height()) == size) {
            return Ok(Source::of(planes.clone(), size));
        }
        let frame = picture.land();
        let frame = if frame.surface().is_some() { frame.materialise() } else { frame };
        if frame.format != PixelFormat::I420 || (frame.width, frame.height) != size || frame.data.len() != PixelFormat::I420.size(size.0, size.1) {
            return Err(format!("a {:?} picture can't be laid out on the card", frame.format));
        }
        let planes = self.planes_up(&frame.data, size);
        transfers::frame_up();
        if let Some((_, old)) = kept.uploaded.insert(id.to_string(), (number, planes.clone())) {
            self.give_back(old);
        }
        Ok(Source::of(planes, size))
    }

    /// The decoder's own picture where it is, while nothing else was made of it.
    #[cfg(all(target_os = "linux", ffmpeg))]
    fn decoders(&self, picture: &PipelineFrame, size: (u32, u32)) -> Option<(InPlace, [Plane; 3])> {
        let frame = picture.picture()?.as_any().downcast_ref::<LaterFrame>()?.waiting()?;
        let (source, way) = unturned(frame.surface().filter(|_| frame.format == PixelFormat::I420 && (frame.width, frame.height) == size)?);
        let surface = source.as_any().downcast_ref::<crate::vaapi_import::Surface>()?;
        // One it can't read in place is made on the card or in memory like any other
        let planes = surface.import(&self.device, &self.import_capabilities).ok()?;
        let read = Plane::decoded(&planes, way.size(size), surface.colour(), way);
        Some(((source.clone(), planes), read))
    }

    #[cfg(not(all(target_os = "linux", ffmpeg)))]
    fn decoders(&self, _picture: &PipelineFrame, _size: (u32, u32)) -> Option<(InPlace, [Plane; 3])> {
        None
    }

    /// Sends off what is recorded on a picture. The decoders' pictures it reads are taken over from the decoder before it and handed back after.
    pub(super) fn send(&self, held: &mut Held) -> Result<wgpu::SubmissionIndex, String> {
        let enc = std::mem::replace(&mut held.enc, self.device.create_command_encoder(&Default::default()));
        let decoders = std::mem::take(&mut held.decoders);
        self.scoped(|| self.send_with(enc, decoders))?
    }

    /// Sends a picture that reads decoders' pictures before more is done to it than recording.
    pub(super) fn send_decoders(&self, held: &mut Held) -> Result<(), String> {
        if !held.decoders.is_empty() {
            held.sent = Some(self.send(held)?);
        }
        Ok(())
    }

    #[cfg(all(target_os = "linux", ffmpeg))]
    pub(super) fn send_with(&self, enc: wgpu::CommandEncoder, decoders: Vec<InPlace>) -> Result<wgpu::SubmissionIndex, String> {
        if decoders.is_empty() {
            return Ok(self.submit([enc.finish()]));
        }
        // One encoder for each side, as wgpu refuses one that mixes its own commands with raw ones
        let hand = |acquire: bool| -> Result<wgpu::CommandBuffer, String> {
            let mut enc = self.device.create_command_encoder(&Default::default());
            decoders.iter().try_for_each(|(_, planes)| crate::vaapi_import::Surface::ownership(&self.device, &mut enc, planes, acquire))?;
            Ok(enc.finish())
        };
        let index = self.submit([hand(true)?, enc.finish(), hand(false)?]);
        self.queue.on_submitted_work_done(move || drop(decoders));
        Ok(index)
    }

    /// Only Linux's camera is written from where the card puts a picture (gpu_pack.rs).
    #[cfg(not(all(target_os = "linux", ffmpeg)))]
    pub(crate) fn pack_held(self: &Arc<Self>, _held: &mut Held, _wish: &Arc<Wish>, _cancel: &dyn Fn() -> bool) -> Result<Option<Arc<dyn telescope_core::media::CardPicture>>, String> {
        Ok(None)
    }

    #[cfg(not(all(target_os = "linux", ffmpeg)))]
    pub(super) fn send_with(&self, enc: wgpu::CommandEncoder, _decoders: Vec<InPlace>) -> Result<wgpu::SubmissionIndex, String> {
        Ok(self.submit([enc.finish()]))
    }

    /// `scene` at `size` from the streams' pictures, and `own` in place of one of them: this stream's, when it is on the card and not finished yet. `stamps` is this stream's frame.
    pub(crate) fn compose(&self, scene: &Scene, size: (u32, u32), stamps: &Frame, own: Option<(&str, &mut Held)>, pictures: &[(String, PipelineFrame)], kept: &mut Composed) -> Result<Held, String> {
        self.guarded("laying out pictures", || {
            self.card_ok()?;
            if let Some((_, own)) = &own {
                own.usable()?;
            }
            self.compose_unguarded(scene, size, stamps, own, pictures, kept)
        })
    }

    fn compose_unguarded(&self, scene: &Scene, size: (u32, u32), stamps: &Frame, mut own: Option<(&str, &mut Held)>, pictures: &[(String, PipelineFrame)], kept: &mut Composed) -> Result<Held, String> {
        // Lets go of the decoders' pictures the card is done with, also while nobody reads the result
        let _ = self.device.poll(wgpu::PollType::Poll);
        let largest = self.device.limits().max_texture_dimension_2d;
        if size.0 == 0 || size.1 == 0 || size.0.max(size.1) > largest {
            return Err(format!("the card can't draw a picture of {}x{}", size.0, size.1));
        }
        let planes = self.scoped(|| -> Result<_, String> {
            let kit = self.compose_kit();
            let (mut sources, mut in_place) = (HashMap::new(), Vec::new());
            let mut enc = self.device.create_command_encoder(&Default::default());
            if let Some((id, own)) = &mut own {
                let planes = self.take_planes(own).ok_or("this stream's picture isn't I420")?;
                own.planes = Some(planes.clone());
                // Goes on from what this stream's own steps recorded
                std::mem::swap(&mut enc, &mut own.enc);
                sources.insert(*id, Source::of(planes, (own.width, own.height)));
            }
            for tile in scene.tiles() {
                if sources.contains_key(tile.source.as_str()) {
                    continue;
                }
                if let Some((id, picture)) = pictures.iter().find(|(id, _)| *id == tile.source) {
                    sources.insert(id.as_str(), self.source(id, picture, kept, &mut in_place)?);
                }
            }
            let stride = size_of::<Settings>().next_multiple_of(self.device.limits().min_uniform_buffer_offset_alignment as usize);
            let mut rec = Recording { gpu: self, size, sources, lines: Vec::new(), used: Vec::new(), settings: Vec::new(), stride, passes: Vec::new() };
            let planes = rec.scene(scene, kept);
            let Recording { lines, used, settings, passes, .. } = rec;
            let lines = self.lines_up(kept, lines, largest)?.map_or_else(|| kit.blank_lines.clone(), |t| t.create_view(&Default::default()));
            let settings = self.uniform(&settings);
            for pass in &passes {
                let view = pass.target.create_view(&Default::default());
                let mut on = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("compose"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color { r: pass.clear as f64 / 255.0, g: 0.0, b: 0.0, a: 1.0 }), store: wgpu::StoreOp::Store },
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                on.set_pipeline(match pass.work { Work::Tiles => &kit.tile, Work::Halve => &kit.halve, Work::Mix => &kit.mix });
                for (texture, other, at) in &pass.draws {
                    let bind = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some("compose"),
                        layout: &kit.layout,
                        entries: &[
                            wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(texture) },
                            wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(other.as_ref().unwrap_or(&self.blank)) },
                            wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&lines) },
                            wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding { buffer: &settings, offset: 0, size: std::num::NonZeroU64::new(size_of::<Settings>() as u64) }) },
                        ],
                    });
                    on.set_bind_group(0, &bind, &[*at]);
                    on.draw(0..6, 0..1);
                }
            }
            Ok((enc, planes, used, in_place))
        }).inspect_err(|_| *kept = Composed::default())?;
        let (enc, planes, used, decoders) = planes.inspect_err(|_| *kept = Composed::default())?;
        Ok(Held { enc, a: None, b: None, used, width: size.0, height: size.1, format: PixelFormat::I420, number: stamps.number, time_ns: stamps.time_ns, capture_ns: stamps.capture_ns,
                  waited_ns: own.as_mut().map_or(0, |(_, own)| own.take_waited()), planes: Some(planes), block_chroma: own.is_some_and(|(_, own)| own.block_chroma), imported: true, broken: false, sent: None, decoders, reads: pictures.to_vec(), small: Shrunk::default() })
    }

    /// Every row of numbers as one texture, the last picture's while they are the same.
    fn lines_up(&self, kept: &mut Composed, lines: Vec<Vec<[u16; 4]>>, largest: u32) -> Result<Option<wgpu::Texture>, String> {
        if lines.is_empty() {
            return Ok(None);
        }
        if let Some((_, texture)) = kept.lines.as_ref().filter(|(l, _)| *l == lines) {
            return Ok(Some(texture.clone()));
        }
        let width = lines.iter().map(Vec::len).max().unwrap_or(1).max(1);
        if width.max(lines.len()) > largest as usize {
            return Err("a layout needs more numbers than the card's textures hold".into());
        }
        let texture = self.lines_texture(width as u32, lines.len() as u32);
        let mut bytes = vec![0u8; width * lines.len() * LINE_BYTES];
        for (row, line) in bytes.chunks_exact_mut(width * LINE_BYTES).zip(&lines) {
            row[..line.len() * LINE_BYTES].copy_from_slice(bytemuck::cast_slice(line));
        }
        self.write_plane(&texture, &bytes, (width * LINE_BYTES) as u32);
        kept.lines = Some((lines, texture.clone()));
        Ok(Some(texture))
    }
}
