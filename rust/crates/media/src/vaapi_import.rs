//! VA-API surfaces retained across decode, Vulkan import and a lazy RAM read.

use ash::vk;
use ffmpeg_sys_next as ff;
use std::collections::{HashMap, HashSet};
use std::os::fd::{BorrowedFd, OwnedFd};
use std::os::unix::fs::MetadataExt;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use telescope_core::frame::{DecodedSurface, Frame, PixelFormat};
use wgpu::hal::api::Vulkan;
use wgpu::hal::Device as _;

pub(crate) const MAX_SURFACES: usize = 3;
/// How many decoder pictures a stream may hold back at once (the same here).
pub(crate) const MAX_HELD: usize = MAX_SURFACES;
/// The decoder this module imports from.
pub(crate) const HW: crate::ffmpeg::Hw = crate::ffmpeg::Hw::Vaapi;
const R8: u32 = u32::from_le_bytes(*b"R8  ");
const GR88: u32 = u32::from_le_bytes(*b"GR88");
const INVALID_MODIFIER: u64 = (1u64 << 56) - 1;

#[derive(Default)]
pub(crate) struct Capabilities {
    nodes: HashSet<String>,
    modifiers: HashSet<(wgpu::TextureFormat, u64)>,
}

impl Capabilities {
    fn device(&mut self, node: Option<&str>, query: impl FnOnce() -> Result<(), String>) -> Result<(), String> {
        let node = node.ok_or("the decoder's render node is unknown")?;
        if !self.nodes.contains(node) {
            query()?;
            self.nodes.insert(node.to_string());
        }
        Ok(())
    }

    fn modifier(&mut self, plane: &Plane, query: impl FnOnce() -> Result<(), String>) -> Result<(), String> {
        let key = (plane.format, plane.modifier);
        if !self.modifiers.contains(&key) {
            query()?;
            self.modifiers.insert(key);
        }
        Ok(())
    }
}

#[derive(Default)]
pub(crate) struct Stream {
    disabled: AtomicBool,
    pub(crate) path: crate::transfers::PathNote,
    live: AtomicUsize,
    download: Mutex<Option<crate::ffmpeg::Codec>>,
    /// The decoder's surfaces as textures: it goes round the same few, so each is opened once.
    opened: Mutex<Option<Opened>>,
    #[cfg(test)]
    forced: Mutex<Option<&'static str>>,
}

impl Stream {
    pub(crate) fn enabled(&self) -> bool {
        !self.disabled.load(Ordering::Acquire)
    }

    pub(crate) fn disable(&self, why: &str) {
        if !self.disabled.swap(true, Ordering::AcqRel) {
            self.path.say(&format!("are copied through memory ({why})"));
        }
    }

    fn attempt<T>(&self, work: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
        if !self.enabled() {
            return Err("surface import is disabled for this stream".into());
        }
        if std::env::var_os("TELESCOPE_NO_SURFACE_IMPORT").is_some() {
            self.disable("turned off with an environment variable");
            return Err("turned off with an environment variable".into());
        }
        #[cfg(test)]
        if let Some(why) = *self.forced.lock().unwrap() {
            self.disable(why);
            return Err(why.into());
        }
        work().inspect_err(|why| self.disable(why))
    }
}

/// The surfaces of one decoder pool that a card has open.
struct Opened {
    device: wgpu::Device,
    pool: AvBuffer,
    textures: HashMap<usize, [wgpu::Texture; 2]>,
}

/// A reference that keeps a decoder pool, and so what its surface numbers mean.
struct AvBuffer(*mut ff::AVBufferRef);

// SAFETY: FFmpeg's buffer references are thread safe, and this one is only compared and freed
unsafe impl Send for AvBuffer {}

impl Drop for AvBuffer {
    fn drop(&mut self) {
        // SAFETY: made by av_buffer_ref and freed exactly once
        unsafe { ff::av_buffer_unref(&mut self.0) }
    }
}

struct AvFrame(*mut ff::AVFrame);

// SAFETY: each reference owns an AVFrame; access is serialised and FFmpeg's buffer references are thread safe.
unsafe impl Send for AvFrame {}

impl Drop for AvFrame {
    fn drop(&mut self) {
        // SAFETY: this frame was allocated or cloned by FFmpeg and is freed exactly once.
        unsafe { ff::av_frame_free(&mut self.0) }
    }
}

pub(crate) struct Surface {
    frame: Mutex<AvFrame>,
    ram: OnceLock<Frame>,
    stream: Arc<Stream>,
    node: Option<String>,
    size: (u32, u32),
    colour: u32,
}

impl std::fmt::Debug for Surface {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VaapiSurface").field("size", &self.size).field("landed", &self.ram.get().is_some()).finish()
    }
}

impl Surface {
    /// Retain the decoder's reference without mapping or downloading its pixels.
    pub(crate) unsafe fn capture(frame: *const ff::AVFrame, stream: Arc<Stream>, node: Option<String>) -> Result<Option<Arc<Self>>, String> {
        // SAFETY: the caller owns a live VA-API frame for this call; only metadata and a new FFmpeg reference are taken.
        let (size, colour, copy) = unsafe {
            if (*frame).width <= 0 || (*frame).height <= 0 || (*frame).hw_frames_ctx.is_null() {
                return Err("empty VA-API surface".into());
            }
            let ctx = &*((*(*frame).hw_frames_ctx).data as *const ff::AVHWFramesContext);
            // C's enums are read as ints: the FFmpeg that's running may have values the Rust enums don't
            let int_of = |field: *const i32| field.read();
            if int_of(std::ptr::addr_of!(ctx.sw_format).cast()) != ff::AVPixelFormat::AV_PIX_FMT_NV12 as i32 || (*frame).width % 2 != 0 || (*frame).height % 2 != 0 {
                return Err("surface import needs even-sized NV12".into());
            }
            let matrix = int_of(std::ptr::addr_of!((*frame).colorspace).cast());
            let coefficients = std::slice::from_raw_parts(ff::sws_getCoefficients(matrix), 4);
            let bt601 = std::slice::from_raw_parts(ff::sws_getCoefficients(5), 4);
            let bt709 = std::slice::from_raw_parts(ff::sws_getCoefficients(1), 4);
            let colour = if coefficients == bt601 { 0 } else if coefficients == bt709 { 16 } else { return Err("unsupported surface colour matrix".into()) }
                | if int_of(std::ptr::addr_of!((*frame).color_range).cast()) == ff::AVColorRange::AVCOL_RANGE_JPEG as i32 { 32 } else { 0 };
            if stream.live.try_update(Ordering::AcqRel, Ordering::Acquire, |n| (n < MAX_SURFACES).then_some(n + 1)).is_err() {
                return Ok(None);
            }
            (((*frame).width as u32, (*frame).height as u32), colour, ff::av_frame_clone(frame))
        };
        if copy.is_null() {
            stream.live.fetch_sub(1, Ordering::AcqRel);
            return Err("couldn't retain a VA-API surface".into());
        }
        Ok(Some(Arc::new(Self { frame: Mutex::new(AvFrame(copy)), ram: OnceLock::new(), stream, node, size, colour })))
    }

    pub(crate) fn disable(&self, why: &str) { self.stream.disable(why); }

    /// Whether the card may still take in this stream's surfaces.
    pub(crate) fn importable(&self) -> bool {
        self.stream.enabled()
    }

    pub(crate) fn colour(&self) -> u32 {
        self.colour
    }

    pub(crate) fn import(&self, device: &wgpu::Device, capabilities: &Mutex<Capabilities>) -> Result<[wgpu::Texture; 2], String> {
        self.stream.attempt(|| {
            if device.adapter_info().backend != wgpu::Backend::Vulkan {
                return Err("the pipeline uses a non-Vulkan backend".into());
            }
            if !device.features().contains(wgpu::Features::VULKAN_EXTERNAL_MEMORY_DMA_BUF) {
                return Err("Vulkan DMA-BUF extensions are unavailable on the pipeline device".into());
            }
            // SAFETY: the guard only borrows wgpu's Vulkan device and no wgpu calls are made until it is dropped.
            let hal = unsafe { device.as_hal::<Vulkan>() }.ok_or("no Vulkan device")?;
            capabilities.lock().unwrap_or_else(|e| e.into_inner()).device(self.node.as_deref(), || same_device(&hal, self.node.as_deref()))?;
            let source = self.frame.lock().unwrap_or_else(|e| e.into_inner());
            // SAFETY: the lock keeps the retained frame alive; its pool and surface number are only read
            let (pool, number) = unsafe { ((*source.0).hw_frames_ctx, (*source.0).data[3] as usize) };
            let mut opened = self.stream.opened.lock().unwrap_or_else(|e| e.into_inner());
            // SAFETY: both references are live, and the pool they lead to tells them apart
            let same = opened.as_ref().is_some_and(|o| o.device == *device && unsafe { (*o.pool.0).data == (*pool).data });
            if !same {
                *opened = None;
            }
            // SAFETY: source's lock keeps the frame alive for the call
            let finished = crate::card_wait::Picture::of(unsafe { &*source.0 }).finished();
            if finished == Some(false) {
                return Err("the card's decoder got stuck".into());
            }
            // A driver that can't be asked exports the surface again, which waits too
            if let Some(textures) = opened.as_ref().and_then(|o| o.textures.get(&number)).filter(|_| finished.is_some()) {
                return Ok(textures.clone());
            }
            // SAFETY: the mapping is private and its source reference stays locked and alive until import has finished.
            let mapped = unsafe {
                let mapped = AvFrame(ff::av_frame_alloc());
                if mapped.0.is_null() {
                    return Err("couldn't allocate the DRM mapping".into());
                }
                (*mapped.0).format = ff::AVPixelFormat::AV_PIX_FMT_DRM_PRIME as i32;
                // AV_HWFRAME_MAP_READ makes FFmpeg call vaSyncSurface before exporting separate DRM layers.
                let result = ff::av_hwframe_map(mapped.0, source.0, ff::AV_HWFRAME_MAP_READ as i32 | ff::AV_HWFRAME_MAP_DIRECT as i32);
                if result < 0 || (*mapped.0).data[0].is_null() {
                    return Err(format!("couldn't map the VA-API surface to DRM_PRIME: {}", crate::ffmpeg::err_text(result)));
                }
                mapped
            };
            // SAFETY: FFmpeg owns an AVDRMFrameDescriptor at data[0] for this live DRM_PRIME mapping.
            let descriptor = unsafe { &*((*mapped.0).data[0] as *const ff::AVDRMFrameDescriptor) };
            let layouts = layouts(descriptor, self.size)?;
            let mut textures = Vec::with_capacity(2);
            for plane in layouts {
                let imported = (|| {
                    capabilities.lock().unwrap_or_else(|e| e.into_inner()).modifier(&plane, || modifier_supported(&hal, &plane))?;
                    // SAFETY: descriptor validation checked the object index and fd; the live mapping owns this fd during duplication.
                    let fd: OwnedFd = unsafe { BorrowedFd::borrow_raw(plane.fd) }.try_clone_to_owned().map_err(|e| e.to_string())?;
                    let desc = wgpu::hal::TextureDescriptor {
                        label: Some("VA-API plane"),
                        size: wgpu::Extent3d { width: plane.width, height: plane.height, depth_or_array_layers: 1 },
                        mip_level_count: 1, sample_count: 1, dimension: wgpu::TextureDimension::D2,
                        format: plane.format, usage: wgpu::TextureUses::RESOURCE | wgpu::TextureUses::COPY_SRC,
                        memory_flags: wgpu::hal::MemoryFlags::empty(), view_formats: Vec::new(),
                    };
                    // SAFETY: the checked single-plane layout and modifier describe this duplicated DMA-BUF; hal consumes its fd.
                    let imported = unsafe { hal.texture_from_dmabuf_fd(fd, &desc, plane.modifier, plane.pitch, plane.offset) }.map_err(|e| e.to_string())?;
                    Ok((imported, desc.size, plane.format))
                })();
                match imported {
                    Ok(texture) => textures.push(texture),
                    Err(why) => {
                        for (texture, _, _) in textures {
                            // SAFETY: a previous plane was imported by this device but has not been wrapped or submitted.
                            unsafe { hal.destroy_texture(texture) };
                        }
                        return Err(why);
                    }
                }
            }
            drop(hal);
            let textures: Vec<_> = textures.into_iter().map(|(texture, size, format)| {
                let desc = wgpu::TextureDescriptor {
                    label: Some("VA-API plane"), size, mip_level_count: 1, sample_count: 1,
                    dimension: wgpu::TextureDimension::D2, format, usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_SRC, view_formats: &[],
                };
                // SAFETY: the image belongs to this device and matches desc; external DMA-BUF contents use GENERAL, acquired before sampling.
                unsafe { device.create_texture_from_hal::<Vulkan>(texture, &desc, wgpu::TextureUses::RESOURCE | wgpu::TextureUses::COPY_SRC) }
            }).collect();
            self.stream.path.say("stay on the card");
            let textures: [wgpu::Texture; 2] = textures.try_into().unwrap_or_else(|_| unreachable!());
            // SAFETY: the pool's reference is live, and the new one is freed by AvBuffer
            let opened = opened.get_or_insert_with(|| Opened { device: device.clone(), pool: AvBuffer(unsafe { ff::av_buffer_ref(pool) }), textures: HashMap::new() });
            opened.textures.insert(number, textures.clone());
            Ok(textures)
        })
    }

    /// Acquire or release external queue ownership; EXTERNAL because wgpu doesn't enable VK_EXT_queue_family_foreign.
    /// A new import starts UNDEFINED and goes to the GENERAL layout wgpu tracks it in; after the convert pass wgpu has left it SHADER_READ_ONLY_OPTIMAL.
    pub(crate) fn ownership(device: &wgpu::Device, enc: &mut wgpu::CommandEncoder, textures: &[wgpu::Texture; 2], acquire: bool) -> Result<(), String> {
        // SAFETY: all handles remain borrowed for the call; this encoder exclusively records the barriers outside any render pass.
        unsafe {
            let hal = device.as_hal::<Vulkan>().ok_or("no Vulkan device")?;
            let mut barriers = Vec::with_capacity(2);
            for texture in textures {
                let texture = texture.as_hal::<Vulkan>().ok_or("no Vulkan texture")?;
                barriers.push(vk::ImageMemoryBarrier::default()
                    .image(texture.raw_handle())
                    .subresource_range(vk::ImageSubresourceRange::default().aspect_mask(vk::ImageAspectFlags::COLOR).level_count(1).layer_count(1))
                    .old_layout(if acquire { vk::ImageLayout::UNDEFINED } else { vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL })
                    .new_layout(vk::ImageLayout::GENERAL)
                    .src_queue_family_index(if acquire { vk::QUEUE_FAMILY_EXTERNAL } else { hal.queue_family_index() })
                    .dst_queue_family_index(if acquire { hal.queue_family_index() } else { vk::QUEUE_FAMILY_EXTERNAL })
                    .src_access_mask(if acquire { vk::AccessFlags::empty() } else { vk::AccessFlags::SHADER_READ })
                    .dst_access_mask(if acquire { vk::AccessFlags::SHADER_READ } else { vk::AccessFlags::empty() }));
            }
            enc.as_hal_mut::<Vulkan, _, _>(|encoder| {
                let encoder = encoder.ok_or("no Vulkan command encoder")?;
                hal.raw_device().cmd_pipeline_barrier(encoder.raw_handle(),
                    if acquire { vk::PipelineStageFlags::TOP_OF_PIPE } else { vk::PipelineStageFlags::FRAGMENT_SHADER | vk::PipelineStageFlags::COMPUTE_SHADER },
                    if acquire { vk::PipelineStageFlags::FRAGMENT_SHADER | vk::PipelineStageFlags::COMPUTE_SHADER } else { vk::PipelineStageFlags::BOTTOM_OF_PIPE },
                    vk::DependencyFlags::empty(), &[], &[], &barriers);
                Ok(())
            })
        }
    }
}

impl DecodedSurface for Surface {
    fn ram(&self) -> &Frame {
        self.ram.get_or_init(|| {
            let source = self.frame.lock().unwrap_or_else(|e| e.into_inner());
            let mut download = self.stream.download.lock().unwrap_or_else(|e| e.into_inner());
            let mut failed = String::new();
            // A second try with a fresh download decoder before the picture is given up on
            for _ in 0..2 {
                let tried = (|| {
                    if download.is_none() {
                        *download = Some(crate::ffmpeg::Codec::h264(None).map_err(|e| format!("{e:?}"))?);
                    }
                    // SAFETY: source's lock keeps the retained frame alive and unchanged
                    unsafe { download.as_mut().unwrap().download_surface(source.0) }.map_err(|e| format!("{e:?}"))
                })();
                match tried {
                    Ok(frame) => return frame,
                    Err(why) => {
                        *download = None;
                        failed = why;
                    }
                }
            }
            self.stream.disable(&failed);
            let (w, h) = self.size;
            Frame::dark(w, h, PixelFormat::I420)
        })
    }

    fn as_any(&self) -> &dyn std::any::Any { self }
}

impl Drop for Surface {
    fn drop(&mut self) { self.stream.live.fetch_sub(1, Ordering::AcqRel); }
}

struct Plane {
    fd: i32,
    offset: u64,
    pitch: u64,
    modifier: u64,
    width: u32,
    height: u32,
    format: wgpu::TextureFormat,
}

fn layouts(desc: &ff::AVDRMFrameDescriptor, (w, h): (u32, u32)) -> Result<[Plane; 2], String> {
    if desc.nb_layers != 2 || !(1..=4).contains(&desc.nb_objects) {
        return Err("DRM export is not two separate NV12 layers".into());
    }
    let mut result = Vec::new();
    for (i, (fourcc, format, width, height, bytes)) in [(R8, wgpu::TextureFormat::R8Unorm, w, h, 1u64), (GR88, wgpu::TextureFormat::Rg8Unorm, w / 2, h / 2, 2)].into_iter().enumerate() {
        let layer = &desc.layers[i];
        if layer.format != fourcc || layer.nb_planes != 1 {
            return Err("DRM layer has an unsupported format or auxiliary modifier planes".into());
        }
        let plane = &layer.planes[0];
        if !(0..desc.nb_objects).contains(&plane.object_index) || plane.offset < 0 || plane.pitch <= 0 {
            return Err("invalid DRM plane layout".into());
        }
        let object = &desc.objects[plane.object_index as usize];
        let (offset, pitch) = (plane.offset as u64, plane.pitch as u64);
        let end = pitch.checked_mul(height.saturating_sub(1) as u64).and_then(|v| v.checked_add(offset)).and_then(|v| v.checked_add(width as u64 * bytes));
        if object.fd < 0 || object.format_modifier == INVALID_MODIFIER || pitch < width as u64 * bytes || end.is_none_or(|v| v > object.size as u64) {
            return Err("invalid DMA-BUF size, fd or modifier".into());
        }
        result.push(Plane { fd: object.fd, offset, pitch, modifier: object.format_modifier, width, height, format });
    }
    Ok(result.try_into().unwrap_or_else(|_| unreachable!()))
}

fn same_device(hal: &wgpu::hal::vulkan::Device, node: Option<&str>) -> Result<(), String> {
    let node = node.ok_or("the decoder's render node is unknown")?;
    let node = std::fs::metadata(node).map_err(|e| e.to_string())?;
    let instance = hal.shared_instance().raw_instance();
    // SAFETY: the physical device belongs to this live instance; only its supported properties are queried.
    unsafe {
        let extensions = instance.enumerate_device_extension_properties(hal.raw_physical_device()).map_err(|e| e.to_string())?;
        if !extensions.iter().any(|e| std::ffi::CStr::from_ptr(e.extension_name.as_ptr()) == ash::ext::physical_device_drm::NAME) {
            return Err("Vulkan cannot identify the pipeline's DRM render node".into());
        }
        let mut drm = vk::PhysicalDeviceDrmPropertiesEXT::default();
        let mut properties = vk::PhysicalDeviceProperties2::default().push_next(&mut drm);
        instance.get_physical_device_properties2(hal.raw_physical_device(), &mut properties);
        if drm.has_render == 0 || drm.render_major != libc::major(node.rdev()) as i64 || drm.render_minor != libc::minor(node.rdev()) as i64 {
            return Err("the decoder and pipeline use different cards".into());
        }
    }
    Ok(())
}

fn modifier_supported(hal: &wgpu::hal::vulkan::Device, plane: &Plane) -> Result<(), String> {
    let format = match plane.format { wgpu::TextureFormat::R8Unorm => vk::Format::R8_UNORM, _ => vk::Format::R8G8_UNORM };
    let instance = hal.shared_instance().raw_instance();
    // SAFETY: output arrays live across each query, the count is bounded, and the image description matches the hal importer.
    unsafe {
        let mut list = vk::DrmFormatModifierPropertiesListEXT::default();
        let mut props = vk::FormatProperties2::default().push_next(&mut list);
        instance.get_physical_device_format_properties2(hal.raw_physical_device(), format, &mut props);
        if list.drm_format_modifier_count > 4096 {
            return Err("too many DRM modifiers".into());
        }
        let mut entries = vec![vk::DrmFormatModifierPropertiesEXT::default(); list.drm_format_modifier_count as usize];
        let mut list = vk::DrmFormatModifierPropertiesListEXT::default().drm_format_modifier_properties(&mut entries);
        let mut props = vk::FormatProperties2::default().push_next(&mut list);
        instance.get_physical_device_format_properties2(hal.raw_physical_device(), format, &mut props);
        let needed = vk::FormatFeatureFlags::SAMPLED_IMAGE | vk::FormatFeatureFlags::SAMPLED_IMAGE_FILTER_LINEAR | vk::FormatFeatureFlags::TRANSFER_SRC;
        if !entries.iter().any(|p| p.drm_format_modifier == plane.modifier && p.drm_format_modifier_plane_count == 1 && p.drm_format_modifier_tiling_features.contains(needed)) {
            return Err("Vulkan refused the DRM modifier for sampling".into());
        }
        let mut external = vk::PhysicalDeviceExternalImageFormatInfo::default().handle_type(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT);
        let mut modifier = vk::PhysicalDeviceImageDrmFormatModifierInfoEXT::default().drm_format_modifier(plane.modifier).sharing_mode(vk::SharingMode::EXCLUSIVE);
        let info = vk::PhysicalDeviceImageFormatInfo2::default().format(format).ty(vk::ImageType::TYPE_2D).tiling(vk::ImageTiling::DRM_FORMAT_MODIFIER_EXT)
            .usage(vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_SRC).push_next(&mut external).push_next(&mut modifier);
        let mut external = vk::ExternalImageFormatProperties::default();
        let mut properties = vk::ImageFormatProperties2::default().push_next(&mut external);
        instance.get_physical_device_image_format_properties2(hal.raw_physical_device(), &info, &mut properties).map_err(|e| e.to_string())?;
        if !external.external_memory_properties.external_memory_features.contains(vk::ExternalMemoryFeatureFlags::IMPORTABLE) {
            return Err("DRM modifier memory is not importable".into());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use telescope_core::h264::Standard;
    use crate::ffmpeg::{Codec, Hw};
    use crate::gpu::Gpu;
    use crate::testenc;

    #[test]
    fn import_errors_disable_only_that_stream_and_are_not_retried() {
        for reason in ["non-Vulkan backend", "missing extension", "device mismatch", "map failure", "modifier refused"] {
            let stream = Stream::default();
            *stream.forced.lock().unwrap() = Some(reason);
            assert!(stream.attempt(|| Ok(())).is_err());
            *stream.forced.lock().unwrap() = None;
            let mut tried = false;
            assert!(stream.attempt(|| { tried = true; Ok(()) }).is_err());
            assert!(!tried, "{reason} was retried");
            assert!(Stream::default().enabled(), "another stream was disabled too");
        }
    }

    fn descriptor() -> ff::AVDRMFrameDescriptor {
        // SAFETY: this plain C descriptor contains only integer fields and arrays; zero is valid for each field.
        let mut desc: ff::AVDRMFrameDescriptor = unsafe { std::mem::zeroed() };
        desc.nb_objects = 1;
        desc.objects[0].fd = 5;
        desc.objects[0].size = 32 * 16 * 3 / 2;
        desc.nb_layers = 2;
        for (i, format, offset) in [(0, R8, 0), (1, GR88, 32 * 16)] {
            desc.layers[i].format = format;
            desc.layers[i].nb_planes = 1;
            desc.layers[i].planes[0].offset = offset;
            desc.layers[i].planes[0].pitch = 32;
        }
        desc
    }

    #[test]
    fn capability_queries_are_cached_by_node_format_and_modifier_per_connection() {
        let mut cache = Capabilities::default();
        let mut devices = 0;
        let mut modifiers = 0;
        let mut planes = layouts(&descriptor(), (32, 16)).unwrap();
        for _ in 0..3 {
            cache.device(Some("/dev/dri/renderD128"), || { devices += 1; Ok(()) }).unwrap();
            for plane in &planes {
                cache.modifier(plane, || { modifiers += 1; Ok(()) }).unwrap();
            }
        }
        assert_eq!((devices, modifiers), (1, 2));
        let mut resized = layouts(&descriptor(), (16, 8)).unwrap();
        resized[0].offset = 64;
        resized[0].pitch = 64;
        cache.modifier(&resized[0], || { modifiers += 1; Ok(()) }).unwrap();
        assert_eq!(modifiers, 2, "frame layout does not change static modifier support");
        cache.device(Some("/dev/dri/renderD129"), || { devices += 1; Err("device query failed".into()) }).unwrap_err();
        cache.device(Some("/dev/dri/renderD129"), || { devices += 1; Ok(()) }).unwrap();
        planes[0].modifier = 7;
        cache.modifier(&planes[0], || { modifiers += 1; Err("modifier query failed".into()) }).unwrap_err();
        cache.modifier(&planes[0], || { modifiers += 1; Ok(()) }).unwrap();
        assert_eq!((devices, modifiers), (3, 4), "failed queries must not poison later streams");
        let mut other_connection = Capabilities::default();
        other_connection.device(Some("/dev/dri/renderD128"), || { devices += 1; Ok(()) }).unwrap();
        other_connection.modifier(&planes[0], || { modifiers += 1; Ok(()) }).unwrap();
        assert_eq!((devices, modifiers), (4, 5), "a new GPU connection must query its own capabilities");
        assert!(cache.device(None, || panic!("an unknown node reached Vulkan")).is_err());
    }

    #[test]
    fn separate_nv12_layers_keep_their_sizes_offsets_and_shared_object() {
        let desc = descriptor();
        let planes = layouts(&desc, (32, 16)).unwrap();
        assert_eq!((planes[0].width, planes[0].height, planes[0].offset), (32, 16, 0));
        assert_eq!((planes[1].width, planes[1].height, planes[1].offset), (16, 8, 512));
        assert_eq!(planes[0].fd, planes[1].fd);
    }

    #[test]
    fn unsupported_or_invalid_drm_descriptors_are_refused_before_vulkan() {
        for corrupt in [0, 1, 2, 3, 4, 5, 6, 7] {
            let mut desc = descriptor();
            match corrupt {
                0 => desc.nb_objects = 5,
                1 => desc.layers[0].nb_planes = 2,
                2 => desc.layers[1].planes[0].object_index = -1,
                3 => desc.layers[1].planes[0].offset = -1,
                4 => desc.layers[1].planes[0].pitch = 0,
                5 => desc.objects[0].format_modifier = INVALID_MODIFIER,
                6 => desc.objects[0].size = 1,
                _ => desc.layers[1].format = R8,
            }
            assert!(layouts(&desc, (32, 16)).is_err(), "invalid descriptor {corrupt} was accepted");
        }
    }

    fn decode_surface(codec: &mut Codec, packets: &[Vec<u8>]) -> Option<Frame> {
        let mut frame = None;
        for packet in packets {
            codec.parse(packet, |codec, unit| {
                codec.decode_newest(unit).unwrap();
                if let Some(newest) = codec.take_newest().unwrap() { frame = Some(newest); }
            });
        }
        frame
    }

    #[test]
    fn an_imported_vaapi_picture_matches_the_transfer_path() {
        let Some(gpu) = Gpu::shared() else { return eprintln!("no Vulkan device; skipped") };
        for standard in [Standard::H264, Standard::H265] {
            let Ok(mut codec) = Codec::video(standard, Some(Hw::Vaapi)) else { return eprintln!("no VA-API device; skipped") };
            codec.surfaces(true);
            for (y, u, v, matrix, range) in [(70, 112, 145, "smpte170m", "tv"), (170, 150, 110, "bt709", "tv"), (110, 100, 152, "bt709", "pc")] {
                let Some(packets) = testenc::flat_yuv(standard, (y, u, v), 256, 144, matrix, range) else { return eprintln!("no {standard:?} encoder; skipped") };
                let frame = decode_surface(&mut codec, &packets).expect("a decoded frame");
                assert!(frame.data.is_empty(), "decode downloaded pixels before a RAM reader");
                let surface = frame.surface().unwrap().as_any().downcast_ref::<Surface>().unwrap();
                let mut imported = gpu.lift_with(&frame, true).unwrap();
                assert!(imported.was_imported(), "VA-API device exists but DMA-BUF import fell back: {}", !surface.stream.enabled());
                let imported_pixels = gpu.land(&mut imported).unwrap();
                gpu.put_down(imported);
                assert!(surface.ram.get().is_none(), "import used the transfer path");
                assert_eq!(surface.stream.path.said(), "stay on the card");
                let transfer = frame.materialise();
                assert_eq!(frame.materialise().data, transfer.data, "the RAM landing is cached");
                let mut uploaded = gpu.lift_with(&transfer, true).unwrap();
                let transferred_pixels = gpu.land(&mut uploaded).unwrap();
                gpu.put_down(uploaded);
                let worst = imported_pixels.data.iter().zip(transferred_pixels.data.iter()).map(|(a, b)| a.abs_diff(*b)).max().unwrap();
                assert_eq!(worst, 0, "{standard:?} {matrix}/{range}: imported and transferred pixels differ by {worst} levels");
            }
        }
    }

    #[test]
    fn a_card_that_hands_back_empty_pictures_is_noticed_while_they_stay_on_it() {
        let Some(packets) = testenc::h264(&[70, 120, 180, 90, 100, 110], 256, 144, 1) else { return eprintln!("no H.264 encoder; skipped") };
        // How many pictures stayed on the card, were refused and were copied off it
        let run = |forced| {
            let mut codec = Codec::h264(Some(Hw::Vaapi)).ok()?;
            codec.surfaces(true);
            codec.forced = forced;
            let (mut kept, mut refused) = (0, 0);
            let ((), costs) = crate::transfers::measurement::measure(|| {
                for packet in &packets {
                    codec.parse(packet, |codec, unit| {
                        codec.decode_newest(unit).unwrap();
                        match codec.take_newest() {
                            Ok(picture) => kept += u32::from(picture.is_some_and(|p| p.surface().is_some())),
                            Err(_) => refused += 1,
                        }
                    });
                }
            });
            Some((kept, refused, costs.decoded_down))
        };
        let Some((kept, refused, copied)) = run(None) else { return eprintln!("no VA-API device; skipped") };
        assert!(kept > 3, "{kept}");
        assert_eq!((refused, copied), (0, 3), "only the first pictures are looked at");
        let (kept, refused, _) = run(Some((crate::ffmpeg::Forced::Blank, 0))).unwrap();
        assert!(kept == 0 && refused > 3, "an empty picture got through: {kept} kept, {refused} refused");
    }

    #[test]
    fn a_stream_that_changes_size_and_matrix_gives_the_copied_pictures_at_sizes_off_the_16_grid() {
        let Some(gpu) = Gpu::shared() else { return eprintln!("no Vulkan device; skipped") };
        for standard in [Standard::H264, Standard::H265] {
            let Ok(mut codec) = Codec::video(standard, Some(Hw::Vaapi)) else { return eprintln!("no VA-API device; skipped") };
            codec.surfaces(true);
            let mut compared = 0;
            for (w, h, matrix) in [(1920, 1080, "bt709"), (1080, 1920, "smpte170m"), (854, 480, "bt709"), (1278, 718, "smpte170m"), (642, 362, "bt709"), (1920, 1080, "smpte170m")] {
                let Some(packets) = testenc::hd(standard, 3, w, h, matrix) else { return eprintln!("no {standard:?} encoder; skipped") };
                for (i, packet) in packets.iter().enumerate() {
                    let Some(frame) = decode_surface(&mut codec, std::slice::from_ref(packet)) else { continue };
                    assert_eq!((frame.width, frame.height), (w, h));
                    let land = |frame: &Frame| {
                        let mut held = gpu.lift_with(frame, true).unwrap();
                        let imported = held.was_imported();
                        let pixels = gpu.land(&mut held).unwrap();
                        gpu.put_down(held);
                        (imported, pixels)
                    };
                    let (imported, on_card) = land(&frame);
                    assert!(imported, "{standard:?} {w}x{h} {matrix} picture {i} went through memory");
                    let (_, copied) = land(&frame.materialise());
                    assert!(on_card.data == copied.data, "{standard:?} {w}x{h} {matrix} picture {i} differs from the copied one");
                    compared += 1;
                }
            }
            assert_eq!(compared, 6 * 3, "{standard:?}");
        }
    }

    #[test]
    fn a_stream_with_no_steps_converts_the_decoders_picture_on_the_card_as_the_cpu_would() {
        use crate::pipeline::{tests::NoContext, Pipeline};
        use telescope_core::balance::{Balance, Place};
        use telescope_core::media::FramePipeline;
        if Gpu::shared().is_none() {
            return eprintln!("no Vulkan device; skipped");
        }
        let Ok(mut codec) = Codec::h264(Some(Hw::Vaapi)) else { return eprintln!("no VA-API device; skipped") };
        codec.surfaces(true);
        let mut pipeline = Pipeline::with_balance(Arc::new(Balance::pinned_to(Place::Card)));
        for (y, u, v, matrix, range) in [(70, 112, 145, "smpte170m", "tv"), (170, 150, 110, "bt709", "tv"), (110, 100, 152, "bt709", "pc"), (110, 100, 152, "smpte170m", "pc"), (16, 128, 128, "bt709", "tv"), (235, 128, 128, "bt709", "tv"), (200, 40, 230, "bt709", "pc")] {
            let Some(packets) = testenc::h264_yuv(y, u, v, 256, 144, matrix, range) else { return eprintln!("no H.264 encoder; skipped") };
            let frame = decode_surface(&mut codec, &packets).expect("a decoded frame");
            let out = pipeline.process_picture(frame.clone(), &NoContext);
            assert!(out.picture().is_some(), "{matrix}/{range}: the picture didn't stay on the card");
            let on_card = out.land();
            let surface = frame.surface().unwrap().as_any().downcast_ref::<Surface>().unwrap();
            assert!(surface.ram.get().is_none(), "{matrix}/{range}: the CPU converted the picture as well");
            let cpu = frame.materialise();
            assert_eq!(on_card.data.len(), cpu.data.len());
            let worst = on_card.data.iter().zip(cpu.data.iter()).map(|(a, b)| a.abs_diff(*b)).max().unwrap();
            assert_eq!(worst, 0, "{matrix}/{range}: the card made other bytes than the CPU");
            let again = decode_surface(&mut codec, &packets).expect("a decoded frame");
            assert_eq!(pipeline.process(again, &NoContext).data, on_card.data, "{matrix}/{range}: a reader in memory gets the same picture");
        }
    }

    #[test]
    fn a_picture_at_the_cameras_size_is_read_where_the_card_put_it_and_is_the_cpus() {
        use crate::pipeline::{tests::NoContext, Pipeline};
        use telescope_core::balance::{Balance, Place};
        use telescope_core::media::{pack_camera_fit, FramePipeline};
        let Some(gpu) = Gpu::shared() else { return eprintln!("no Vulkan device; skipped") };
        let Ok(mut codec) = Codec::h264(Some(Hw::Vaapi)) else { return eprintln!("no VA-API device; skipped") };
        codec.surfaces(true);
        let mut pipeline = Pipeline::with_balance(Arc::new(Balance::pinned_to(Place::Card)));
        let camera = pipeline.camera_fit().unwrap();
        assert!(gpu.lays_out((1920, 1080)), "this card would take the older way");
        let mut painter = crate::gpu::CardPreview::new(gpu.clone(), 16);
        // Sizes on and off the 256 wide rows a buffer takes, and a chroma plane that starts partway through a row
        for (w, h, matrix) in [(1920, 1080, "bt709"), (1080, 1920, "smpte170m"), (854, 480, "bt709"), (642, 362, "bt709")] {
            let Some(packets) = testenc::hd(Standard::H264, 3, w, h, matrix) else { return eprintln!("no H.264 encoder; skipped") };
            let mut kept = Vec::new();
            for packet in &packets {
                let Some(frame) = decode_surface(&mut codec, std::slice::from_ref(packet)) else { continue };
                camera.store(pack_camera_fit((w, h)), std::sync::atomic::Ordering::Relaxed);
                let out = pipeline.process_picture(frame.clone(), &NoContext);
                let there = out.in_place().expect("a picture the camera can read in place");
                assert!(frame.surface().unwrap().as_any().downcast_ref::<Surface>().unwrap().ram.get().is_none(), "{w}x{h}: the CPU converted the picture as well");
                let preview = painter.paint_picture(&out, 64, 36, None).map(|t| gpu.pixels(&t)).expect("the preview draws it");
                camera.store(0, std::sync::atomic::Ordering::Relaxed);
                let plain = pipeline.process_picture(frame.clone(), &NoContext);
                assert!(plain.in_place().is_none(), "nothing reads the picture, so it stays on the card");
                let usual = painter.paint_picture(&plain, 64, 36, None).map(|t| gpu.pixels(&t)).unwrap();
                assert!(preview == usual, "{w}x{h}: the preview differs");
                kept.push((there, frame.materialise()));
            }
            assert_eq!(kept.len(), 3);
            // Pictures still held when later ones are made keep their own bytes
            for (there, cpu) in &kept {
                let mut same = false;
                assert!(there.surface().unwrap().read(&mut |bytes| same = bytes == cpu.data.as_slice()));
                assert!(same, "{w}x{h} {matrix}: the card laid out other bytes than the CPU");
                assert!(there.materialise().data == cpu.data);
            }
        }
    }

    #[test]
    fn a_turned_or_mirrored_picture_is_laid_out_on_the_card_as_the_cpu_makes_it() {
        use crate::pipeline::{tests::NoContext, Pipeline};
        use telescope_core::balance::{Balance, Place};
        use telescope_core::frame::FrameStage;
        use telescope_core::host::View;
        use telescope_core::media::{pack_camera_fit, FramePipeline, StagedStep};
        use telescope_core::view_step::steps_in;
        let Some(gpu) = Gpu::shared() else { return eprintln!("no Vulkan device; skipped") };
        let Ok(mut codec) = Codec::h264(Some(Hw::Vaapi)) else { return eprintln!("no VA-API device; skipped") };
        codec.surfaces(true);
        let mut card = Pipeline::with_balance(Arc::new(Balance::pinned_to(Place::Card)));
        let mut cpu = Pipeline::with_balance(Arc::new(Balance::pinned_to(Place::Cpu)));
        let mut painter = crate::gpu::CardPreview::new(gpu.clone(), 16);
        let camera = card.camera_fit().unwrap();
        for (w, h, matrix) in [(1920, 1080, "bt709"), (1920, 1080, "smpte170m"), (1072, 1920, "bt709")] {
            let Some(packets) = testenc::hd(Standard::H264, 3, w, h, matrix) else { return eprintln!("no H.264 encoder; skipped") };
            let Some(source) = packets.iter().find_map(|p| decode_surface(&mut codec, std::slice::from_ref(p))) else { panic!("no picture") };
            let flips = |flip_h, flip_v| View { flip_h, flip_v, ..View::default() };
            let turn = |degrees| View { rotation: Some(degrees), ..View::default() };
            for (name, view, crop) in [("quarter", turn(90), 1.0), ("half", turn(180), 1.0), ("back", turn(270), 1.0), ("mirror", flips(true, false), 1.0), ("flip", flips(false, true), 1.0), ("phone zoom", View::default(), 2.0)] {
                let made = || steps_in(&view, (crop, 0.0, 0.0)).into_iter().map(|step| StagedStep { owner: "view".into(), stage: FrameStage::View, step }).collect::<Vec<_>>();
                assert!(!made().is_empty(), "{name}: no step to test");
                card.set_steps(made());
                cpu.set_steps(made());
                let plain = cpu.process(source.materialise(), &NoContext);
                camera.store(pack_camera_fit((plain.width, plain.height)), std::sync::atomic::Ordering::Relaxed);
                // Drawn once first, so the next picture comes with planes for the preview
                let first = card.process_picture(source.clone(), &NoContext);
                painter.paint_picture(&first, 64, 64, None).expect("the preview draws it from memory");
                let out = card.process_picture(source.clone(), &NoContext);
                let there = out.in_place().unwrap_or_else(|| panic!("{w}x{h} {name}: not laid out on the card"));
                let mut same = false;
                assert!(there.surface().unwrap().read(&mut |bytes| same = bytes == plain.data.as_slice()));
                assert!(same, "{w}x{h} {matrix} {name}: other bytes than the CPU's");
                assert_eq!((out.metadata().width, out.metadata().height), (plain.width, plain.height));
                assert_eq!(format!("{:?}", out.metadata().geometry), format!("{:?}", plain.geometry), "{name}");
                let shown = painter.paint_picture(&out, 64, 64, None).map(|t| gpu.pixels(&t)).unwrap();
                let usual = painter.paint_picture(&telescope_core::media::PipelineFrame::new(plain, None), 64, 64, None).map(|t| gpu.pixels(&t)).expect("the preview draws the CPU's");
                assert!(shown == usual, "{w}x{h} {name}: the preview differs");
            }
        }
    }

    #[test]
    fn a_turned_or_mirrored_picture_stays_on_the_card_and_is_the_cpus() {
        use crate::pipeline::{tests::NoContext, Pipeline};
        use telescope_core::balance::{Balance, Place};
        use telescope_core::frame::{CpuStep, FrameContext, FrameStage, FrameStep};
        use telescope_core::media::{pack_camera_fit, FramePipeline, StagedStep};
        use telescope_core::orientation::Orientation;
        if Gpu::shared().is_none() {
            return eprintln!("no Vulkan device; skipped");
        }
        let Ok(mut codec) = Codec::h264(Some(Hw::Vaapi)) else { return eprintln!("no VA-API device; skipped") };
        codec.surfaces(true);
        struct Turned(Orientation);
        impl CpuStep for Turned {
            fn process(&mut self, frame: &mut Frame, _ctx: &dyn FrameContext) {
                self.0.apply(frame);
            }
            fn turns(&self) -> Option<Orientation> {
                Some(self.0)
            }
        }
        for (w, h) in [(1920, 1080), (642, 362), (854, 480)] {
            let Some(packets) = testenc::hd(Standard::H264, 1, w, h, "bt709") else { return eprintln!("no H.264 encoder; skipped") };
            let frame = decode_surface(&mut codec, &packets).expect("a decoded frame");
            for way in (0..8).map(|n| Orientation { transpose: n & 1 != 0, flip_x: n & 2 != 0, flip_y: n & 4 != 0 }) {
                let mut pipeline = Pipeline::with_balance(Arc::new(Balance::pinned_to(Place::Card)));
                pipeline.set_steps(vec![StagedStep { owner: "view".into(), stage: FrameStage::View, step: FrameStep::Cpu(Box::new(Turned(way))) }]);
                assert!(pipeline.surface_wish().unwrap().load(std::sync::atomic::Ordering::Relaxed), "{way:?}: the decoder brings its pictures down");
                let mut cpu = frame.materialise();
                way.apply(&mut cpu);
                let out = pipeline.process_picture(frame.clone(), &NoContext);
                assert!(out.picture().is_some(), "{w}x{h} {way:?}: the picture didn't stay on the card");
                let landed = out.land();
                assert_eq!((landed.width, landed.height), (cpu.width, cpu.height));
                assert!(landed.data == cpu.data, "{w}x{h} {way:?}: the card made other bytes than the CPU");
                pipeline.camera_fit().unwrap().store(pack_camera_fit((cpu.width, cpu.height)), std::sync::atomic::Ordering::Relaxed);
                let there = pipeline.process_picture(frame.clone(), &NoContext).in_place().expect("a picture the camera can read in place");
                let mut same = false;
                assert!(there.surface().unwrap().read(&mut |bytes| same = bytes == cpu.data.as_slice()));
                assert!(same, "{w}x{h} {way:?}: the card laid out other bytes than the CPU");
            }
        }
    }

    #[test]
    fn a_step_with_nobody_to_hide_leaves_the_picture_on_the_card_and_hides_the_very_next_one() {
        use crate::pipeline::{tests::NoContext, Pipeline};
        use std::sync::atomic::{AtomicBool, Ordering};
        use telescope_core::balance::{Balance, Place};
        use telescope_core::frame::{CpuStep, FrameContext, FrameStage, FrameStep};
        use telescope_core::media::{FramePipeline, StagedStep};
        if Gpu::shared().is_none() {
            return eprintln!("no Vulkan device; skipped");
        }
        let Ok(mut codec) = Codec::h264(Some(Hw::Vaapi)) else { return eprintln!("no VA-API device; skipped") };
        codec.surfaces(true);
        struct Hides(Arc<AtomicBool>);
        impl CpuStep for Hides {
            fn hides(&self) -> bool {
                true
            }
            fn idle(&self, _source_id: Option<&str>, _cut_out: bool) -> bool {
                !self.0.load(Ordering::SeqCst)
            }
            fn process(&mut self, frame: &mut Frame, _ctx: &dyn FrameContext) {
                frame.data_mut().fill(9);
            }
        }
        let somebody = Arc::new(AtomicBool::new(false));
        let mut pipeline = Pipeline::with_balance(Arc::new(Balance::pinned_to(Place::Card)));
        pipeline.set_steps(vec![StagedStep { owner: "blur".into(), stage: FrameStage::Privacy, step: FrameStep::Cpu(Box::new(Hides(somebody.clone()))) }]);
        for hidden in [false, true, false] {
            let Some(packets) = testenc::hd(Standard::H264, 1, 640, 360, "bt709") else { return eprintln!("no H.264 encoder; skipped") };
            let frame = decode_surface(&mut codec, &packets).expect("a decoded frame");
            let surface = frame.surface().unwrap().clone();
            somebody.store(hidden, Ordering::SeqCst);
            let out = pipeline.process_picture(frame, &NoContext);
            let copied = surface.as_any().downcast_ref::<Surface>().unwrap().ram.get().is_some();
            assert_eq!((out.picture().is_some(), copied), (!hidden, hidden), "on the card, copied off it");
            assert_eq!(pipeline.surface_wish().unwrap().load(Ordering::Relaxed), !hidden);
            assert_eq!(out.land().data.iter().all(|v| *v == 9), hidden);
        }
    }

    #[test]
    fn a_stream_moving_between_the_card_and_the_cpu_sends_every_picture_as_the_cpu_makes_it() {
        use crate::pipeline::{tests::NoContext, Pipeline};
        use telescope_core::balance::{Balance, Place};
        use telescope_core::frame::{CpuStep, FrameContext, FrameStage, FrameStep};
        use telescope_core::media::{Decoder, FramePipeline, Packet, StagedStep};
        if Gpu::shared().is_none() {
            return eprintln!("no graphics card; skipped");
        }
        let Ok(mut decoder) = crate::h264::H264::new(telescope_core::h264::Standard::H264, true, None) else { return eprintln!("no decoder; skipped") };
        if decoder.hw().is_none() {
            return eprintln!("no VA-API device; skipped");
        }
        let Some(packets) = testenc::h264_hd(48, 256, 144) else { return eprintln!("no H.264 encoder; skipped") };
        let balance = Arc::new(Balance::free());
        let mut pipeline = Pipeline::with_balance(balance.clone());
        decoder.set_surface_wish(pipeline.surface_wish().unwrap());
        struct Untouched;
        impl CpuStep for Untouched {
            fn process(&mut self, _frame: &mut Frame, _ctx: &dyn FrameContext) {}
        }
        let mut ways = [0; 2];
        for (i, data) in packets.into_iter().enumerate() {
            match i {
                // A CPU step comes on and goes, then the balance moves work off a busy card
                12 => pipeline.set_steps(vec![StagedStep { owner: "cpu".into(), stage: FrameStage::Effects, step: FrameStep::Cpu(Box::new(Untouched)) }]),
                24 => pipeline.set_steps(Vec::new()),
                36 => while pipeline.lane().place() == Place::Card {
                    pipeline.lane().note_wait(1_000_000_000);
                },
                _ => {}
            }
            let Some(frame) = decoder.decode(&Packet { data, time_ns: 0 }).newest else { continue };
            let out = pipeline.process_picture(frame.clone(), &NoContext);
            ways[out.picture().is_some() as usize] += 1;
            assert_eq!(out.land().data, frame.materialise().data, "picture {i}");
        }
        assert!(ways[0] >= 12 && ways[1] >= 12, "pictures sent each way (CPU, card): {ways:?}");
    }

    #[test]
    fn a_plain_stream_on_a_card_drawing_in_software_converts_on_the_cpu() {
        use crate::pipeline::{tests::NoContext, Pipeline};
        use telescope_core::balance::{Balance, Place};
        use telescope_core::media::FramePipeline;
        let Ok(gpu) = Gpu::open() else { return eprintln!("no graphics card; skipped") };
        let Ok(mut codec) = Codec::h264(Some(Hw::Vaapi)) else { return eprintln!("no VA-API device; skipped") };
        codec.surfaces(true);
        let Some(packets) = testenc::h264_hd(3, 256, 144) else { return eprintln!("no H.264 encoder; skipped") };
        let mut pipeline = Pipeline::with_balance(Arc::new(Balance::pinned_to(Place::Card)));
        pipeline.use_card(Arc::new(gpu.pretend_software()));
        pipeline.set_steps(Vec::new());
        assert!(!pipeline.surface_wish().unwrap().load(std::sync::atomic::Ordering::Relaxed), "the decoder is asked to keep pictures on a card that only costs CPU");
        for i in 0..packets.len() {
            let Some(frame) = decode_surface(&mut codec, &packets[i..=i]) else { continue };
            let out = pipeline.process_picture(frame.clone(), &NoContext);
            assert!(out.picture().is_none(), "picture {i} went to a software card");
            assert_eq!(out.land().data, frame.materialise().data, "picture {i}");
        }
    }

    #[test]
    fn a_readback_doesnt_take_the_memory_a_picture_was_laid_out_in() {
        let Some(gpu) = Gpu::shared().filter(|g| !g.is_software()) else { return eprintln!("no graphics card; skipped") };
        let Ok(mut codec) = Codec::h264(Some(Hw::Vaapi)) else { return eprintln!("no VA-API device; skipped") };
        codec.surfaces(true);
        // Wide enough that neither way has gaps between its rows, so both take the same room
        let Some(packets) = testenc::hd(Standard::H264, 3, 512, 288, "smpte170m") else { return eprintln!("no H.264 encoder; skipped") };
        let frame = decode_surface(&mut codec, &packets).expect("a decoded frame");
        drop(gpu.pack(&frame, &Arc::default(), &|| false).unwrap());
        let mut held = gpu.lift(&frame).unwrap();
        assert!(gpu.land(&mut held).unwrap().data == frame.materialise().data);
    }

    #[test]
    fn a_layout_reads_the_decoders_pictures_where_they_are_in_every_encoding_and_turned_every_way() {
        use telescope_core::orientation::Orientation;
        use telescope_core::compose::{Backdrop, Drawing, Scene, Tile};
        use telescope_core::media::PipelineFrame;
        let Some(gpu) = Gpu::shared().filter(|g| !g.is_software()) else { return eprintln!("no graphics card; skipped") };
        let tile = |crop, area, border| Tile { source: "a".into(), crop, outer: (area, 0), inner: (area, 0), border, share: 256 };
        // As it is, halved once and twice in the draw, and more often through passes of its own
        let tiles = |w: usize, h: usize| vec![tile((0, 0, w, h), (0, 0, w, h), None), tile((0, 0, w, h), (256, 0, w / 5 * 2, h / 5 * 2), None), tile((8, 4, w - 8, h - 4), (256, 104, w / 9 * 2, h / 9 * 2), None), tile((6, 20, w, h), (360, 100, w / 18, h / 18), None)];
        let mut clips: Vec<(String, Option<Vec<Vec<u8>>>)> = ["bt709", "smpte170m"].iter().map(|m| (m.to_string(), testenc::hd(Standard::H264, 3, 256, 144, m))).collect();
        clips.extend([("bt709", "pc"), ("smpte170m", "pc"), ("smpte170m", "tv")].iter().map(|(m, r)| (format!("{m} {r}"), testenc::h264_yuv(110, 100, 152, 256, 144, m, r))));
        for (name, packets) in clips {
            let Ok(mut codec) = Codec::h264(Some(Hw::Vaapi)) else { return eprintln!("no VA-API device; skipped") };
            codec.surfaces(true);
            let Some(packets) = packets else { return eprintln!("no H.264 encoder; skipped") };
            let decoded = decode_surface(&mut codec, &packets).expect("a decoded frame");
            for way in (0..8).map(|n| Orientation { transpose: n & 1 != 0, flip_x: n & 2 != 0, flip_y: n & 4 != 0 }) {
                let (name, frame, cpu) = (format!("{name} {way:?}"), way.of_surface(&decoded), way.of(&decoded.materialise()));
                let scene = Scene::Drawn(Drawing { backdrop: Backdrop::Colour([40, 100, 150]), over: Vec::new(), tiles: tiles(frame.width as usize, frame.height as usize) });
                let lay = |picture: PipelineFrame| {
                    let mut held = gpu.compose(&scene, (400, 256), &frame, None, &[("a".into(), picture)], &mut Default::default()).unwrap();
                    gpu.land(&mut held).unwrap()
                };
                let later = PipelineFrame::new(frame.clone(), Some(Arc::new(crate::gpu::LaterFrame::new(gpu.clone(), frame.clone(), Arc::default(), None))));
                let in_place = lay(later.clone());
                assert!(later.landed().is_none(), "{name}: read where it was");
                assert!(in_place.data == lay(cpu.into()).data, "{name}");
                let packed = gpu.pack(&frame, &Arc::default(), &|| false).unwrap();
                assert!(in_place.data == lay(PipelineFrame::new(frame.clone(), Some(Arc::new(packed)))).data, "{name}: one on its way to its own camera");
            }
        }
    }

    #[test]
    fn a_plain_stream_whose_import_is_refused_gets_the_cpus_picture() {
        use crate::pipeline::{tests::NoContext, Pipeline};
        use telescope_core::balance::{Balance, Place};
        use telescope_core::media::FramePipeline;
        if Gpu::shared().is_none() {
            return eprintln!("no graphics card; skipped");
        }
        let Ok(mut codec) = Codec::h264(Some(Hw::Vaapi)) else { return eprintln!("no VA-API device; skipped") };
        codec.surfaces(true);
        let Some(packets) = testenc::h264_hd(1, 256, 144) else { return eprintln!("no H.264 encoder; skipped") };
        let frame = decode_surface(&mut codec, &packets).expect("a decoded frame");
        frame.surface().unwrap().as_any().downcast_ref::<Surface>().unwrap().disable("a test");
        let mut pipeline = Pipeline::with_balance(Arc::new(Balance::pinned_to(Place::Card)));
        let out = pipeline.process_picture(frame.clone(), &NoContext);
        assert!(out.picture().is_none(), "a refused picture stayed on the card");
        assert_eq!(out.land().data, frame.materialise().data);
    }

    #[test]
    fn rgba_picture_scales_later_vaapi_surface_without_lifting_full_planes() {
        let Some(gpu) = Gpu::shared() else { return eprintln!("no graphics card; skipped") };
        if gpu.is_software() {
            return eprintln!("software card; skipped");
        }
        let Ok(mut codec) = Codec::h264(Some(Hw::Vaapi)) else { return eprintln!("no VA-API device; skipped") };
        codec.surfaces(true);
        let Some(packets) = testenc::h264_hd(2, 256, 144) else { return eprintln!("no H.264 encoder; skipped") };
        let frame = decode_surface(&mut codec, &packets[..1]).expect("a decoded frame");
        let surface = frame.surface().unwrap().as_any().downcast_ref::<Surface>().unwrap();
        let later = Arc::new(crate::gpu::LaterFrame::new(gpu.clone(), frame.clone(), Arc::default(), None));
        let picture = telescope_core::media::PipelineFrame::new(frame.clone(), Some(later.clone()));
        let direct = gpu.rgba_picture(&picture, 64, 36).expect("scaled on card").expect("RGBA thumbnail");
        assert!(later.waiting().is_some(), "thumbnail scaling must not trigger full-size I420 plane conversion");
        assert!(surface.ram.get().is_none(), "thumbnail scaling must not copy surface to RAM");
        let landed = gpu.rgba(&frame.materialise(), 64, 36).unwrap();
        assert_eq!(direct.len(), 64 * 36 * 4);
        assert!(direct.as_chunks::<4>().0.iter().all(|p| p[3] == 255));
        let max_diff = direct.iter().zip(&landed).map(|(&a, &b)| a.abs_diff(b)).max().unwrap_or(0);
        let mean_diff = direct.iter().zip(&landed).map(|(&a, &b)| a.abs_diff(b) as f64).sum::<f64>() / direct.len() as f64;
        assert!(mean_diff <= 2.5 && max_diff <= 20, "direct VA-API BT.709 thumbnail closely matches landed RGBA (max_diff={max_diff}, mean_diff={mean_diff:.3})");
        // BT.601 limited matches within 2/255 everywhere (no BT.709->BT.601 chroma gamut clamp)
        let Some(bt601) = testenc::h264(&[60, 140, 210], 256, 144, 1) else { return };
        let frame = decode_surface(&mut codec, &bt601[..1]).expect("a BT.601 frame");
        let later = Arc::new(crate::gpu::LaterFrame::new(gpu.clone(), frame.clone(), Arc::default(), None));
        let picture = telescope_core::media::PipelineFrame::new(frame.clone(), Some(later.clone()));
        let direct = gpu.rgba_picture(&picture, 64, 36).expect("scaled on card").expect("RGBA thumbnail");
        assert!(later.waiting().is_some());
        let landed = gpu.rgba(&frame.materialise(), 64, 36).unwrap();
        assert!(direct.iter().zip(&landed).all(|(&a, &b)| a.abs_diff(b) <= 2), "direct VA-API BT.601 thumbnail matches landed RGBA");
    }

    #[test]
    fn a_card_lost_mid_stream_leaves_a_plain_stream_the_same_pictures_from_the_cpu() {
        use crate::pipeline::{tests::NoContext, Pipeline};
        use telescope_core::balance::{Balance, Place};
        use telescope_core::media::FramePipeline;
        let Ok(gpu) = Gpu::open() else { return eprintln!("no graphics card; skipped") };
        let gpu = Arc::new(gpu);
        let Ok(mut codec) = Codec::h264(Some(Hw::Vaapi)) else { return eprintln!("no VA-API device; skipped") };
        codec.surfaces(true);
        let Some(packets) = testenc::h264_hd(6, 256, 144) else { return eprintln!("no H.264 encoder; skipped") };
        let mut pipeline = Pipeline::with_balance(Arc::new(Balance::pinned_to(Place::Card)));
        pipeline.use_card(gpu.clone());
        for i in 0..packets.len() {
            let Some(frame) = decode_surface(&mut codec, &packets[i..=i]) else { continue };
            let out = pipeline.process_picture(frame.clone(), &NoContext);
            assert_eq!(out.picture().is_some(), i < 2, "picture {i}");
            if i == 1 {
                // Lost with a picture out that hasn't come down yet
                gpu.lose();
            }
            assert_eq!(out.land().data, frame.materialise().data, "picture {i}");
        }
    }

    /// Old Intel drivers can't copy a picture to memory and only map it.
    #[test]
    fn a_picture_left_on_the_card_comes_down_by_mapping_where_the_driver_cant_copy() {
        let Ok(mut codec) = Codec::h264(Some(Hw::Vaapi)) else { return eprintln!("no VA-API device; skipped") };
        codec.surfaces(true);
        let Some(packets) = testenc::h264_hd(1, 256, 144) else { return eprintln!("no H.264 encoder; skipped") };
        let frame = decode_surface(&mut codec, &packets).expect("a decoded frame");
        let surface = frame.surface().unwrap().as_any().downcast_ref::<Surface>().unwrap();
        let mut download = Codec::h264(None).unwrap();
        download.mapping = true;
        // SAFETY: the surface's lock keeps the picture alive and unchanged
        let mapped = unsafe { download.download_surface(surface.frame.lock().unwrap().0) }.expect("a mapped picture");
        assert!(download.mapping, "the plain copy was used");
        assert_eq!(mapped.data, frame.materialise().data);
    }

    #[test]
    fn forced_import_failures_still_transfer_this_and_following_vaapi_frames() {
        let Some(gpu) = Gpu::shared() else { return eprintln!("no graphics card; skipped") };
        let Ok(mut codec) = Codec::h264(Some(Hw::Vaapi)) else { return eprintln!("no VA-API device; skipped") };
        codec.surfaces(true);
        let Some(packets) = testenc::h264(&[70, 120, 180], 256, 144, 1) else { return eprintln!("no H.264 encoder; skipped") };
        let first = decode_surface(&mut codec, &packets[..1]).expect("a frame");
        let surface = first.surface().unwrap().as_any().downcast_ref::<Surface>().unwrap();
        *surface.stream.forced.lock().unwrap() = Some("forced modifier refusal");
        let mut held = gpu.lift_with(&first, true).unwrap();
        assert!(!held.was_imported());
        let out = gpu.land(&mut held).unwrap();
        gpu.put_down(held);
        // the encoder gets greys in limited range, so luma 70 is 76 and 180 is 171
        assert!(out.data[0].abs_diff(76) <= 3, "fallback lost the original pixels");
        assert!(!surface.stream.enabled());
        assert_eq!(surface.stream.path.said(), "are copied through memory (forced modifier refusal)");
        let next = decode_surface(&mut codec, &packets[1..]).expect("another frame");
        assert!(next.surface().is_none(), "the decoder kept offering surfaces after fallback");
        assert!(next.data[0].abs_diff(171) <= 3);
    }

    #[test]
    fn colour_tags_are_noted_for_pictures_that_go_to_the_card_from_the_first() {
        if Gpu::shared().is_none() {
            return eprintln!("no Vulkan device; skipped");
        }
        let Ok(mut codec) = Codec::h264(Some(Hw::Vaapi)) else { return eprintln!("no VA-API device; skipped") };
        codec.surfaces(true);
        let Some(packets) = testenc::h264_yuv(110, 100, 152, 256, 144, "bt709", "pc") else { return eprintln!("no H.264 encoder; skipped") };
        assert!(decode_surface(&mut codec, &packets).expect("a decoded frame").surface().is_some());
        assert_eq!(crate::yuv::last_tags().as_deref(), Some("BT.709, full range (converted)"));
    }

    #[test]
    fn the_decoder_leaves_a_picture_on_the_card_only_while_the_pipeline_wishes_it() {
        use telescope_core::media::{Decoder, Packet};
        if Gpu::shared().is_none() {
            return eprintln!("no graphics card; skipped");
        }
        let Ok(mut decoder) = crate::h264::H264::new(telescope_core::h264::Standard::H264, true, None) else { return eprintln!("no decoder; skipped") };
        if decoder.hw().is_none() {
            return eprintln!("no VA-API device; skipped");
        }
        let Some(packets) = testenc::h264(&[70, 120, 180, 120, 70], 256, 144, 1) else { return eprintln!("no H.264 encoder; skipped") };
        let wish = Arc::new(AtomicBool::new(true));
        decoder.set_surface_wish(wish.clone());
        let mut seen = [0, 0];
        for (i, data) in packets.into_iter().enumerate() {
            // pictures 0, 2 and 4 are the ones the pipeline wants on the card
            let wanted = i % 2 == 0;
            wish.store(wanted, Ordering::Relaxed);
            let Some(frame) = decoder.decode(&Packet { data, time_ns: 0 }).newest else { continue };
            assert_eq!(frame.surface().is_some(), wanted && decoder.hardware(), "picture {i}");
            if !wanted {
                assert_eq!(frame.data.len(), frame.format.size(frame.width, frame.height), "picture {i}: a RAM reader finds the whole picture");
            }
            seen[wanted as usize] += 1;
        }
        assert!(seen[0] > 0 && seen[1] > 0, "pictures with and without the wish: {seen:?}");
    }

    #[test]
    fn a_decoder_opened_with_no_card_step_leaves_pictures_on_the_card_once_one_arrives() {
        use telescope_core::media::{Decoder, Packet};
        if Gpu::shared().is_none() {
            return eprintln!("no graphics card; skipped");
        }
        let Ok(mut decoder) = crate::h264::H264::new(telescope_core::h264::Standard::H264, true, None) else { return eprintln!("no decoder; skipped") };
        if decoder.hw().is_none() {
            return eprintln!("no VA-API device; skipped");
        }
        let Some(packets) = testenc::h264(&[70, 120, 180, 120, 70, 120, 180, 120], 256, 144, 1) else { return eprintln!("no H.264 encoder; skipped") };
        let wish = Arc::new(AtomicBool::new(false));
        decoder.set_surface_wish(wish.clone());
        // Every picture is held, as steps that fall behind would, so the pool needs its room
        let mut held = Vec::new();
        for (i, data) in packets.into_iter().enumerate() {
            wish.store(i > 1, Ordering::Relaxed);
            let Some(frame) = decoder.decode(&Packet { data, time_ns: 0 }).newest else { continue };
            assert!(decoder.hardware(), "picture {i}: the decoder left the card");
            assert_eq!(frame.surface().is_some(), i > 1 && held.len() < MAX_HELD, "picture {i}");
            if frame.surface().is_some() {
                held.push(frame);
            }
        }
        assert_eq!(held.len(), MAX_HELD);
    }
}
