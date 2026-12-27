//! The Windows side of Spout2 for any plugin: the file mappings and named objects senders publish (sender list, a sender's info, its
//! frame counter and texture lock) and the D3D11 device, shared textures and staging textures that read them, with the pixel shaders that
//! turn a picture into I420 planes on the card. A sender's half (register a name, create a texture, write the info, count frames) is in `sender`.

use super::planes;
use super::poll::{poll, Deadline, Polled};
use super::protocol::{self, SharedTextureInfo};
use crate::win::{got, owned, raw, wide, Locked, Mutex, ReadView};
use ::windows::core::{Interface, PCWSTR};
use ::windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, HANDLE, HMODULE};
use ::windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL, D3D_FEATURE_LEVEL_10_0, D3D_FEATURE_LEVEL_10_1, D3D_FEATURE_LEVEL_11_0,
    D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST, D3D_SRV_DIMENSION_TEXTURE2D,
};
use ::windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11ClassLinkage, ID3D11DepthStencilView, ID3D11Device, ID3D11DeviceContext, ID3D11InputLayout, ID3D11PixelShader, ID3D11RasterizerState,
    ID3D11RenderTargetView, ID3D11ShaderResourceView, ID3D11Texture2D, ID3D11VertexShader, D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_CPU_ACCESS_READ,
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CULL_NONE, D3D11_FILL_SOLID, D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_FLAG_DO_NOT_WAIT, D3D11_MAP_READ, D3D11_RASTERIZER_DESC, D3D11_RESOURCE_MISC_SHARED_KEYEDMUTEX,
    D3D11_SDK_VERSION, D3D11_SHADER_RESOURCE_VIEW_DESC, D3D11_SHADER_RESOURCE_VIEW_DESC_0, D3D11_TEX2D_SRV, D3D11_TEXTURE2D_DESC, D3D11_USAGE, D3D11_USAGE_DEFAULT,
    D3D11_USAGE_STAGING, D3D11_VIEWPORT,
};
use ::windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT, DXGI_FORMAT_R8_UNORM, DXGI_SAMPLE_DESC};
use ::windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIAdapter, IDXGIDevice, IDXGIFactory1, IDXGIKeyedMutex, DXGI_ERROR_WAS_STILL_DRAWING};
use ::windows::Win32::System::Memory::{OpenFileMappingW, FILE_MAP_READ};
use ::windows::Win32::System::Threading::{OpenMutexW, OpenSemaphoreW, ReleaseSemaphore, MUTEX_MODIFY_STATE, SEMAPHORE_MODIFY_STATE, SYNCHRONIZATION_SYNCHRONIZE};
use std::ffi::c_void;
use std::marker::PhantomData;
use std::os::windows::io::OwnedHandle;
use std::sync::atomic::{AtomicU64, Ordering};

/// How long Spout's own code waits on its mutexes: four frames at 60 fps.
const LOCK_WAIT_MS: u32 = 67;

// The converter's shaders, built from shaders/convert.hlsl by shaders/compile.ps1 and checked in so nothing compiles at run time
const SHADER_VERTEX: &[u8] = include_bytes!("shaders/convert_vs.cso");
const SHADER_LUMA: &[u8] = include_bytes!("shaders/convert_y.cso");
const SHADER_CHROMA: &[u8] = include_bytes!("shaders/convert_uv.cso");

/// Why reading a picture back from the card gave nothing.
#[derive(Debug, PartialEq, Eq)]
pub enum ReadError {
    /// The stream was stopped while the card was still working.
    Cancelled,
    /// The card didn't finish in the time given.
    TimedOut,
    Failed(String),
}

impl std::fmt::Display for ReadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ReadError::Cancelled => f.write_str("stopped while the card was still working"),
            ReadError::TimedOut => f.write_str("the card didn't finish in time"),
            ReadError::Failed(why) => f.write_str(why),
        }
    }
}

/// How a sender's mapping mutex and access mutex are opened: to wait on and to let go.
const MUTEX_ACCESS: u32 = SYNCHRONIZATION_SYNCHRONIZE.0 | MUTEX_MODIFY_STATE.0;

/// A named file mapping a sender or the sender list publishes, read-only, with the mutex Spout keeps beside it.
pub struct SharedMemory {
    view: ReadView,
    mutex: Option<Mutex>,
}

impl SharedMemory {
    /// The mapping called `name`, or None if there is no such thing (no sender by that name, or none at all).
    pub fn open(name: &str) -> Option<SharedMemory> {
        let view = ReadView::open(name)?;
        Some(SharedMemory { view, mutex: Mutex::open_with(&protocol::map_mutex(name), MUTEX_ACCESS) })
    }

    /// The mapped size in bytes (a whole number of pages, as the mapping can't be asked its exact size).
    pub fn size(&self) -> usize {
        self.view.len()
    }

    /// The first `len` bytes (fewer if the mapping is smaller), copied while holding the mapping's mutex; None if its owner doesn't let go in time.
    pub fn read(&self, len: usize) -> Option<Vec<u8>> {
        let _held = match &self.mutex {
            Some(mutex) => Some(mutex.lock(LOCK_WAIT_MS)?),
            None => None,
        };
        Some(self.view.to_vec(len))
    }
}

/// The senders' names in list order, empty when there are none, None when the list couldn't be read just now (its mutex was held).
pub fn sender_names() -> Option<Vec<String>> {
    let Some(list) = SharedMemory::open(protocol::NAMES_MAP) else { return Some(Vec::new()) };
    list.read(list.size()).map(|bytes| protocol::parse_names(&bytes))
}

/// Whether Windows says there is no object of that kind and name. Any other answer, "you may not" included, means there may be one.
fn is_missing<T>(opened: ::windows::core::Result<T>) -> bool {
    opened.is_err_and(|e| e.code() == ERROR_FILE_NOT_FOUND.to_hresult())
}

/// Whether nothing at all is left of the sender called `name`. Windows keeps a sender's memory, lock and counter for as long as any program has
/// them open, and ends them with the last one, so a sender that runs always has its memory.
fn has_ended(name: &str) -> bool {
    let (memory, access, count) = (wide(name), wide(&protocol::access_mutex(name)), wide(&protocol::count_semaphore(name)));
    // SAFETY: the names are NUL-terminated and outlive the calls; a handle that is returned is ours, and closed at once
    unsafe {
        is_missing(OpenFileMappingW(FILE_MAP_READ.0, false, PCWSTR(memory.as_ptr())).map(|h| owned(h)))
            && is_missing(OpenMutexW(SYNCHRONIZATION_SYNCHRONIZE, false, PCWSTR(access.as_ptr())).map(|h| owned(h)))
            && is_missing(OpenSemaphoreW(SYNCHRONIZATION_SYNCHRONIZE, false, PCWSTR(count.as_ptr())).map(|h| owned(h)))
    }
}

/// The path a sender of ours gives as its program.
pub fn own_program() -> String {
    std::env::current_exe().ok().and_then(|p| p.to_str().map(str::to_string)).unwrap_or_else(|| "Telescope".to_string())
}

/// What looking up a sender's info found.
#[derive(Debug, PartialEq, Eq)]
#[allow(clippy::large_enum_variant)] // made once per look at a sender and used at once, never stored
pub enum Info {
    /// Nothing is published under that name: the sender is gone.
    Gone,
    /// Its mapping is there but its mutex wasn't let go in time, so ask again.
    Busy,
    Found(SharedTextureInfo),
}

/// What the sender called `name` publishes about its texture.
pub fn sender_info(name: &str) -> Info {
    let Some(memory) = SharedMemory::open(name) else { return Info::Gone };
    match memory.read(SharedTextureInfo::SIZE).and_then(|bytes| SharedTextureInfo::parse(&bytes)) {
        Some(info) => Info::Found(info),
        None => Info::Busy,
    }
}

/// A sender's frame counter, a named semaphore that only exists while frame counting is on for the sender.
pub struct FrameCounter(OwnedHandle);

impl FrameCounter {
    pub fn open(sender: &str) -> Option<FrameCounter> {
        let name = wide(&protocol::count_semaphore(sender));
        // SAFETY: name is NUL-terminated and outlives the call; the handle returned is ours
        unsafe { OpenSemaphoreW(SYNCHRONIZATION_SYNCHRONIZE | SEMAPHORE_MODIFY_STATE, false, PCWSTR(name.as_ptr())).ok().map(|h| FrameCounter(owned(h))) }
    }

    /// The count as Spout's receivers read it (one less than the semaphore holds): 0 for a sender that doesn't count, and different
    /// from the last answer when it has made a frame since.
    pub fn read(&self) -> Option<i32> {
        if !got(&self.0, 0) {
            return None;
        }
        let mut before = 0i32;
        // SAFETY: gives back the one count taken above; before is a valid out value
        unsafe { ReleaseSemaphore(raw(&self.0), 1, Some(&mut before)) }.ok()?;
        Some(before)
    }
}

/// What keeps a sender from writing its texture while it's read: the texture's own keyed mutex or else Spout's named mutex, which a
/// sender may not have.
pub struct AccessLock(Access);

enum Access {
    Keyed(IDXGIKeyedMutex),
    Named(Mutex),
    Open,
}

/// The texture held for reading, let go when dropped, on the thread that got it.
pub struct Held<'a> {
    keyed: Option<&'a IDXGIKeyedMutex>,
    _named: Option<Locked<'a>>,
    _one_thread: PhantomData<*const ()>,
}

impl Drop for Held<'_> {
    fn drop(&mut self) {
        if let Some(mutex) = self.keyed {
            // SAFETY: this thread acquired it in acquire, once for this guard
            let _ = unsafe { mutex.ReleaseSync(0) };
        }
    }
}

/// AcquireSync's answer for a wait that ran out.
const STILL_HELD: i32 = 0x102;

impl AccessLock {
    /// Err for a texture that says it has a keyed mutex and won't give it: reading it under another lock would guard nothing.
    pub fn for_texture(sender: &str, texture: &SharedTexture) -> Result<AccessLock, String> {
        if texture.keyed {
            let mutex = texture.texture.cast::<IDXGIKeyedMutex>().map_err(|e| format!("the shared texture's lock can't be had: {e}"))?;
            return Ok(AccessLock(Access::Keyed(mutex)));
        }
        Ok(AccessLock(Mutex::open_with(&protocol::access_mutex(sender), MUTEX_ACCESS).map_or(Access::Open, Access::Named)))
    }

    /// Holds the texture for reading (at once, without a lock to wait on). Ok(None) while its sender has it, Err when the lock is broken.
    pub fn acquire(&self) -> Result<Option<Held<'_>>, String> {
        let (keyed, named) = match &self.0 {
            Access::Keyed(mutex) => {
                // SAFETY: the vtable call is AcquireSync, whose plain HRESULT is read here because the Result form would take a timeout (0x102) for success
                let result = unsafe { (Interface::vtable(mutex).AcquireSync)(Interface::as_raw(mutex), 0, LOCK_WAIT_MS) }.0;
                match result {
                    0 => (Some(mutex), None),
                    STILL_HELD => return Ok(None),
                    // An abandoned keyed mutex is broken for good, as is its texture
                    _ => return Err(format!("the sender's texture lock failed ({result:#x})")),
                }
            }
            Access::Named(mutex) => match mutex.lock(LOCK_WAIT_MS) {
                Some(held) => (None, Some(held)),
                None => return Ok(None),
            },
            Access::Open => (None, None),
        };
        Ok(Some(Held { keyed, _named: named, _one_thread: PhantomData }))
    }
}

/// A texture a sender shared, opened on a device of ours.
pub struct SharedTexture {
    /// The id of the Gpu it was opened on.
    gpu: u64,
    texture: ID3D11Texture2D,
    width: u32,
    height: u32,
    format: u32,
    keyed: bool,
}

impl SharedTexture {
    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    /// The DXGI format number.
    pub fn format(&self) -> u32 {
        self.format
    }
}

/// A texture the CPU can read, the size and format of one shared, that copies of it are made into.
pub struct Staging {
    gpu: u64,
    texture: ID3D11Texture2D,
    width: u32,
    height: u32,
    family: u32,
}

/// One plane of the converter's picture: the target the shader draws it in and the staging texture it is read back from.
struct Plane {
    target: ID3D11Texture2D,
    view: ID3D11RenderTargetView,
    staging: ID3D11Texture2D,
    width: u32,
    height: u32,
}

/// What turns pictures of one size and format into I420 on the card (a copy of the sender's texture, the shaders, a target per plane), used with the Gpu that made it.
pub struct Converter {
    gpu: u64,
    family: u32,
    source: ID3D11Texture2D,
    source_view: ID3D11ShaderResourceView,
    vertex: ID3D11VertexShader,
    luma_shader: ID3D11PixelShader,
    chroma_shader: ID3D11PixelShader,
    raster: ID3D11RasterizerState,
    luma: Plane,
    u: Plane,
    v: Plane,
    width: u32,
    height: u32,
    /// Makes the next convert fail, for the tests of what comes after a failure.
    #[cfg(test)]
    pub(crate) fail_next: std::sync::atomic::AtomicBool,
}

/// The bytes a pixel takes in every format read back here.
const BYTES_PER_PIXEL: usize = 4;

/// The family of a four-byte format, within which Direct3D copies; None for every other format.
fn family_of(format: u32) -> Option<u32> {
    planes::card_formats(format).map(|(typeless, _)| typeless)
}

/// Direct3D leaves a copy between textures that don't match undefined, so one is refused here.
fn same_picture(into: (u32, u32, u32), from: (u32, u32, Option<u32>)) -> Result<(), String> {
    if (into.0, into.1) != (from.0, from.1) {
        return Err(format!("the texture is {}x{} but the copy {}x{}", from.0, from.1, into.0, into.1));
    }
    if Some(into.2) != from.2 {
        return Err("the texture's format doesn't match the copy's".into());
    }
    Ok(())
}

/// A D3D11 device and its immediate context. Direct3D lets one thread at a time use that context, so everything that does takes `&mut self`.
pub struct Gpu {
    id: u64,
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    /// For the log: which graphics adapter this is.
    pub adapter: String,
    /// The adapter's locally unique id (0 when it can't be told), which tells two cards of one laptop apart.
    pub luid: u64,
    /// How many of the next map attempts report the card as still drawing, for the tests of waiting.
    #[cfg(test)]
    pub(crate) busy: std::sync::atomic::AtomicU32,
}

fn next_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// A mapped staging texture, unmapped when dropped.
struct Mapped<'a> {
    context: &'a ID3D11DeviceContext,
    texture: &'a ID3D11Texture2D,
    map: D3D11_MAPPED_SUBRESOURCE,
}

impl Mapped<'_> {
    /// Appends the texture's `height` rows of `row` bytes to `out`, packed; None for a map that can't hold them.
    fn append(&self, row: usize, height: usize, out: &mut Vec<u8>) -> Option<()> {
        // SAFETY: a mapped staging texture holds its rows RowPitch bytes apart, each as wide as the texture; row and height are the texture's own
        unsafe { planes::append_rows(self.map.pData.cast_const().cast(), self.map.RowPitch as usize, row, height, out) }
    }
}

impl Drop for Mapped<'_> {
    fn drop(&mut self) {
        // SAFETY: mapped by map_when_ready on this context, unmapped once
        unsafe { self.context.Unmap(self.texture, 0) };
    }
}

/// The locally unique id of the adapter a device is on, 0 when it can't be had.
fn luid_of(device: &ID3D11Device) -> u64 {
    // SAFETY: plain COM calls on the device and the objects it gives back
    let desc = unsafe { device.cast::<IDXGIDevice>().and_then(|d| d.GetAdapter()).and_then(|a| a.GetDesc()) };
    desc.map_or(0, |d| (u64::from(d.AdapterLuid.HighPart as u32) << 32) | u64::from(d.AdapterLuid.LowPart))
}

impl Gpu {
    /// A device on graphics adapter number `adapter` of the system, or on the default one for None.
    pub fn new(adapter: Option<u32>) -> Result<Gpu, String> {
        let (chosen, driver, name) = match adapter {
            None => (None, D3D_DRIVER_TYPE_HARDWARE, "the default adapter".to_string()),
            Some(index) => {
                // SAFETY: plain COM calls on objects made here
                let (found, name) = unsafe {
                    let factory: IDXGIFactory1 = CreateDXGIFactory1().map_err(|e| format!("DXGI: {e}"))?;
                    let found = factory.EnumAdapters1(index).map_err(|e| format!("adapter {index}: {e}"))?;
                    let desc = found.GetDesc1().map_err(|e| format!("adapter {index}: {e}"))?;
                    let end = desc.Description.iter().position(|c| *c == 0).unwrap_or(desc.Description.len());
                    (found.cast::<IDXGIAdapter>().map_err(|e| format!("adapter {index}: {e}"))?, String::from_utf16_lossy(&desc.Description[..end]))
                };
                (Some(found), D3D_DRIVER_TYPE_UNKNOWN, name)
            }
        };
        let levels: [D3D_FEATURE_LEVEL; 3] = [D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_10_1, D3D_FEATURE_LEVEL_10_0];
        let (mut device, mut context) = (None, None);
        // SAFETY: the out pointers are valid Options, the adapter (if any) is alive for the call
        unsafe {
            D3D11CreateDevice(chosen.as_ref(), driver, HMODULE(std::ptr::null_mut()), D3D11_CREATE_DEVICE_BGRA_SUPPORT, Some(&levels), D3D11_SDK_VERSION, Some(&mut device), None, Some(&mut context))
                .map_err(|e| format!("Direct3D on {name}: {e}"))?;
        }
        match (device, context) {
            (Some(device), Some(context)) => {
                let luid = luid_of(&device);
                Ok(Gpu { id: next_id(), device, context, adapter: name, luid, #[cfg(test)] busy: std::sync::atomic::AtomicU32::new(0) })
            }
            _ => Err(format!("Direct3D on {name} gave no device")),
        }
    }

    /// How many graphics adapters the system has.
    pub fn adapter_count() -> u32 {
        // SAFETY: plain COM calls on a factory made here
        unsafe {
            let Ok(factory) = CreateDXGIFactory1::<IDXGIFactory1>() else { return 0 };
            (0..).take_while(|i| factory.EnumAdapters1(*i).is_ok()).count() as u32
        }
    }

    /// The texture behind a share handle a sender published, if this device is on the adapter the sender's texture lives on.
    pub fn open_shared(&self, handle: u32) -> Result<SharedTexture, String> {
        let mut opened: Option<ID3D11Texture2D> = None;
        // SAFETY: a share handle is only a number, which the device checks; opened is a valid out Option
        unsafe { self.device.OpenSharedResource(HANDLE(handle as usize as *mut c_void), &mut opened) }.map_err(|e| format!("opening the shared texture: {e}"))?;
        let texture = opened.ok_or("opening the shared texture gave nothing")?;
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        // SAFETY: desc is a valid out buffer
        unsafe { texture.GetDesc(&mut desc) };
        if desc.SampleDesc.Count != 1 {
            return Err("the shared texture is multisampled, which can't be read".into());
        }
        Ok(SharedTexture {
            gpu: self.id, texture, width: desc.Width, height: desc.Height, format: desc.Format.0 as u32, keyed: desc.MiscFlags & D3D11_RESOURCE_MISC_SHARED_KEYEDMUTEX.0 as u32 != 0,
        })
    }

    /// Refuses what another device made, which Direct3D mustn't be handed.
    fn own(&self, gpu: u64) -> Result<(), String> {
        if gpu == self.id {
            Ok(())
        } else {
            Err("the texture belongs to another device".into())
        }
    }

    /// A staging texture to read copies of `like` from, which has to be in a format of four bytes a pixel.
    pub fn staging(&self, like: &SharedTexture) -> Result<Staging, String> {
        self.own(like.gpu)?;
        let family = family_of(like.format).ok_or_else(|| format!("DXGI format {} can't be read back", like.format))?;
        let desc = D3D11_TEXTURE2D_DESC {
            Width: like.width,
            Height: like.height,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT(like.format as i32),
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            MiscFlags: 0,
        };
        let mut made: Option<ID3D11Texture2D> = None;
        // SAFETY: desc is valid for the call and made is a valid out Option
        unsafe { self.device.CreateTexture2D(&desc, None, Some(&mut made)) }.map_err(|e| format!("making the staging texture: {e}"))?;
        Ok(Staging { gpu: self.id, texture: made.ok_or("making the staging texture gave nothing")?, width: like.width, height: like.height, family })
    }

    /// Copies the shared texture into the staging one and sends it to the graphics card, which the caller's lock has to cover; the copy is
    /// done by the time `read` returns.
    pub fn copy(&mut self, into: &Staging, from: &SharedTexture) -> Result<(), String> {
        self.own(into.gpu)?;
        self.own(from.gpu)?;
        same_picture((into.width, into.height, into.family), (from.width, from.height, family_of(from.format)))?;
        // SAFETY: both textures belong to this device and match in size and format family
        unsafe {
            self.context.CopySubresourceRegion(&into.texture, 0, 0, 0, 0, &from.texture, 0, None);
            self.context.Flush();
        }
        Ok(())
    }

    /// The staging texture's pixels, rows packed with no padding, once the copy into it has finished; gives up at the deadline or when its stop is set.
    pub fn read(&mut self, from: &Staging, deadline: &Deadline) -> Result<Vec<u8>, ReadError> {
        self.own(from.gpu).map_err(ReadError::Failed)?;
        let mapped = self.map_when_ready(&from.texture, deadline, "reading the texture")?;
        let (row, height) = (from.width as usize * BYTES_PER_PIXEL, from.height as usize);
        let mut out = Vec::with_capacity(row * height);
        mapped.append(row, height, &mut out).ok_or_else(|| ReadError::Failed(format!("the card mapped rows of {} bytes for {row}", mapped.map.RowPitch)))?;
        Ok(out)
    }

    /// Maps a staging texture for reading as soon as the card is done with it. A plain Map would block with no way out when the card stalls, so this asks again
    /// with DO_NOT_WAIT until the deadline or the stop; the work is flushed first, as a poll never makes the card start it.
    fn map_when_ready<'a>(&'a self, texture: &'a ID3D11Texture2D, deadline: &Deadline, what: &str) -> Result<Mapped<'a>, ReadError> {
        // SAFETY: flushing the immediate context has no preconditions
        unsafe { self.context.Flush() };
        let polled = poll(deadline, || {
            #[cfg(test)]
            if self.busy.load(std::sync::atomic::Ordering::SeqCst) > 0 {
                self.busy.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
                return None;
            }
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            // SAFETY: mapped is a valid out buffer and the texture is a staging texture of this device
            match unsafe { self.context.Map(texture, 0, D3D11_MAP_READ, D3D11_MAP_FLAG_DO_NOT_WAIT.0 as u32, Some(&mut mapped)) } {
                Ok(()) => Some(Ok(mapped)),
                Err(e) if e.code() == DXGI_ERROR_WAS_STILL_DRAWING => None,
                Err(e) => Some(Err(format!("{what}: {e}"))),
            }
        });
        match polled {
            Polled::Ready(Ok(map)) => Ok(Mapped { context: &self.context, texture, map }),
            Polled::Ready(Err(why)) => Err(ReadError::Failed(why)),
            Polled::Cancelled => Err(ReadError::Cancelled),
            Polled::TimedOut => Err(ReadError::TimedOut),
        }
    }

    /// Whether the device has been removed or reset, as a driver does after a fault; nothing on it works any more.
    pub fn lost(&self) -> bool {
        // SAFETY: a plain query of the device
        unsafe { self.device.GetDeviceRemovedReason() }.is_err()
    }
}

impl Gpu {
    /// A texture of this device.
    fn make_texture(&self, (width, height): (u32, u32), format: DXGI_FORMAT, usage: D3D11_USAGE, bind: u32, cpu_access: u32) -> Result<ID3D11Texture2D, String> {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: format,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: usage,
            BindFlags: bind,
            CPUAccessFlags: cpu_access,
            MiscFlags: 0,
        };
        let mut made: Option<ID3D11Texture2D> = None;
        // SAFETY: desc is valid for the call and made is a valid out Option
        unsafe { self.device.CreateTexture2D(&desc, None, Some(&mut made)) }.map_err(|e| format!("making a {width}x{height} texture: {e}"))?;
        made.ok_or_else(|| "making a texture gave nothing".to_string())
    }

    fn make_plane(&self, size: (u32, u32)) -> Result<Plane, String> {
        let target = self.make_texture(size, DXGI_FORMAT_R8_UNORM, D3D11_USAGE_DEFAULT, D3D11_BIND_RENDER_TARGET.0 as u32, 0)?;
        let staging = self.make_texture(size, DXGI_FORMAT_R8_UNORM, D3D11_USAGE_STAGING, 0, D3D11_CPU_ACCESS_READ.0 as u32)?;
        let mut made: Option<ID3D11RenderTargetView> = None;
        // SAFETY: target is a live render target texture of this device and made is a valid out Option
        unsafe { self.device.CreateRenderTargetView(&target, None, Some(&mut made)) }.map_err(|e| format!("making a render target: {e}"))?;
        let view = made.ok_or("making a render target gave nothing")?;
        Ok(Plane { target, view, staging, width: size.0, height: size.1 })
    }

    /// What converts pictures like `like` to I420 on the card; made once for a texture.
    pub fn converter(&self, like: &SharedTexture) -> Result<Converter, String> {
        self.own(like.gpu)?;
        let (typeless, view_format) = planes::card_formats(like.format).ok_or_else(|| format!("the card can't convert DXGI format {}", like.format))?;
        let (width, height) = (like.width, like.height);
        if width == 0 || height == 0 {
            return Err("the picture has no size".into());
        }
        let (cw, ch) = planes::chroma_size(width, height);
        let source = self.make_texture((width, height), DXGI_FORMAT(typeless as i32), D3D11_USAGE_DEFAULT, D3D11_BIND_SHADER_RESOURCE.0 as u32, 0)?;
        let view_desc = D3D11_SHADER_RESOURCE_VIEW_DESC {
            Format: DXGI_FORMAT(view_format as i32),
            ViewDimension: D3D_SRV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_SHADER_RESOURCE_VIEW_DESC_0 { Texture2D: D3D11_TEX2D_SRV { MostDetailedMip: 0, MipLevels: 1 } },
        };
        let mut made_view: Option<ID3D11ShaderResourceView> = None;
        // SAFETY: source is a live texture of this device, view_desc is valid for the call and made_view is a valid out Option
        unsafe { self.device.CreateShaderResourceView(&source, Some(&view_desc), Some(&mut made_view)) }.map_err(|e| format!("making the shader's view: {e}"))?;
        let source_view = made_view.ok_or("making the shader's view gave nothing")?;
        let (mut vertex, mut luma_shader, mut chroma_shader): (Option<ID3D11VertexShader>, Option<ID3D11PixelShader>, Option<ID3D11PixelShader>) = (None, None, None);
        // SAFETY: the bytecode slices live for the whole program and the out Options are valid
        unsafe {
            self.device.CreateVertexShader(SHADER_VERTEX, None::<&ID3D11ClassLinkage>, Some(&mut vertex)).map_err(|e| format!("making the vertex shader: {e}"))?;
            self.device.CreatePixelShader(SHADER_LUMA, None::<&ID3D11ClassLinkage>, Some(&mut luma_shader)).map_err(|e| format!("making the luma shader: {e}"))?;
            self.device.CreatePixelShader(SHADER_CHROMA, None::<&ID3D11ClassLinkage>, Some(&mut chroma_shader)).map_err(|e| format!("making the chroma shader: {e}"))?;
        }
        let raster_desc = D3D11_RASTERIZER_DESC {
            FillMode: D3D11_FILL_SOLID,
            CullMode: D3D11_CULL_NONE,
            DepthClipEnable: true.into(),
            ..D3D11_RASTERIZER_DESC::default()
        };
        let mut raster: Option<ID3D11RasterizerState> = None;
        // SAFETY: raster_desc is valid for the call and raster is a valid out Option
        unsafe { self.device.CreateRasterizerState(&raster_desc, Some(&mut raster)) }.map_err(|e| format!("making the rasterizer state: {e}"))?;
        Ok(Converter {
            gpu: self.id,
            family: typeless,
            source,
            source_view,
            vertex: vertex.ok_or("making the vertex shader gave nothing")?,
            luma_shader: luma_shader.ok_or("making the luma shader gave nothing")?,
            chroma_shader: chroma_shader.ok_or("making the chroma shader gave nothing")?,
            raster: raster.ok_or("making the rasterizer state gave nothing")?,
            luma: self.make_plane((width, height))?,
            u: self.make_plane((cw, ch))?,
            v: self.make_plane((cw, ch))?,
            width,
            height,
            #[cfg(test)]
            fail_next: std::sync::atomic::AtomicBool::new(false),
        })
    }

    /// Copies the shared texture into the converter's own and sends it to the card; the caller's lock covers this and can be let go after, as the rest reads the copy.
    pub fn copy_to_converter(&mut self, into: &Converter, from: &SharedTexture) -> Result<(), String> {
        self.own(into.gpu)?;
        self.own(from.gpu)?;
        same_picture((into.width, into.height, into.family), (from.width, from.height, family_of(from.format)))?;
        // SAFETY: both textures belong to this device and match in size and format family
        unsafe {
            self.context.CopySubresourceRegion(&into.source, 0, 0, 0, 0, &from.texture, 0, None);
            self.context.Flush();
        }
        Ok(())
    }

    /// The picture last copied into the converter as I420 (luma, U, V, packed with no padding), made by the shaders; waits for the card to finish, until the deadline or the stop at the most.
    pub fn convert(&mut self, converter: &Converter, deadline: &Deadline) -> Result<Vec<u8>, ReadError> {
        self.own(converter.gpu).map_err(ReadError::Failed)?;
        #[cfg(test)]
        if converter.fail_next.swap(false, std::sync::atomic::Ordering::SeqCst) {
            return Err(ReadError::Failed("made to fail by a test".into()));
        }
        let viewport = |plane: &Plane| D3D11_VIEWPORT { TopLeftX: 0.0, TopLeftY: 0.0, Width: plane.width as f32, Height: plane.height as f32, MinDepth: 0.0, MaxDepth: 1.0 };
        let context = &self.context;
        // SAFETY: everything bound is a live object of this device that the converter keeps, the slices live through each call, and the state is cleared before the converter can go
        unsafe {
            context.IASetInputLayout(None::<&ID3D11InputLayout>);
            context.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            context.VSSetShader(&converter.vertex, None);
            context.RSSetState(&converter.raster);
            context.PSSetShaderResources(0, Some(&[Some(converter.source_view.clone())]));
            context.OMSetRenderTargets(Some(&[Some(converter.luma.view.clone())]), None::<&ID3D11DepthStencilView>);
            context.RSSetViewports(Some(&[viewport(&converter.luma)]));
            context.PSSetShader(&converter.luma_shader, None);
            context.Draw(3, 0);
            context.OMSetRenderTargets(Some(&[Some(converter.u.view.clone()), Some(converter.v.view.clone())]), None::<&ID3D11DepthStencilView>);
            context.RSSetViewports(Some(&[viewport(&converter.u)]));
            context.PSSetShader(&converter.chroma_shader, None);
            context.Draw(3, 0);
            context.ClearState();
            for plane in [&converter.luma, &converter.u, &converter.v] {
                context.CopyResource(&plane.staging, &plane.target);
            }
        }
        let mut out = Vec::with_capacity(planes::i420_len(converter.width, converter.height));
        for plane in [&converter.luma, &converter.u, &converter.v] {
            self.read_plane(plane, deadline, &mut out)?;
        }
        Ok(out)
    }

    /// Appends one plane's bytes, rows packed with no padding.
    fn read_plane(&self, plane: &Plane, deadline: &Deadline, out: &mut Vec<u8>) -> Result<(), ReadError> {
        let mapped = self.map_when_ready(&plane.staging, deadline, "reading a plane")?;
        let (row, height) = (plane.width as usize, plane.height as usize);
        mapped.append(row, height, out).ok_or_else(|| ReadError::Failed(format!("a plane's rows are {} bytes apart, shorter than the {row} they hold", mapped.map.RowPitch)))
    }

    /// Copies the picture last copied into the converter into the BGRA staging texture, for a frame the shaders failed on (`read` waits for it).
    pub fn copy_source(&mut self, into: &Staging, from: &Converter) -> Result<(), String> {
        self.own(into.gpu)?;
        self.own(from.gpu)?;
        same_picture((into.width, into.height, into.family), (from.width, from.height, Some(from.family)))?;
        // SAFETY: both textures belong to this device and match in size and format family
        unsafe { self.context.CopyResource(&into.texture, &from.source) };
        Ok(())
    }
}

/// A device that can open the texture behind `handle`, with the texture: the default adapter first, then each of the others, since the
/// sender's texture lives on one adapter and a laptop has two.
pub fn open_shared_texture(handle: u32) -> Result<(Gpu, SharedTexture), String> {
    let mut last = "no graphics adapter".to_string();
    let adapters = std::iter::once(None).chain((0..Gpu::adapter_count()).map(Some));
    for adapter in adapters {
        match Gpu::new(adapter).and_then(|gpu| gpu.open_shared(handle).map(|texture| (gpu, texture))) {
            Ok(found) => return Ok(found),
            Err(e) => last = e,
        }
    }
    Err(last)
}

pub mod sender;
#[cfg(test)]
pub(crate) mod testing;
#[cfg(test)]
mod tests;
