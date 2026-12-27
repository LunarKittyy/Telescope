//! A Spout sender's half of Spout2 on Windows: a shareable texture on a device of ours, the file mapping that tells receivers about it, the entry in the sender list, the
//! mutex that keeps receivers from reading mid-write and the frame counter. Gone from the list and closed when dropped.
//!
//! What this leaves out against Spout2's own sender (2.007, from memory): it never asks whether the texture is shared with a keyed mutex (it isn't, the named access
//! mutex is used), and a sender that is the active one when it ends leaves the active name empty rather than handing it to another sender.

use super::super::protocol::{self, SharedTextureInfo};
use super::{Gpu, SharedMemory, LOCK_WAIT_MS};
use crate::shared_region::Region;
use crate::win::{owned, raw, wide, Mutex, View};
use ::windows::core::{Interface, PCWSTR};
use ::windows::Win32::Foundation::HANDLE;
use ::windows::Win32::Graphics::Direct3D11::{
    ID3D11Texture2D, D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_RESOURCE_MISC_SHARED, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT,
};
use ::windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use ::windows::Win32::Graphics::Dxgi::IDXGIResource;
use ::windows::Win32::System::Threading::{CreateSemaphoreW, ReleaseSemaphore};
use std::ffi::c_void;
use std::os::windows::io::OwnedHandle;

/// How many names Spout's sender list holds when the first sender makes it.
const LIST_CAPACITY: usize = 10;
/// How long nothing may be left of a sender before its name goes from a full list.
const ENDED_FOR: std::time::Duration = std::time::Duration::from_millis(500);
/// The DXGI number of the texture's format, B8G8R8A8_UNORM.
const FORMAT: u32 = 87;

/// A writable named file mapping with the mutex Spout keeps beside it.
struct Mapping {
    view: View,
    mutex: Mutex,
    /// Whether another sender or program had made the mapping before this call.
    existed: bool,
}

fn mutex_named(name: &str) -> Result<Mutex, String> {
    Mutex::create(name).map_err(|e| format!("making the lock {name}: {e}"))
}

impl Mapping {
    /// The mapping called `name` with at least `bytes` bytes (made if nothing has), and its mutex.
    fn create(name: &str, bytes: usize) -> Result<Mapping, String> {
        let (view, made) = View::create(name, bytes).ok_or_else(|| format!("making the shared memory {name}"))?;
        if view.len() < bytes {
            return Err(format!("the shared memory {name} is smaller than a sender needs"));
        }
        Ok(Mapping { view, mutex: mutex_named(&protocol::map_mutex(name))?, existed: !made })
    }

    /// Runs `f` on the mapped bytes while holding the mapping's mutex; None if its holder doesn't let go in time.
    fn locked<R>(&mut self, f: impl FnOnce(Region<'_>) -> R) -> Option<R> {
        let _held = self.mutex.lock(LOCK_WAIT_MS)?;
        Some(f(self.view.region()))
    }
}

/// A sender that shares BGRA pictures of one size.
pub struct TextureSender {
    gpu: Gpu,
    texture: ID3D11Texture2D,
    /// The texture of the size it was changed to, which receivers hear of once a picture is in it.
    coming: Option<ID3D11Texture2D>,
    width: u32,
    height: u32,
    name: String,
    list: Mapping,
    info: Mapping,
    access: Mutex,
    count: OwnedHandle,
    listed: bool,
    active: Option<Mapping>,
}

impl TextureSender {
    /// Makes the sender `name` for pictures of this size and lists it; Err when the name is taken, the list is full or the card won't share a texture.
    pub fn new(name: &str, width: u32, height: u32) -> Result<TextureSender, String> {
        if name.is_empty() || name.len() >= protocol::NAME_LEN || name.contains('\0') {
            return Err("the sender's name doesn't fit Spout's list".into());
        }
        if width == 0 || height == 0 {
            return Err("the picture has no size".into());
        }
        // The sender's own mapping first: one that is there already belongs to a running sender (or one a receiver still holds) of that name
        let mut info = Mapping::create(name, SharedTextureInfo::SIZE)?;
        if info.existed {
            return Err(format!("a sender called {name} is already running"));
        }
        let gpu = Gpu::new(None)?;
        let texture = make_shared_texture(&gpu, width, height)?;
        let access = mutex_named(&protocol::access_mutex(name))?;
        let count_name = wide(&protocol::count_semaphore(name));
        // The count starts at 1 so receivers read 0 until a first frame, as Spout's own counter does
        // SAFETY: NUL-terminated name that outlives the call; the handle returned is ours
        let count = unsafe { CreateSemaphoreW(None, 1, i32::MAX, PCWSTR(count_name.as_ptr())).map(|h| owned(h)) }.map_err(|e| format!("making the frame counter: {e}"))?;
        write_info(&mut info, &texture, width, height)?;
        let list = Mapping::create(protocol::NAMES_MAP, LIST_CAPACITY * protocol::NAME_LEN)?;
        let active = Mapping::create(protocol::ACTIVE_MAP, protocol::NAME_LEN).ok();
        let mut sender = TextureSender { gpu, texture, coming: None, width, height, name: name.to_string(), list, info, access, count, listed: false, active };
        sender.list_name()?;
        sender.claim_active();
        Ok(sender)
    }

    /// Makes this the active sender when none is, or the one named is gone.
    fn claim_active(&mut self) {
        let name = self.name.clone();
        let Some(active) = self.active.as_mut() else { return };
        let _ = active.locked(|mut memory| {
            let held = memory.to_vec(0, protocol::NAME_LEN);
            let current = String::from_utf8_lossy(&held[..held.iter().position(|b| *b == 0).unwrap_or(held.len())]).into_owned();
            // A name whose sender has no mapping any more is a leftover
            if current.is_empty() || SharedMemory::open(&current).is_none() {
                memory.fill(0, protocol::NAME_LEN, 0);
                memory.write(0, name.as_bytes());
            }
        });
    }

    /// Empties the active name when it is this sender's.
    fn release_active(&mut self) {
        let name = self.name.clone();
        let Some(active) = self.active.as_mut() else { return };
        let _ = active.locked(|mut memory| {
            if protocol::parse_names(&memory.to_vec(0, protocol::NAME_LEN)).first() == Some(&name) {
                memory.fill(0, protocol::NAME_LEN, 0);
            }
        });
    }

    /// Shares pictures of another size from now on under the same name, mapping and counter. Receivers keep the picture they have until `send` has the first one of the new size.
    /// Ok(false) when a receiver holds the picture just now: nothing changed, and the sender (and so its place in the list) stays as it is for another try.
    pub fn resize(&mut self, width: u32, height: u32) -> Result<bool, String> {
        if width == 0 || height == 0 {
            return Err("the picture has no size".into());
        }
        if (width, height) == (self.width, self.height) {
            return Ok(true);
        }
        let texture = make_shared_texture(&self.gpu, width, height)?;
        if self.access.lock(LOCK_WAIT_MS).is_none() {
            return Ok(false);
        }
        self.coming = Some(texture);
        (self.width, self.height) = (width, height);
        Ok(true)
    }

    /// Adds the name to the sender list, in the place of one that ended without taking its name off if there is no other.
    fn list_name(&mut self) -> Result<(), String> {
        if !self.take_place()? {
            self.drop_ended_names();
            if !self.take_place()? {
                return Err("Spout's list of senders is full".to_string());
            }
        }
        self.listed = true;
        Ok(())
    }

    /// Writes the name at the end of the list; false when all places are taken.
    fn take_place(&mut self) -> Result<bool, String> {
        let name = self.name.clone();
        self.list
            .locked(|mut memory| {
                // Spout's default of ten, though the mapping is a page long, so no sender takes a place a program with the default would not have
                let slots = LIST_CAPACITY.min(memory.len() / protocol::NAME_LEN);
                let list = memory.to_vec(0, memory.len());
                // A name listed with no sender behind it (its program ended before taking it off) is ours to take over
                if protocol::parse_names(&list).contains(&name) {
                    return true;
                }
                let taken = protocol::places_taken(&list);
                if taken >= slots {
                    return false;
                }
                memory.fill(taken * protocol::NAME_LEN, protocol::NAME_LEN, 0);
                memory.write(taken * protocol::NAME_LEN, name.as_bytes());
                true
            })
            .ok_or_else(|| "Spout's list of senders is busy".to_string())
    }

    /// Takes the names off the list that no program has anything open for, now and a moment later: a sender that is just starting lists its
    /// name shortly before it makes its memory.
    fn drop_ended_names(&mut self) {
        let Some(names) = self.list.locked(|memory| protocol::parse_names(&memory.to_vec(0, memory.len()))) else { return };
        let mut ended: Vec<String> = names.into_iter().filter(|name| super::has_ended(name)).collect();
        if ended.is_empty() {
            return;
        }
        std::thread::sleep(ENDED_FOR);
        let _ = self.list.locked(|mut memory| {
            ended.retain(|name| super::has_ended(name));
            let left = protocol::without_names(&memory.to_vec(0, memory.len()), &ended);
            memory.write(0, &left);
        });
        log::info!("Took senders that ended off Spout's full list: {}", ended.join(", "));
    }

    /// Takes the name off the sender list, closing the gap.
    fn unlist_name(&mut self) {
        let name = [self.name.clone()];
        let _ = self.list.locked(|mut memory| {
            let left = protocol::without_names(&memory.to_vec(0, memory.len()), &name);
            memory.write(0, &left);
        });
    }

    /// Puts the next picture in the shared texture (B, G, R, A per pixel, top row first, at the size given to `new`) and counts the frame. A picture a receiver
    /// is still reading from is dropped, as the next one is a frame away.
    pub fn send(&mut self, bgra: &[u8]) -> Result<(), String> {
        let (row, rows) = (self.width as usize * 4, self.height as usize);
        if bgra.len() != row * rows {
            return Err(format!("a picture of {} bytes for a {}x{} sender", bgra.len(), self.width, self.height));
        }
        if self.gpu.lost() {
            return Err("the graphics card was reset".into());
        }
        // Nobody reads a texture that is still coming, so it is filled before the lock
        if let Some(coming) = &self.coming {
            self.upload(coming, bgra, row);
        }
        let Some(held) = self.access.lock(LOCK_WAIT_MS) else { return Ok(()) };
        if let Some(coming) = self.coming.take() {
            write_info(&mut self.info, &coming, self.width, self.height)?;
            self.texture = coming;
        } else {
            self.upload(&self.texture, bgra, row);
        }
        drop(held);
        // SAFETY: a live semaphore; a count at its limit fails, which a frame counter can do without
        unsafe {
            let _ = ReleaseSemaphore(raw(&self.count), 1, None);
        }
        Ok(())
    }

    /// Puts a picture `send` has checked into a texture of this device.
    fn upload(&self, texture: &ID3D11Texture2D, bgra: &[u8], row: usize) {
        // SAFETY: the texture is a default-usage texture of this device and bgra holds `rows` rows of `row` bytes, as the pitch says
        unsafe {
            self.gpu.context.UpdateSubresource(texture, 0, None, bgra.as_ptr() as *const c_void, row as u32, 0);
            self.gpu.context.Flush();
        }
    }
}

impl Drop for TextureSender {
    fn drop(&mut self) {
        if self.listed {
            self.release_active();
            self.unlist_name();
        }
    }
}

/// A texture a receiver can open by share handle.
fn make_shared_texture(gpu: &Gpu, width: u32, height: u32) -> Result<ID3D11Texture2D, String> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: width,
        Height: height,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: (D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_RENDER_TARGET.0) as u32,
        CPUAccessFlags: 0,
        MiscFlags: D3D11_RESOURCE_MISC_SHARED.0 as u32,
    };
    let mut made: Option<ID3D11Texture2D> = None;
    // SAFETY: desc is valid for the call and made is a valid out Option
    unsafe { gpu.device.CreateTexture2D(&desc, None, Some(&mut made)) }.map_err(|e| format!("making the {width}x{height} shared texture: {e}"))?;
    made.ok_or_else(|| "making the shared texture gave nothing".to_string())
}

/// The legacy share handle of a texture, which Spout publishes as 32 bits.
fn share_handle(texture: &ID3D11Texture2D) -> Result<u32, String> {
    // SAFETY: plain COM calls on a live texture
    let handle: HANDLE = unsafe { texture.cast::<IDXGIResource>().and_then(|r| r.GetSharedHandle()) }.map_err(|e| format!("sharing the texture: {e}"))?;
    Ok(handle.0 as usize as u32)
}

/// Writes what receivers read about the texture into the sender's info mapping.
fn write_info(info: &mut Mapping, texture: &ID3D11Texture2D, width: u32, height: u32) -> Result<(), String> {
    let description = protocol::description_of(&super::own_program());
    let bytes = SharedTextureInfo { share_handle: share_handle(texture)?, width, height, format: FORMAT, usage: 0, description, partner_id: 0 }.to_bytes();
    info.locked(|mut memory| memory.write(0, &bytes)).ok_or_else(|| "the sender's own memory is locked".to_string())
}

/// Holds the sender list open with a name in it that no sender backs, as a program that ended without taking its name off leaves it.
#[cfg(test)]
pub struct StaleList {
    _list: Mapping,
}

#[cfg(test)]
impl StaleList {
    pub fn with(name: &str) -> StaleList {
        let mut list = Mapping::create(protocol::NAMES_MAP, LIST_CAPACITY * protocol::NAME_LEN).expect("the sender list");
        let name = name.to_string();
        list.locked(|mut memory| {
            let at = protocol::parse_names(&memory.to_vec(0, memory.len())).len() * protocol::NAME_LEN;
            memory.write(at, name.as_bytes());
        })
        .expect("the list's lock");
        StaleList { _list: list }
    }
}

/// The senders' names in the list, for tests that fill it.
#[cfg(test)]
pub const PLACES: usize = LIST_CAPACITY;

/// A receiver that holds a sender's access mutex, as OBS does while it reads the picture, until it is dropped.
#[cfg(test)]
pub struct HeldAccess {
    release: Option<std::sync::mpsc::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

#[cfg(test)]
impl HeldAccess {
    pub fn of(sender: &str) -> HeldAccess {
        let (release, wait) = std::sync::mpsc::channel::<()>();
        let (held, ready) = std::sync::mpsc::channel::<()>();
        let name = protocol::access_mutex(sender);
        let thread = std::thread::spawn(move || {
            let mutex = mutex_named(&name).expect("the access mutex");
            let _locked = mutex.lock(5000).expect("the receiver couldn't take the access mutex");
            held.send(()).unwrap();
            let _ = wait.recv();
        });
        ready.recv().expect("the receiver to hold the mutex");
        HeldAccess { release: Some(release), thread: Some(thread) }
    }
}

#[cfg(test)]
impl Drop for HeldAccess {
    fn drop(&mut self) {
        drop(self.release.take());
        let _ = self.thread.take().unwrap().join();
    }
}
