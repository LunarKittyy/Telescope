//! Neighbouring steps drawn as one shader (core::shader::join). A step that can share waits on the held picture until something needs the picture as it is
//! then. The joined shader is built on a thread, and until it's ready the steps are drawn one by one as they were.

use super::*;
use telescope_core::shader::{join, StepKind};

/// Joined shaders kept, counting each different run of steps.
const KEPT: usize = 32;

/// A step recorded for later on a held picture.
pub(super) struct Waiting {
    built: Built,
    sizes: Vec<(u32, u32)>,
    mask: Option<wgpu::TextureView>,
    time: f32,
}

/// What the picture is wanted as.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Want {
    Rgba,
    Planes,
}

#[derive(PartialEq, Eq, Hash, Clone)]
struct Key {
    steps: Vec<u64>,
    source: join::Source,
    want: Want,
}

struct Joined {
    frame: wgpu::BindGroupLayout,
    steps: Option<wgpu::BindGroupLayout>,
    bound: Vec<join::Bound>,
    passes: Vec<Vec<wgpu::RenderPipeline>>,
    /// RGBA, or RGBA and brightness, or brightness and then the colour planes where the steps touch those.
    draws: Vec<wgpu::RenderPipeline>,
}

#[derive(Default)]
struct Shaders {
    made: HashMap<Key, Option<Arc<Joined>>>,
    building: usize,
}

/// The joined shaders of one card.
#[derive(Default)]
pub(super) struct Joins(Arc<(Mutex<Shaders>, std::sync::Condvar)>);

impl Joins {
    /// The shader for these steps, asked for on a thread the first time; None while there's none.
    fn get(&self, gpu: &Gpu, key: &Key, parts: &[Arc<join::Part>]) -> Option<Arc<Joined>> {
        let mut shaders = self.0.0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(made) = shaders.made.get(key) {
            return made.clone();
        }
        // Moving through many looks: the ones in use come back a few pictures later
        if shaders.made.len() >= KEPT {
            shaders.made.clear();
        }
        shaders.made.insert(key.clone(), None);
        shaders.building += 1;
        let (device, frames, key, parts) = (gpu.device.clone(), self.0.clone(), key.clone(), parts.to_vec());
        let done = move |made: Option<Arc<Joined>>, key: Key| {
            let mut shaders = frames.0.lock().unwrap_or_else(|e| e.into_inner());
            shaders.made.insert(key, made);
            shaders.building -= 1;
            frames.1.notify_all();
        };
        let failed = (done.clone(), key.clone());
        let started = std::thread::Builder::new().name("join-shaders".into()).spawn(move || {
            let made = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| make(&device, &key, &parts))).unwrap_or_else(|_| Err("it panicked".into()));
            if let Err(why) = &made {
                log::warn!("Effects are drawn one by one, a joined shader didn't build: {why}");
            }
            done(made.ok().map(Arc::new), key);
        });
        if started.is_err() {
            drop(shaders);
            failed.0(None, failed.1);
        }
        None
    }

    /// Waits until nothing is being built.
    pub(super) fn settle(&self) {
        let shaders = self.0.0.lock().unwrap_or_else(|e| e.into_inner());
        drop(self.0.1.wait_while(shaders, |s| s.building > 0).unwrap_or_else(|e| e.into_inner()));
    }
}

fn make(device: &wgpu::Device, key: &Key, parts: &[Arc<join::Part>]) -> Result<Joined, String> {
    let parts: Vec<&join::Part> = parts.iter().map(Arc::as_ref).collect();
    let src = join::module(&parts, key.source);
    validate(&src)?;
    let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("joined"), source: wgpu::ShaderSource::Wgsl(src.into()) });
    let planes = if key.source == join::Source::Rgba { 1 } else { 3 };
    let mut entries = vec![sampler_entry(join::SAMPLER), uniform_entry(join::FRAME), tex_entry(join::MASK)];
    entries.extend(join::SOURCE.iter().take(planes).map(|b| tex_entry(*b)));
    let frame = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some("joined frame"), entries: &entries });
    let bound = join::bindings(&parts);
    let entries: Vec<_> = bound.iter().enumerate().map(|(i, b)| if matches!(b, join::Bound::Params(_)) { uniform_entry(i as u32) } else { tex_entry(i as u32) }).collect();
    let steps = (!entries.is_empty()).then(|| device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some("joined steps"), entries: &entries }));
    let groups: Vec<_> = [Some(&frame)].into_iter().chain(steps.as_ref().map(Some)).collect();
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some("joined"), bind_group_layouts: &groups, immediate_size: 0 });
    let pipeline = |entry: &str, targets: &[wgpu::TextureFormat]| pipeline_on(device, "joined", &layout, &module, (shader::VERTEX_ENTRY, entry), targets);
    let passes = parts.iter().enumerate().map(|(k, p)| p.passes.iter().enumerate().map(|(i, kind)| pipeline(&join::pass_entry(k, i), &[pass_format(*kind)])).collect()).collect();
    const PLANE: wgpu::TextureFormat = wgpu::TextureFormat::R8Unorm;
    let draws = match key.want {
        Want::Rgba => vec![pipeline(join::DRAW_RGBA, &[WORK])],
        Want::Planes if parts[0].kind == StepKind::Effect => vec![pipeline(join::DRAW_RGBA_Y, &[WORK, PLANE])],
        Want::Planes if join::only_light(&parts, key.source) => vec![pipeline(join::DRAW_Y, &[PLANE])],
        Want::Planes => vec![pipeline(join::DRAW_Y, &[PLANE]), pipeline(join::DRAW_UV, &[PLANE, PLANE])],
    };
    if let Some(e) = pollster::block_on(scope.pop()) {
        return Err(e.to_string());
    }
    Ok(Joined { frame, steps, bound, passes, draws })
}

impl ShaderSlot {
    /// This step as one that can wait to share a shader, None when it has to be drawn on its own.
    pub(super) fn waiting(&self, held: &Held, time: f32, mask: Option<&MaskPlane>) -> Option<Waiting> {
        let Some(Ok(built)) = &self.built else { return None };
        built.part.as_ref()?;
        let sizes = (0..built.passes.len()).map(|k| shader::pass_size(&self.step.uniforms, k, held.width, held.height)).collect();
        #[cfg(test)]
        self.draws.fetch_add(1, Ordering::Relaxed);
        Some(Waiting { built: built.clone(), sizes, mask: mask.filter(|_| self.wants_mask).map(|m| m.view.clone()), time })
    }
}

impl Waiting {
    fn part(&self) -> &Arc<join::Part> {
        &self.built.part.as_ref().unwrap().1
    }
}

impl Gpu {
    /// Waits for the shaders being built on threads, so none is still at it when the process closes the card.
    pub fn settle_joins(&self) {
        self.joins.settle();
    }

    /// Adds a step to the ones waiting on the held picture, drawing those first when it can't share their shader.
    pub(super) fn wait_with(&self, held: &mut Held, step: Waiting) {
        if let Some(first) = held.waiting.first() {
            let part = step.part();
            let limits = self.device.limits();
            let all = || held.waiting.iter().chain([&step]);
            let textures: usize = all().map(|w| w.part().textures.len() + w.part().passes.len()).sum();
            let masks: Vec<_> = all().filter_map(|w| w.mask.as_ref()).collect();
            let fits = !part.around
                // Its passes would each work out the whole effect again
                && !(first.part().kind == StepKind::Effect && !part.passes.is_empty())
                && textures + 4 <= limits.max_sampled_textures_per_shader_stage as usize
                && held.waiting.len() + 2 <= limits.max_uniform_buffers_per_shader_stage as usize
                && masks.windows(2).all(|m| m[0] == m[1]);
            if !fits {
                let want = if part.kind == StepKind::Light { Want::Planes } else { Want::Rgba };
                self.draw_waiting(held, want);
            }
        }
        held.waiting.push(step);
    }

    /// Draws the steps waiting on the held picture, which is up to date after it: as planes if they are wanted and it is an I420 one, else as RGBA.
    pub(super) fn draw_waiting(&self, held: &mut Held, want: Want) {
        let steps = std::mem::take(&mut held.waiting);
        let Some(first) = steps.first() else { return };
        let want = if held.format == PixelFormat::I420 { want } else { Want::Rgba };
        let source = match &held.planes {
            Some(_) if !first.part().many => if held.block_chroma { join::Source::Blocks } else { join::Source::Planes },
            _ => join::Source::Rgba,
        };
        let mask = steps.iter().find_map(|s| s.mask.clone());
        let info = self.uniform(&shader::frame_uniform(held.width, held.height, first.time, held.number, mask.is_some(), false));
        let key = Key { steps: steps.iter().map(|s| s.built.part.as_ref().unwrap().0).collect(), source, want };
        let parts: Vec<_> = steps.iter().map(|s| s.part().clone()).collect();
        match self.joins.get(self, &key, &parts) {
            Some(joined) => self.draw_joined(held, &steps, &joined, &key, &info, mask.as_ref()),
            None => steps.iter().for_each(|s| self.draw_single(held, s, &info)),
        }
    }

    fn draw_single(&self, held: &mut Held, step: &Waiting, info: &wgpu::Buffer) {
        let a = self.ensure_rgba(held);
        held.used.extend(held.planes.take().into_iter().flatten());
        let b = held.b.take().unwrap_or_else(|| self.texture(held.width, held.height, WORK));
        let frame = frame_group(self, &a, info, step.mask.as_ref(), None);
        let passed = step.built.draw_passes(self, &mut held.enc, &frame, &step.sizes, None, &mut held.used);
        step.built.draw(self, &mut held.enc, &frame, None, &passed, &b);
        held.a = Some(b);
        held.b = (!held.is_lent(&a)).then_some(a);
    }

    fn draw_joined(&self, held: &mut Held, steps: &[Waiting], joined: &Joined, key: &Key, info: &wgpu::Buffer, mask: Option<&wgpu::TextureView>) {
        let view = |t: &wgpu::Texture| t.create_view(&Default::default());
        let source: Vec<wgpu::TextureView> = if key.source == join::Source::Rgba { vec![view(&self.ensure_rgba(held))] } else { held.planes.iter().flatten().map(view).collect() };
        let mut entries = vec![
            wgpu::BindGroupEntry { binding: join::SAMPLER, resource: wgpu::BindingResource::Sampler(&self.linear) },
            wgpu::BindGroupEntry { binding: join::FRAME, resource: info.as_entire_binding() },
            wgpu::BindGroupEntry { binding: join::MASK, resource: wgpu::BindingResource::TextureView(mask.unwrap_or(&self.blank)) },
        ];
        entries.extend(join::SOURCE.iter().zip(&source).map(|(b, v)| wgpu::BindGroupEntry { binding: *b, resource: wgpu::BindingResource::TextureView(v) }));
        let frame = self.device.create_bind_group(&wgpu::BindGroupDescriptor { label: Some("joined frame"), layout: &joined.frame, entries: &entries });
        let mut passed: Vec<Vec<wgpu::TextureView>> = steps.iter().map(|_| Vec::new()).collect();
        let group = |passed: &[Vec<wgpu::TextureView>]| joined.steps.as_ref().map(|layout| {
            let entries: Vec<_> = joined.bound.iter().enumerate().map(|(i, b)| wgpu::BindGroupEntry {
                binding: i as u32,
                resource: match *b {
                    join::Bound::Params(k) => steps[k].built.ubuf.as_ref().unwrap().as_entire_binding(),
                    join::Bound::Texture(k, i) => wgpu::BindingResource::TextureView(&steps[k].built.views[i]),
                    join::Bound::Pass(k, i) => wgpu::BindingResource::TextureView(passed[k].get(i).unwrap_or(&self.blank)),
                },
            }).collect();
            self.device.create_bind_group(&wgpu::BindGroupDescriptor { label: Some("joined steps"), layout, entries: &entries })
        });
        let most = self.device.limits().max_texture_dimension_2d;
        for (k, step) in steps.iter().enumerate() {
            for (i, pipeline) in joined.passes[k].iter().enumerate() {
                let (w, h) = step.sizes[i];
                let target = self.texture(w.min(most), h.min(most), step.built.passes[i].1);
                held.used.push(target.clone());
                let extras = group(&passed);
                draw(&mut held.enc, pipeline, &[&frame].into_iter().chain(&extras).collect::<Vec<_>>(), &view(&target));
                passed[k].push(view(&target));
            }
        }
        let extras = group(&passed);
        let binds: Vec<_> = [&frame].into_iter().chain(&extras).collect();
        let (w, h) = (held.width, held.height);
        let plane = |w, h| self.texture(w, h, wgpu::TextureFormat::R8Unorm);
        let old = held.a.take();
        if key.want == Want::Rgba || steps[0].part().kind == StepKind::Effect {
            let a = held.b.take().unwrap_or_else(|| self.texture(w, h, WORK));
            held.used.extend(held.planes.take().into_iter().flatten());
            if key.want == Want::Rgba {
                draw(&mut held.enc, &joined.draws[0], &binds, &view(&a));
            } else {
                let y = plane(w, h);
                draw_to(&mut held.enc, &joined.draws[0], &binds, &[&view(&a), &view(&y)]);
                let [u, v] = self.colour_planes(&mut held.enc, &a, (w, h));
                held.planes = Some([y, u, v]);
            }
            held.a = Some(a);
            held.b = old.filter(|t| !held.is_lent(t));
            return;
        }
        let y = plane(w, h);
        draw(&mut held.enc, &joined.draws[0], &binds, &view(&y));
        let before = held.planes.take();
        held.planes = Some(match (joined.draws.get(1), before) {
            (None, Some([was, u, v])) => {
                held.used.push(was);
                [y, u, v]
            }
            (pair, before) => {
                held.used.extend(before.into_iter().flatten());
                let (u, v) = (plane(chroma(w), chroma(h)), plane(chroma(w), chroma(h)));
                draw_to(&mut held.enc, pair.unwrap(), &binds, &[&view(&u), &view(&v)]);
                [y, u, v]
            }
        });
        held.used.extend(old);
    }

    /// The two colour planes of an RGBA picture, drawn in one go.
    pub(super) fn colour_planes(&self, enc: &mut wgpu::CommandEncoder, a: &wgpu::Texture, (w, h): (u32, u32)) -> [wgpu::Texture; 2] {
        let pair = [(); 2].map(|_| self.texture(chroma(w), chroma(h), wgpu::TextureFormat::R8Unorm));
        let views = pair.each_ref().map(|t| t.create_view(&Default::default()));
        let settings: [u32; 12] = [Mode::ToUv as u32, 1, w, h, 0, 0, 0, 0, 0, 0, 0, 0];
        let work = [a.create_view(&Default::default()), self.blank.clone(), self.blank.clone()];
        let bind = self.convert_group(&work, &settings);
        let pipeline = self.pair_kit.get_or_init(|| {
            let layout = self.device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some("convert"), bind_group_layouts: &[Some(&self.convert_layout)], immediate_size: 0 });
            pipeline_on(&self.device, "convert", &layout, &self.convert_module, ("vs_main", "fs_pair"), &[wgpu::TextureFormat::R8Unorm; 2])
        });
        draw_to(enc, pipeline, &[&bind], &views.each_ref());
        pair
    }
}
