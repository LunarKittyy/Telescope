//! The person cut out of a picture on the card (shaders/person.wgsl): core::person_net's layers and the fit to the picture's own edges, recorded with the frame's other work, so nothing comes down and the mask is this frame's own.

use super::{chroma, Gpu};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use telescope_core::frame::PersonCut;
use telescope_core::person_cut::{Area, Closer, View, WayUp, ROUNDS};
use telescope_core::person_net::{padding, Act, At, Kind, Layer, Net, Runner, HEIGHT, SHAPES, WIDTH};
use telescope_core::person_room::room_size;
use telescope_core::second_look::{cells, settles, Look, SecondLook, Turn};

const SHADER: &str = include_str!("shaders/person.wgsl");
const PIXELS: usize = WIDTH * HEIGHT;
/// Where person.wgsl leaves what a run said, after the two pictures it keeps: how certain it was, its number, and from where to where someone is. One for the view and one for the whole picture.
const WORD_AT: u64 = (2 * PIXELS * 16) as u64;
const WORD: u64 = 32;
/// What it keeps after the words: how the light changed, and the room at up to four pictures' size.
const ROOM: u64 = (4 + 4 * PIXELS as u64) * 16;
/// Where it keeps what the second look goes by: how the light changed with whether nobody is there, the cells, and what a second look said of each pixel.
const STANDS: u64 = WORD_AT + 2 * WORD + ROOM;
/// How many of those pixels are in one of the shader's numbers.
const PLACES: usize = 8;
/// The size of person.wgsl's Frame.
const SETTINGS: u64 = 160;
/// Pictures' worth of room the shader works in after the layers' own.
const WORK: usize = 8;
/// The layers of what the composite reads, as person.wgsl's lines_down and carry fill them.
const LAYERS: u32 = 4;
const NONE: u32 = u32::MAX;
/// A card that takes longer than this for one mask leaves the finding to the processor.
const SLOWEST: std::time::Duration = std::time::Duration::from_millis(10);
/// How far the card's answer (0 to 1 for each pixel) may be from the processor's on average.
const FARTHEST: f32 = 0.01;
/// A last frame older than this isn't the same moment any more.
const FOLLOWS_NS: u64 = 250_000_000;

/// The kit's state on one card.
pub(super) enum Kit {
    /// This card can't, or got it wrong: the CPU half finds people.
    Refused,
    Ready(Box<PersonKit>),
}

/// What every stream on the card shares.
pub(super) struct PersonKit {
    /// The layers in order for each of SHAPES: pipeline, where its settings start, and how many groups to run.
    layers: [Vec<(wgpu::ComputePipeline, u32, [u32; 3])>; SHAPES.len()],
    look: wgpu::ComputePipeline,
    /// The mask from the answer, and where its settings start.
    answer: (wgpu::ComputePipeline, u32),
    /// The room's own, and which of them go over the picture at the room's size.
    learn: [(wgpu::ComputePipeline, Over); 5],
    /// How long each place stood still, and whether nobody is there.
    stand: [(wgpu::ComputePipeline, Over); 4],
    /// What a second look lets go of: of the room, and of the last answer.
    let_go: [(wgpu::ComputePipeline, Over); 2],
    certain: wgpu::ComputePipeline,
    /// What happens to the mask after the model, in order, each with where its settings start.
    after: Vec<(wgpu::ComputePipeline, u32)>,
    whole_room: wgpu::ComputePipeline,
    /// The layers with the model's own weights, and with the plain one's.
    net_groups: [wgpu::BindGroup; 2],
    picture_layout: wgpu::BindGroupLayout,
    data: wgpu::Buffer,
    /// What one picture took when the kit was checked.
    took: std::time::Duration,
}

/// What a pipeline goes over.
#[derive(Clone, Copy)]
enum Over {
    Room,
    Cells,
    View,
    Once,
}

/// One stream's: the last frame's mask, and what the composite and the blur read.
pub(super) struct PersonState {
    kept: wgpu::Buffer,
    /// The settings of the picture's own run and of the look at the whole picture.
    settings: [wgpu::Buffer; 2],
    /// The lines of the piece the view has, and what is room in the whole picture.
    pub(super) fit: wgpu::TextureView,
    pub(super) room: wgpu::TextureView,
    view: View,
    closer: Closer,
    turn: u32,
    last: Option<(u64, (u32, u32))>,
    /// Whether the model is told what is known from before; not while the card is checked.
    aware: bool,
    /// Whether the model left the last picture out.
    skipped: bool,
    way_up: WayUp,
    word: Word,
    runs: u32,
    second: SecondLook,
    /// What the second look gets, on its way down.
    shown: Option<Shown>,
    /// The buffer it comes down in, while no look has it. Made with the rest: a busy card can take many pictures' time for a new one.
    way_down: Arc<Mutex<Option<wgpu::Buffer>>>,
    /// When it was last noted what stands still, in seconds after the first picture.
    stood: f32,
}

/// A picture on its way to the second look: the view's small one with its answer, and since when each cell stood still.
struct Shown {
    turn: Turn,
    view: View,
    way: u8,
    cells: (usize, usize),
    buffer: wgpu::Buffer,
    way_down: Arc<Mutex<Option<wgpu::Buffer>>>,
    asked: bool,
    here: Arc<AtomicBool>,
}

impl Shown {
    /// The view's small picture, which may be less than all of its part, then the cells.
    fn buffer(gpu: &Gpu, cells: (usize, usize)) -> wgpu::Buffer {
        let size = ((PIXELS + cells.0 * cells.1) * 16) as u64;
        gpu.device.create_buffer(&wgpu::BufferDescriptor { label: Some("person shown"), size, usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false })
    }

    fn new(gpu: &Gpu, enc: &mut wgpu::CommandEncoder, state: &PersonState, turn: Turn, cells: (usize, usize)) -> Shown {
        let (view, way_down) = (state.view, state.way_down.clone());
        // A look of the stream before this one may still have it
        let buffer = way_down.lock().unwrap_or_else(|e| e.into_inner()).take().unwrap_or_else(|| Shown::buffer(gpu, cells));
        let pixels = (PIXELS * 16) as u64;
        enc.copy_buffer_to_buffer(&state.kept, u64::from(state.turn) * pixels, &buffer, 0, (view.grid.0 * view.grid.1 * 16) as u64);
        enc.copy_buffer_to_buffer(&state.kept, STANDS + 16, &buffer, pixels, (cells.0 * cells.1 * 16) as u64);
        Shown { turn, view, way: state.way_up.way(), cells, buffer, way_down, asked: false, here: Arc::default() }
    }

    /// Whether it's here. Asked for once its commands are on their way, and never waited for.
    fn came(&mut self) -> bool {
        if !std::mem::replace(&mut self.asked, true) {
            let here = self.here.clone();
            self.buffer.slice(..).map_async(wgpu::MapMode::Read, move |_| here.store(true, Ordering::SeqCst));
            return false;
        }
        self.here.load(Ordering::SeqCst)
    }

    fn look(&self) -> Option<Look> {
        let bytes = self.buffer.slice(..).get_mapped_range().ok()?;
        let all = bytes.as_chunks::<16>().0;
        let number = |four: &[u8; 16], k: usize| f32::from_le_bytes(four.as_chunks::<4>().0[k]);
        let (small, stands) = (all.get(..self.view.grid.0 * self.view.grid.1)?, all.get(PIXELS..)?);
        Some(Look {
            view: self.view,
            way: self.way,
            colours: [0, 1, 2].map(|k| small.iter().map(|px| (number(px, k) * 255.0 + 0.5) as u8).collect()),
            mine: small.iter().map(|px| number(px, 3)).collect(),
            moved: stands.iter().map(|cell| number(cell, 3)).collect(),
            cells: self.cells,
        })
    }
}

impl Drop for Shown {
    /// The next look gets the buffer, also after one nobody waited for any more.
    fn drop(&mut self) {
        if self.asked {
            self.buffer.unmap();
        }
        *self.way_down.lock().unwrap_or_else(|e| e.into_inner()) = Some(self.buffer.clone());
    }
}

/// The way down for how certain the model was, a few pictures later and never waited for.
struct Word {
    buffer: wgpu::Buffer,
    /// The run whose word is on its way.
    of: Option<Run>,
    asked: bool,
    here: Arc<AtomicBool>,
}

/// A run of the model: its number, the way up it took, its picture's time and what it saw of it.
#[derive(Clone, Copy)]
struct Run {
    number: u32,
    way: u8,
    time_ns: u64,
    view: View,
}

/// What a run said: how certain it was and where someone is.
struct Said {
    certain: f32,
    person: Option<Area>,
}

impl Word {
    /// Asks for the word of a run once its commands are on their way, and gives it once it's here: what it said of the view and, where it looked, of the whole picture. None in place of either for one that never ran.
    fn take(&mut self, size: (u32, u32)) -> Option<(Run, [Option<Said>; 2])> {
        let run = self.of?;
        if !self.asked {
            self.asked = true;
            self.here.store(false, Ordering::SeqCst);
            let here = self.here.clone();
            self.buffer.slice(..).map_async(wgpu::MapMode::Read, move |_| here.store(true, Ordering::SeqCst));
            return None;
        }
        if !self.here.load(Ordering::SeqCst) {
            return None;
        }
        (self.of, self.asked) = (None, false);
        let numbers: Vec<f32> = self.buffer.slice(..).get_mapped_range().map(|b| b.as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes(*b)).collect()).unwrap_or_default();
        self.buffer.unmap();
        let said = |at: usize, view: View| {
            let word = numbers.get(at * 8..at * 8 + 8).filter(|w| w[1] == run.number as f32)?;
            let ((w, h), at) = ((view.grid.0 as f32, view.grid.1 as f32), view.at);
            let person = (word[6] > word[4]).then(|| Area { x: at.x + word[4] / w * at.w, y: at.y + word[5] / h * at.h, w: (word[6] - word[4]) / w * at.w, h: (word[7] - word[5]) / h * at.h });
            Some(Said { certain: word[0], person })
        };
        Some((run, [said(0, run.view), said(1, View::whole(size))]))
    }
}

/// The settings of one run as person.wgsl's Frame has them.
struct Settings {
    turn: u32,
    follows: u32,
    planes: (u32, u32),
    cut: PersonCut,
    way: u8,
    number: u32,
    view: View,
    was: View,
    word: u32,
    aware: bool,
    now: f32,
    settles: f32,
    /// What the second look found (0 for nothing new, 1 for nobody, 2 for somebody), and when it looked.
    found: (u32, f32),
}

impl Settings {
    fn bytes(&self) -> Vec<u8> {
        let ((w, h), View { grid, at }) = (self.planes, self.view);
        // A tap reads two pixels a side, so half as many as there are pixels to cover
        let taps = |from: u32| ((from as f32 * at.w).ceil() as u32).div_ceil(2 * grid.0 as u32).clamp(1, 8);
        let half = |of: u32| of as f32 / (2 * chroma(of)) as f32;
        let (whole, room) = (View::whole(self.planes).grid, room_size(self.planes));
        let mut out = bytes(&[self.turn, self.follows, taps(w), taps(chroma(w)), Net::shared().answer as u32, Net::shared().room as u32]);
        out.extend([self.cut.soft, self.cut.pull_in, half(w), half(h), self.cut.ramp.0, self.cut.ramp.1].iter().flat_map(|v| v.to_le_bytes()));
        out.extend(bytes(&[grid.0 as u32, grid.1 as u32, u32::from(self.way), self.number]));
        out.extend([at, self.was.at].iter().flat_map(|a| [a.x, a.y, a.w, a.h]).flat_map(|v| v.to_le_bytes()));
        out.extend(bytes(&[self.was.grid.0 as u32, self.was.grid.1 as u32, whole.0 as u32, whole.1 as u32, self.word, u32::from(self.aware), room.0 as u32, room.1 as u32]));
        let cells = cells(self.planes);
        out.extend(bytes(&[cells.0 as u32, cells.1 as u32, self.now.to_bits(), self.settles.to_bits(), self.found.0, self.found.1.to_bits(), 0, 0]));
        out
    }
}

/// Room for the sums of every 8 x 8 pixels: less than a sixteenth of the layers' own in each shape.
fn sums_room(net: &Net) -> usize {
    net.room / 16
}

/// Where in data, from `at` on, the layers a Squeeze reads leave the sums of every 8 x 8 pixels, and the Last what its answer comes to.
fn sums(layers: &[Layer], mut at: usize) -> HashMap<At, usize> {
    let read = layers.iter().flat_map(|l| match l.kind {
        Kind::Squeeze { plus, .. } => [Some(l.from), plus],
        Kind::Last => [Some(l.to), None],
        _ => [None, None],
    }).flatten().collect::<HashSet<At>>();
    layers.iter().filter(|l| read.contains(&l.to)).map(|l| {
        let stride = match l.kind {
            Kind::First => 2,
            Kind::Deep { stride, .. } => stride,
            _ => 1,
        };
        let planes = if l.kind == Kind::Last { 2 } else { l.outs / 4 };
        let own = at;
        at += (l.w / stride).div_ceil(8) * (l.h / stride).div_ceil(8) * planes;
        (l.to, own)
    }).collect()
}

fn storage_entry(binding: u32, read_only: bool) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Storage { read_only }, has_dynamic_offset: false, min_binding_size: None },
        count: None,
    }
}

fn settings_entry(binding: u32, has_dynamic_offset: bool) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset, min_binding_size: None },
        count: None,
    }
}

fn target_entry(binding: u32, view_dimension: wgpu::TextureViewDimension) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: wgpu::BindingType::StorageTexture { access: wgpu::StorageTextureAccess::WriteOnly, format: wgpu::TextureFormat::Rgba16Float, view_dimension },
        count: None,
    }
}

/// A picture the shader writes its answer into.
fn target(gpu: &Gpu, label: &str, (across, down): (usize, usize), layers: u32) -> wgpu::TextureView {
    gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d { width: across as u32, height: down as u32, depth_or_array_layers: layers },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba16Float,
        usage: wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    }).create_view(&Default::default())
}

impl PersonState {
    /// The piece of the picture `fit` covers.
    pub(super) fn piece(&self) -> Area {
        self.view.at
    }
}

fn for_compute(entry: wgpu::BindGroupLayoutEntry) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry { visibility: wgpu::ShaderStages::COMPUTE, ..entry }
}

fn bytes(values: &[u32]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_le_bytes()).collect()
}

/// How many bytes what a second look says takes for so many cells, each four pixels.
fn let_go_bytes(cells: (usize, usize)) -> usize {
    (cells.0 * cells.1 * 4).div_ceil(PLACES).next_multiple_of(4) * 4
}

/// What a second look says of each place as the shader reads it: two bits each and PLACES of them to a number, which a float holds exactly.
fn packed(of: &[u8]) -> Vec<u8> {
    of.chunks(PLACES).flat_map(|some| (some.iter().enumerate().map(|(k, v)| u32::from(*v) << (2 * k)).sum::<u32>() as f32).to_le_bytes()).collect()
}

/// Whether the device was opened with what the shader needs.
fn able(limits: &wgpu::Limits, net: &Net) -> bool {
    limits.max_storage_buffers_per_shader_stage >= 3 && limits.max_storage_textures_per_shader_stage >= 2 && limits.max_compute_invocations_per_workgroup >= 64
        && limits.max_compute_workgroup_size_x >= 64 && limits.max_compute_workgroup_size_y >= 8 && limits.max_compute_workgroup_storage_size >= 10 << 10
        && limits.max_storage_buffer_binding_size as usize >= (net.room + WORK * PIXELS + sums_room(net)) * 16
}

/// Every entry of person.wgsl, the ones that take longest to compile first.
const ENTRIES: [&str; 28] = ["squeeze", "carry", "deep", "answer", "first", "lines", "look", "last", "point", "certain", "look_round", "put_right", "lines_down", "beside", "light", "same_room", "others", "pull_in", "merge", "mend", "whole_room", "learn", "stands", "stirs", "stand_light", "nobody_there", "let_go_room", "let_go_mask"];
/// How many are compiled side by side.
const COMPILING: usize = 4;

/// The pipelines of ENTRIES and what they're bound to.
struct Made {
    net_layout: wgpu::BindGroupLayout,
    picture_layout: wgpu::BindGroupLayout,
    pipelines: HashMap<&'static str, wgpu::ComputePipeline>,
}

impl Made {
    fn new(gpu: &Gpu) -> Result<Made, String> {
        let device = &gpu.device;
        let net_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some("person net"), entries: &[storage_entry(0, false), storage_entry(1, true), settings_entry(2, true)] });
        let picture_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("person picture"),
            entries: &[for_compute(super::tex_entry(0)), for_compute(super::tex_entry(1)), for_compute(super::tex_entry(2)), for_compute(super::sampler_entry(3)), storage_entry(4, false), settings_entry(5, false), target_entry(6, wgpu::TextureViewDimension::D2Array), target_entry(7, wgpu::TextureViewDimension::D2)],
        });
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("person"), source: wgpu::ShaderSource::Wgsl(SHADER.into()) });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some("person"), bind_group_layouts: &[Some(&net_layout), Some(&picture_layout)], immediate_size: 0 });
        let make = |entry: &'static str| device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some(entry),
            layout: Some(&layout),
            module: &module,
            entry_point: Some(entry),
            compilation_options: wgpu::PipelineCompilationOptions { zero_initialize_workgroup_memory: false, ..Default::default() },
            cache: None,
        });
        // Windows' compiler takes over a second for all of them one after the other, and the card's errors only reach the thread that asked
        let next = AtomicUsize::new(0);
        let some = || gpu.scoped(|| std::iter::from_fn(|| ENTRIES.get(next.fetch_add(1, Ordering::Relaxed))).map(|&entry| (entry, make(entry))).collect::<Vec<_>>());
        let threads = std::thread::available_parallelism().map_or(1, |n| n.get().div_ceil(2)).min(COMPILING);
        let pipelines = std::thread::scope(|s| {
            let others: Vec<_> = (1..threads).map(|_| s.spawn(some)).collect();
            let mut made = some()?;
            for other in others {
                made.extend(other.join().map_err(|_| "compiling a shader panicked")??);
            }
            Ok::<_, String>(made.into_iter().collect())
        })?;
        Ok(Made { net_layout, picture_layout, pipelines })
    }
}

impl PersonKit {
    fn build(gpu: &Gpu) -> Result<PersonKit, String> {
        let (net, device) = (Net::shared(), &gpu.device);
        if gpu.is_software() || !able(&device.limits(), net) {
            return Err("the card has no room for it".into());
        }
        let Made { net_layout, picture_layout, mut pipelines } = Made::new(gpu)?;
        let mut make = |entry: &str| pipelines.remove(entry).expect("every entry is in ENTRIES and used once");
        let (first, point, deep, squeeze, merge, last) = (make("first"), make("point"), make("deep"), make("squeeze"), make("merge"), make("last"));
        let apart = device.limits().min_uniform_buffer_offset_alignment.max(64);
        let mut settings = Vec::new();
        let mut shaped = |(w, h): (usize, usize)| {
            let layers: Vec<Layer> = net.layers.iter().map(|l| l.shaped(w, h)).collect();
            let left = sums(&layers, net.room + WORK * PIXELS);
            layers.iter().map(|l| {
                let at = settings.len() as u32;
                let (ins, outs) = ((l.ins / 4) as u32, (l.outs / 4) as u32);
                let (pipeline, gain, more, act, size, stride, mid) = match l.kind {
                    Kind::First => (&first, None, None, Act::HardSwish, 3, 2, 0),
                    Kind::Point { gain, add, act } => (&point, gain, add, act, 1, 1, 0),
                    Kind::Deep { size, stride, act, add_self } => (&deep, None, add_self.then_some(1), act, size, stride, 0),
                    Kind::Squeeze { plus, mid } => (&squeeze, None, plus.map(|at| left[&at]), Act::None, 1, 1, mid / 4),
                    Kind::Merge { gain, low } => (&merge, Some(gain), Some(low), Act::Relu, 1, 1, 0),
                    Kind::Last => (&last, None, None, Act::None, 1, 1, 0),
                };
                let place = |at: Option<usize>| at.map_or(NONE, |at| at as u32);
                let from = if matches!(l.kind, Kind::Squeeze { .. }) { left[&l.from] } else { l.from };
                settings.extend(bytes(&[from as u32, l.to as u32, l.weights as u32, place(gain), place(more), act as u32, size as u32, stride as u32, l.w as u32, l.h as u32, ins, outs, mid as u32, padding(size, stride) as u32, place(left.get(&l.to).copied()), 0]));
                settings.resize(settings.len().next_multiple_of(apart as usize), 0);
                let groups = if matches!(l.kind, Kind::Squeeze { .. }) { [1, 1, 1] } else { [((l.w / stride) as u32).div_ceil(8), ((l.h / stride) as u32).div_ceil(8), if l.kind == Kind::Last { 1 } else { outs }] };
                (pipeline.clone(), at, groups)
            }).collect()
        };
        let layers = SHAPES.map(&mut shaped);
        // Which of the work pictures each round after the model takes the mask from and leaves it in
        let mut turned = |from: usize, to: usize| {
            let at = settings.len() as u32;
            settings.extend(bytes(&[from, to].map(|i| (net.room + i * PIXELS) as u32)));
            settings.resize(settings.len() + apart as usize - 8, 0);
            at
        };
        let turns = [turned(0, 7), turned(7, 0)];
        let filled = |label, usage, data: &[u8]| {
            let buffer = device.create_buffer(&wgpu::BufferDescriptor { label: Some(label), size: data.len() as u64, usage: usage | wgpu::BufferUsages::COPY_DST, mapped_at_creation: true });
            buffer.slice(..).get_mapped_range_mut().expect("it was made mapped").copy_from_slice(data);
            buffer.unmap();
            buffer
        };
        let settings = filled("person layers", wgpu::BufferUsages::UNIFORM, &settings);
        let data = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("person data"),
            size: ((net.room + WORK * PIXELS + sums_room(net)) * 16) as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let net_groups = [false, true].map(|plain| {
            let weights: Vec<u8> = Net::of(plain).weights.iter().flatten().flat_map(|v| v.to_le_bytes()).collect();
            let weights = filled("person weights", wgpu::BufferUsages::STORAGE, &weights);
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("person net"),
                layout: &net_layout,
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: data.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 1, resource: weights.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding { buffer: &settings, offset: 0, size: std::num::NonZeroU64::new(64) }) },
                ],
            })
        });
        let (lines, put_right) = (make("lines"), make("put_right"));
        // Each round puts the mask right by the picture's edges and leaves it in the other of two pictures, mend in the first; then the edge itself is drawn
        let [there, back] = turns;
        let turn = |left: usize| if left.is_multiple_of(2) { back } else { there };
        let mut after = Vec::new();
        for left in (1..=ROUNDS).rev() {
            after.extend([&lines, &put_right].map(|pipeline| (pipeline.clone(), turn(left))));
        }
        after.extend([("mend", back), ("pull_in", there)].map(|(entry, turn)| (make(entry), turn)));
        after.push((lines, back));
        after.extend(["lines_down", "beside", "carry"].map(|entry| (make(entry), back)));
        Ok(PersonKit { layers, look: make("look"), answer: (make("answer"), turn(ROUNDS + 1)), learn: [("look_round", Over::Room), ("light", Over::Once), ("others", Over::Room), ("same_room", Over::Once), ("learn", Over::Room)].map(|(entry, over)| (make(entry), over)), stand: [("stands", Over::Cells), ("stand_light", Over::Once), ("stirs", Over::Cells), ("nobody_there", Over::Once)].map(|(entry, over)| (make(entry), over)), let_go: [("let_go_room", Over::Room), ("let_go_mask", Over::View)].map(|(entry, over)| (make(entry), over)), certain: make("certain"), after, whole_room: make("whole_room"), net_groups, picture_layout, data, took: std::time::Duration::ZERO })
    }

    pub(super) fn state(&self, gpu: &Gpu, size: (u32, u32)) -> PersonState {
        let buffer = |label, size, usage| gpu.device.create_buffer(&wgpu::BufferDescriptor { label: Some(label), size, usage, mapped_at_creation: false });
        let settings = || buffer("person frame", SETTINGS, wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST);
        let view = View::whole(size);
        let cells = cells(size);
        PersonState {
            kept: buffer("person kept", STANDS + (16 + cells.0 * cells.1 * 16 + let_go_bytes(cells)) as u64, wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC | wgpu::BufferUsages::COPY_DST),
            settings: [settings(), settings()],
            fit: target(gpu, "person fit", view.grid, LAYERS),
            room: target(gpu, "person room", view.grid, 1),
            view,
            closer: Closer::default(),
            turn: 0,
            last: None,
            aware: true,
            skipped: false,
            way_up: WayUp::default(),
            word: Word { buffer: buffer("person word", 2 * WORD, wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST), of: None, asked: false, here: Arc::default() },
            runs: 0,
            second: SecondLook::default(),
            shown: None,
            way_down: Arc::new(Mutex::new(Some(Shown::buffer(gpu, cells)))),
            stood: 0.0,
        }
    }

    /// Records the finding for an I420 picture's planes; the state's textures hold the answer once this has run. `effort` is FrameContext's.
    pub(super) fn find(&self, gpu: &Gpu, enc: &mut wgpu::CommandEncoder, state: &mut PersonState, planes: &[wgpu::Texture; 3], (w, h): (u32, u32), time_ns: u64, (cut, effort): (&PersonCut, u8)) {
        if state.last.is_some_and(|(_, last)| last != (w, h)) {
            // A picture of another shape needs textures of it, and people may be another way up
            *state = self.state(gpu, (w, h));
        }
        let was = state.way_up.way();
        if let Some((run, [Some(said), whole])) = state.word.take((w, h)) {
            // A look at another way up that wasn't better says nothing of where they are
            if state.way_up.heard(run.way, said.certain, said.person, run.time_ns) {
                state.closer.seen(said.person, whole.and_then(|w| w.person), state.way_up.sure(), (w, h), time_ns);
            }
        }
        if let Some(said) = state.second.way() {
            state.way_up.judged(said, time_ns);
        }
        if state.way_up.way() != was {
            // What was learnt the wrong way up is forgotten
            enc.clear_buffer(&state.kept, WORD_AT + 2 * WORD, None);
            (state.closer, state.last) = (Closer::default(), None);
        }
        let age = state.last.and_then(|(at, _)| time_ns.checked_sub(at)).filter(|age| *age < FOLLOWS_NS);
        // A model that takes over a quarter of the time between pictures looks at every second one, and so does any while the app is behind
        let dear = age.is_some_and(|age| effort > 0 || self.took.as_nanos() as u64 * 4 > age);
        state.skipped = dear && !state.skipped;
        // Only a run whose word can come down takes another way up, and with no picture before it there's no mask to go by meanwhile
        let heard = state.word.of.is_none() && !state.skipped;
        let way = if heard && age.is_some() { state.way_up.next(time_ns, false) } else { state.way_up.way() };
        let follows = u32::from(age.is_some()) + u32::from(state.skipped || way != state.way_up.way());
        let aware = state.aware && way == state.way_up.way();
        let now = state.second.time(time_ns, age.is_some());
        if let Some(shown) = state.shown.take_if(|shown| shown.came()) {
            state.second.look(shown.turn, move || shown.look());
        }
        // Only a picture the model looks at tells the room and what stands still, and only the next one can go by a changed answer
        let said = if follows == 2 { None } else { state.second.said() };
        let found = said.as_ref().map_or((0, 0.0), |said| (if said.nobody { 1 } else { 2 }, said.at));
        let gone = said.and_then(|said| said.gone);
        if let Some(gone) = &gone {
            let at = STANDS + (16 + gone.len() * 4) as u64;
            gpu.queue.write_buffer(&state.kept, at, &packed(gone));
        }
        state.runs = (state.runs + 1) % (1 << 20);
        state.last = Some((time_ns, (w, h)));
        state.turn ^= 1;
        let (was, view) = (state.view, state.closer.view((w, h)));
        if was.grid != view.grid {
            state.fit = target(gpu, "person fit", view.grid, LAYERS);
        }
        state.view = view;
        let whole_too = heard && follows != 2 && state.closer.whole_too(time_ns);
        let views = planes.each_ref().map(|t| t.create_view(&Default::default()));
        let own = Settings { turn: state.turn, follows, planes: (w, h), cut: *cut, way, number: state.runs, view, was, word: 0, aware, now, settles: settles(now - state.stood), found };
        let whole = Settings { view: View::whole((w, h)), word: 1, aware: false, ..own };
        let group = |settings: &Settings, buffer: &wgpu::Buffer| {
            gpu.queue.write_buffer(buffer, 0, &settings.bytes());
            gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("person picture"),
                layout: &self.picture_layout,
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&views[0]) },
                    wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&views[1]) },
                    wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&views[2]) },
                    wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::Sampler(&gpu.linear) },
                    wgpu::BindGroupEntry { binding: 4, resource: state.kept.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 5, resource: buffer.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 6, resource: wgpu::BindingResource::TextureView(&state.fit) },
                    wgpu::BindGroupEntry { binding: 7, resource: wgpu::BindingResource::TextureView(&state.room) },
                ],
            })
        };
        let groups = [group(&own, &state.settings[0]), if whole_too { group(&whole, &state.settings[1]) } else { group(&own, &state.settings[0]) }];
        let net_group = &self.net_groups[usize::from(cut.plain)];
        let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor { label: Some("person"), timestamp_writes: None });
        // The whole picture first: what it leaves in kept the view's run writes over, all but its word
        for (settings, group) in [(&whole, &groups[1]), (&own, &groups[0])].into_iter().skip(usize::from(!whole_too)) {
            let (across, down) = settings.view.grid;
            pass.set_bind_group(0, net_group, &[0]);
            pass.set_bind_group(1, group, &[]);
            pass.set_pipeline(&self.look);
            pass.dispatch_workgroups(across as u32 / 8, down as u32 / 8, 1);
            let stood = if way % 2 == 1 { (down, across) } else { (across, down) };
            let shape = SHAPES.iter().position(|s| *s == stood).unwrap_or(0);
            for (pipeline, at, [x, y, z]) in self.layers[shape].iter().filter(|_| !state.skipped) {
                pass.set_pipeline(pipeline);
                pass.set_bind_group(0, net_group, &[*at]);
                pass.dispatch_workgroups(*x, *y, *z);
            }
            if heard {
                pass.set_pipeline(&self.certain);
                pass.set_bind_group(0, net_group, &[self.layers[shape].last().map_or(0, |last| last.1)]);
                pass.dispatch_workgroups(1, 1, 1);
            }
        }
        let (across, down) = view.grid;
        pass.set_pipeline(&self.answer.0);
        pass.set_bind_group(0, net_group, &[self.answer.1]);
        pass.dispatch_workgroups(across as u32 / 8, down as u32 / 8, 1);
        // The last picture's mask is no word on this one's room
        let told = self.learn.iter().chain(&self.stand).chain(self.let_go.iter().filter(|_| gone.is_some()));
        for (pipeline, over) in told.filter(|_| follows != 2) {
            let (x, y) = match over {
                Over::Room => room_size((w, h)),
                Over::Cells => cells((w, h)),
                Over::View => view.grid,
                Over::Once => (1, 1),
            };
            pass.set_pipeline(pipeline);
            pass.dispatch_workgroups(x.div_ceil(8) as u32, y.div_ceil(8) as u32, 1);
        }
        for (pipeline, at) in &self.after {
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, net_group, &[*at]);
            pass.dispatch_workgroups(across as u32 / 8, down as u32 / 8, 1);
        }
        let (across, down) = View::whole((w, h)).grid;
        pass.set_pipeline(&self.whole_room);
        pass.dispatch_workgroups(across as u32 / 8, down as u32 / 8, 1);
        drop(pass);
        if heard {
            enc.copy_buffer_to_buffer(&state.kept, WORD_AT, &state.word.buffer, 0, 2 * WORD);
            state.word.of = Some(Run { number: state.runs, way, time_ns, view });
        }
        if follows != 2 {
            state.stood = now;
            if let Some(turn) = state.second.turn(now, effort, state.way_up.claim()) {
                state.shown = Some(Shown::new(gpu, enc, state, turn, cells((w, h))));
            }
        }
    }

    /// Runs a made up picture on the card and on the processor: an odd driver must not decide what is shown of a room.
    fn check(&self, gpu: &Gpu) -> Result<std::time::Duration, String> {
        let (w, h) = (WIDTH as u32, HEIGHT as u32);
        let (luma, blue, red) = check_picture();
        let planes = [(&luma, w, h), (&blue, w / 2, h / 2), (&red, w / 2, h / 2)].map(|(data, w, h)| {
            let texture = gpu.texture(w, h, wgpu::TextureFormat::R8Unorm);
            gpu.write_plane(&texture, data, w);
            texture
        });
        let mut state = PersonState { aware: false, ..self.state(gpu, (w, h)) };
        let size = (PIXELS * 4) as u64;
        let read = gpu.device.create_buffer(&wgpu::BufferDescriptor { label: Some("person check"), size, usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
        let mut best = std::time::Duration::MAX;
        for _ in 0..4 {
            let mut enc = gpu.device.create_command_encoder(&Default::default());
            self.find(gpu, &mut enc, &mut state, &planes, (w, h), 0, (&PersonCut::default(), 0));
            enc.copy_buffer_to_buffer(&self.data, (Net::shared().answer * 16) as u64, &read, 0, size);
            let began = std::time::Instant::now();
            let index = gpu.submit([enc.finish()]);
            gpu.wait_for(index, &|| false)?;
            best = best.min(began.elapsed());
        }
        gpu.give_back(planes);
        read.slice(..).map_async(wgpu::MapMode::Read, |_| {});
        gpu.device.poll(wgpu::PollType::wait_indefinitely()).map_err(|e| e.to_string())?;
        let given: Vec<f32> = read.slice(..).get_mapped_range().map_err(|e| e.to_string())?.as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes(*b)).collect();
        let mut runner = Runner::default();
        runner.run(&check_colours(&luma, &blue, &red), &[], (WIDTH, HEIGHT));
        let wanted = runner.answer();
        let sure = |v: f32| 1.0 / (1.0 + (-v).exp());
        let off = given.iter().zip(wanted).map(|(a, b)| (sure(*a) - sure(*b)).abs()).sum::<f32>() / PIXELS as f32;
        if off.is_nan() || off > FARTHEST {
            return Err(format!("the card's answer is {off} off"));
        }
        Ok(best)
    }
}

/// Soft blobs of colour, so every layer has something to do.
fn check_picture() -> (Vec<u8>, Vec<u8>, Vec<u8>) {
    let wave = |w: usize, h: usize, a: f32, b: f32, reach: f32| (0..w * h).map(|i| {
        let (x, y) = ((i % w) as f32 / w as f32, (i / w) as f32 / h as f32);
        (128.0 + reach * ((x * a).sin() * (y * b).cos())) as u8
    }).collect::<Vec<u8>>();
    (wave(WIDTH, HEIGHT, 9.0, 7.0, 90.0), wave(WIDTH / 2, HEIGHT / 2, 5.0, 3.0, 30.0), wave(WIDTH / 2, HEIGHT / 2, 4.0, 6.0, 30.0))
}

/// The same picture as the processor gets it: chroma read between its samples as the card does.
fn check_colours(luma: &[u8], blue: &[u8], red: &[u8]) -> Vec<u8> {
    let up = |plane: &[u8]| telescope_core::image::resize_linear_fixed(plane, WIDTH / 2, HEIGHT / 2, 1, WIDTH, HEIGHT);
    let (blue, red) = (up(blue), up(red));
    luma.iter().zip(blue.iter().zip(&red)).flat_map(|(&y, (&u, &v))| {
        let (c, u, v) = (1.164383 * (f32::from(y) - 16.0), f32::from(u) - 128.0, f32::from(v) - 128.0);
        [c + 1.596027 * v, c - 0.391762 * u - 0.812968 * v, c + 2.017232 * u].map(|v| v.round().clamp(0.0, 255.0) as u8)
    }).collect()
}

/// The card's kit, made on a thread of its own the first time it is asked for: None while that goes on.
pub(super) fn kit(gpu: &Arc<Gpu>) -> Option<&Kit> {
    static ASKED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    if let Some(kit) = gpu.person_kit.get() {
        return Some(kit);
    }
    // Once a card: a lost one is another card with another number
    if ASKED.swap(gpu.serial + 1, std::sync::atomic::Ordering::SeqCst) != gpu.serial + 1 {
        let making = gpu.clone();
        let made = std::thread::Builder::new().name("person-kit".into()).spawn(move || drop(making.person_kit.set(make(&making))));
        if made.is_err() {
            let _ = gpu.person_kit.set(Kit::Refused);
        }
    }
    gpu.person_kit.get()
}

fn make(gpu: &Gpu) -> Kit {
    let began = std::time::Instant::now();
    match gpu.guarded("building the person cutout", || checked(gpu)) {
        Ok((kit, took)) => {
            log::info!("People are found on the graphics card, {:.1} ms a picture (ready after {} ms)", took.as_secs_f64() * 1e3, began.elapsed().as_millis());
            Kit::Ready(Box::new(kit))
        }
        Err(why) => {
            log::info!("People are found on the processor: {why}");
            Kit::Refused
        }
    }
}

/// The kit and how long it takes for one picture, once it has shown that it gets it right.
fn checked(gpu: &Gpu) -> Result<(PersonKit, std::time::Duration), String> {
    let mut kit = gpu.scoped(|| PersonKit::build(gpu))??;
    let took = gpu.scoped(|| kit.check(gpu))??;
    if took > SLOWEST {
        return Err(format!("the card needs {:.1} ms a picture", took.as_secs_f64() * 1e3));
    }
    kit.took = took;
    Ok((kit, took))
}

pub(super) type KitCell = OnceLock<Kit>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_card_that_can_run_it_says_what_the_processor_says() {
        let Some(gpu) = Gpu::shared().filter(|gpu| !gpu.is_software() && able(&gpu.device.limits(), Net::shared())) else {
            eprintln!("no graphics card here that finds people: skipped");
            return;
        };
        let kit = gpu.scoped(|| PersonKit::build(&gpu)).unwrap().unwrap();
        let took = gpu.scoped(|| kit.check(&gpu)).unwrap().unwrap();
        eprintln!("{}: {:.2} ms a picture", gpu.adapter_name, took.as_secs_f64() * 1e3);
    }

    /// Runs on a card that is software too, so the checks on Windows try every entry with its shader compiler.
    #[test]
    fn every_entry_compiles() {
        let Some(gpu) = Gpu::shared().filter(|gpu| able(&gpu.device.limits(), Net::shared())) else { return eprintln!("no graphics card here with the room for it: skipped") };
        let began = std::time::Instant::now();
        let made = Made::new(&gpu).unwrap();
        eprintln!("{}: {} ms", gpu.adapter_name, began.elapsed().as_millis());
        assert_eq!(made.pipelines.len(), SHADER.matches("@compute").count(), "ENTRIES lacks one");
    }

    /// A dark figure in front of a bright wall, 1280 x 720, and a lamp that is on or off.
    fn figure(lamp: bool) -> [(Vec<u8>, u32, u32); 3] {
        let (w, h) = (1280, 720);
        let luma = (0..w * h).map(|i| {
            let (x, y) = ((i % w) as f32 / w as f32, (i / w) as f32 / h as f32);
            let side = x - 0.5;
            let figure = side * side * 40.0 + (y - 1.0) * (y - 1.0) * 4.0 < 1.0 || side * side * 90.0 + (y - 0.35) * (y - 0.35) * 30.0 < 1.0;
            if figure { 60 } else if lamp && x < 0.2 && y < 0.3 { 230 } else { 180 }
        }).collect();
        [(luma, 1280, 720), (vec![128; w * h / 4], 640, 360), (vec![128; w * h / 4], 640, 360)]
    }

    /// Shows a stream one more picture. Gives how much person its left and its right half have in the last answer, and how much of the left half's room is known.
    fn shown(gpu: &Gpu, kit: &PersonKit, state: &mut PersonState, number: u64, lamp: bool) -> [f32; 3] {
        let planes = figure(lamp).map(|(data, w, h)| {
            let texture = gpu.texture(w, h, wgpu::TextureFormat::R8Unorm);
            gpu.write_plane(&texture, &data, w);
            texture
        });
        let size = STANDS;
        let read = gpu.device.create_buffer(&wgpu::BufferDescriptor { label: None, size, usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
        let mut enc = gpu.device.create_command_encoder(&Default::default());
        kit.find(gpu, &mut enc, state, &planes, (1280, 720), number * 33_333_333, (&PersonCut::default(), 0));
        enc.copy_buffer_to_buffer(&state.kept, 0, &read, 0, size);
        gpu.wait_for(gpu.submit([enc.finish()]), &|| false).unwrap();
        read.slice(..).map_async(wgpu::MapMode::Read, |_| {});
        gpu.device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        let bytes = read.slice(..).get_mapped_range().unwrap();
        let last = |i: usize| f32::from_le_bytes(bytes.as_chunks::<16>().0[i][12..].try_into().unwrap());
        let ((gw, gh), at, (rw, rh)) = (state.view.grid, state.view.at, room_size((1280, 720)));
        let mut sums = [0.0; 3];
        for i in 0..gw * gh {
            let x = at.x + (i % gw) as f32 / gw as f32 * at.w;
            sums[usize::from(x > 0.5)] += last(state.turn as usize * PIXELS + i);
        }
        let room = (STANDS as usize - 4 * PIXELS * 16) / 16;
        sums[2] = (0..rw * rh).filter(|i| i % rw < rw / 2 && last(room + i) > 6.0).count() as f32 / (rw * rh / 2) as f32;
        sums
    }

    #[test]
    fn what_a_second_look_says_changes_what_the_card_remembers() {
        use telescope_core::second_look::Said;
        let Some(gpu) = Gpu::shared().filter(|gpu| !gpu.is_software() && able(&gpu.device.limits(), Net::shared())) else {
            eprintln!("no graphics card here that finds people: skipped");
            return;
        };
        let kit = gpu.scoped(|| PersonKit::build(&gpu)).unwrap().unwrap();
        let mut state = PersonState { aware: false, ..kit.state(&gpu, (1280, 720)) };
        let next = |state: &mut PersonState, number: u64, lamp: bool| {
            state.second.rest();
            shown(&gpu, &kit, state, number, lamp)
        };
        let left = || Some((0..480 * 270).map(|i| u8::from(i % 480 < 240)).collect());
        let before = (0..4).map(|n| next(&mut state, n, false)).last().unwrap();
        assert!(before[0] > 1000.0 && before[1] > 1000.0 && before[2] < 0.95, "{before:?}");
        // Everything moved after a look this long ago, so it changes nothing
        state.second.has_said(Said { at: -1.0, nobody: true, gone: left() });
        assert_eq!(next(&mut state, 4, false), before);
        state.second.has_said(Said { at: 0.13, nobody: false, gone: left() });
        let after = next(&mut state, 5, false);
        assert!(after[0] < 1.0 && (after[1] - before[1]).abs() < 50.0 && after[2] > 0.99, "{after:?}");
        // Where someone may be again nothing is known of the room
        state.second.has_said(Said { at: 0.16, nobody: false, gone: left().map(|gone: Vec<u8>| gone.iter().map(|g| 2 * g).collect()) });
        let again = next(&mut state, 6, false);
        assert!(again[2] < 0.01, "{again:?}");
        // Nobody is there from the picture after until something moves
        state.second.has_said(Said { at: 0.19, nobody: true, gone: None });
        next(&mut state, 7, false);
        assert_eq!(next(&mut state, 8, false)[..2], [0.0; 2]);
        next(&mut state, 9, true);
        assert!(next(&mut state, 10, true)[1] > 1000.0);
    }

    #[test]
    fn what_a_second_look_says_goes_up_as_eight_places_a_number() {
        let gone: Vec<u8> = (0..4 * 240 * 135).map(|i| if i > 100_000 { 2 } else { i as u8 % 3 }).collect();
        let sent = packed(&gone);
        assert_eq!(sent.len(), let_go_bytes((240, 135)));
        let read = |i: usize| f32::from_le_bytes(sent.as_chunks::<4>().0[i / PLACES]) as u32 >> (2 * (i % PLACES)) & 3;
        assert!(gone.iter().enumerate().all(|(i, g)| read(i) == u32::from(*g)));
    }

    #[test]
    fn the_sums_of_every_shape_have_room() {
        let net = Net::shared();
        for (w, h) in SHAPES {
            let layers: Vec<Layer> = net.layers.iter().map(|l| l.shaped(w, h)).collect();
            let last = sums(&layers, 0).values().copied().max().unwrap();
            assert!(last + 2 * (w / 2).div_ceil(8) * (h / 2).div_ceil(8) <= sums_room(net), "{w} x {h}: {last} of {}", sums_room(net));
        }
    }

    #[test]
    fn a_slow_card_or_a_late_app_lets_the_model_leave_every_second_picture_out() {
        let Some(gpu) = Gpu::shared().filter(|gpu| !gpu.is_software() && able(&gpu.device.limits(), Net::shared())) else {
            eprintln!("no graphics card here that finds people: skipped");
            return;
        };
        let mut kit = gpu.scoped(|| PersonKit::build(&gpu)).unwrap().unwrap();
        let planes = [(64, 36), (32, 18), (32, 18)].map(|(w, h)| gpu.texture(w, h, wgpu::TextureFormat::R8Unorm));
        for (took, apart, effort, wanted) in [(5, 33, 0, [false; 4]), (5, 16, 0, [false, true, false, true]), (1, 33, 1, [false, true, false, true]), (9, 300, 1, [false; 4])] {
            kit.took = std::time::Duration::from_millis(took);
            let mut state = kit.state(&gpu, (64, 36));
            let skipped = [1, 2, 3, 4].map(|n| {
                let mut enc = gpu.device.create_command_encoder(&Default::default());
                kit.find(&gpu, &mut enc, &mut state, &planes, (64, 36), n * apart * 1_000_000, (&PersonCut::default(), effort));
                state.skipped
            });
            assert_eq!(skipped, wanted, "{took} ms a picture, {apart} ms apart, effort {effort}");
        }
    }
}
