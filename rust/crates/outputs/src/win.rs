//! The Windows calls behind the outputs: shared memory, named events and mutexes. Also which camera is registered.

use ::windows::core::{GUID, PCWSTR, PWSTR};
use ::windows::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS, ERROR_SUCCESS, HANDLE, INVALID_HANDLE_VALUE, WAIT_ABANDONED, WAIT_OBJECT_0};
use ::windows::Win32::System::Com::CoTaskMemFree;
use ::windows::Win32::System::Memory::{
    CreateFileMappingW, MapViewOfFile, MemoryRegionInfo, OpenFileMappingW, QueryVirtualMemoryInformation, UnmapViewOfFile, VirtualQuery, FILE_MAP,
    FILE_MAP_READ, FILE_MAP_WRITE, MEMORY_BASIC_INFORMATION, MEMORY_MAPPED_VIEW_ADDRESS, MEM_COMMIT, PAGE_EXECUTE_READ, PAGE_EXECUTE_READWRITE,
    PAGE_EXECUTE_WRITECOPY, PAGE_GUARD, PAGE_NOACCESS, PAGE_READONLY, PAGE_READWRITE, PAGE_WRITECOPY, WIN32_MEMORY_REGION_INFORMATION,
};
use ::windows::Win32::System::Registry::{
    RegCloseKey, RegEnumKeyExW, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CLASSES_ROOT, HKEY_LOCAL_MACHINE, KEY_READ, REG_DWORD, REG_EXPAND_SZ, REG_SZ,
    REG_VALUE_TYPE,
};
use ::windows::Win32::System::SystemInformation::{GetSystemDirectoryW, OSVERSIONINFOW};
use ::windows::Win32::System::Threading::{
    CreateEventW, CreateMutexW, GetCurrentProcess, OpenEventW, OpenMutexW, ReleaseMutex, SetEvent, WaitForSingleObject, SYNCHRONIZATION_ACCESS_RIGHTS,
};
use crate::shared_region::Region;
use std::ffi::c_void;
use std::marker::PhantomData;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::ptr::NonNull;

pub const SYNCHRONIZE: u32 = 0x0010_0000;
pub const EVENT_MODIFY_STATE: u32 = 0x0002;

#[link(name = "shell32")]
extern "system" {
    // By hand: the windows crate's wrapper drops the string of a failed call, which is the caller's to free too
    fn SHGetKnownFolderPath(folder: *const GUID, flags: u32, token: HANDLE, path: *mut PWSTR) -> i32;
}

#[link(name = "ntdll")]
extern "system" {
    fn RtlGetVersion(info: *mut OSVERSIONINFOW) -> i32;
}

/// FOLDERID_ProgramFiles
const PROGRAM_FILES: GUID = GUID::from_u128(0x905e63b6_c1bf_494e_b29c_65b732d3d21a);

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Takes over a handle a successful call has just returned, to close it once when dropped.
///
/// # Safety
/// `handle` must be open, closed with CloseHandle and owned by nothing else.
pub unsafe fn owned(handle: HANDLE) -> OwnedHandle {
    // SAFETY: the caller hands over an open handle of its own
    unsafe { OwnedHandle::from_raw_handle(handle.0) }
}

/// The handle to pass to a call, which must not close it.
pub fn raw(handle: &OwnedHandle) -> HANDLE {
    HANDLE(handle.as_raw_handle())
}

/// Whether the object was got within `ms` (signalled, or left by an owner that died, which is ours all the same).
pub fn got(handle: &OwnedHandle, ms: u32) -> bool {
    // SAFETY: the borrow keeps the handle open for the whole wait
    let result = unsafe { WaitForSingleObject(raw(handle), ms) };
    result == WAIT_OBJECT_0 || result == WAIT_ABANDONED
}

/// A named auto-reset event.
pub struct Event(OwnedHandle);

impl Event {
    pub fn open(name: &str, access: u32) -> Option<Event> {
        let n = wide(name);
        // SAFETY: n is NUL-terminated and outlives the call; the handle returned is ours
        unsafe { OpenEventW(SYNCHRONIZATION_ACCESS_RIGHTS(access), false, PCWSTR(n.as_ptr())).ok().map(|h| Event(owned(h))) }
    }

    /// Opens the event, or makes it if nobody has yet.
    pub fn create(name: &str) -> Option<Event> {
        let n = wide(name);
        // SAFETY: n is NUL-terminated and outlives the call; the handle returned is ours
        unsafe { CreateEventW(None, false, false, PCWSTR(n.as_ptr())).ok().map(|h| Event(owned(h))) }
    }

    pub fn wait(&self, ms: u32) -> bool {
        got(&self.0, ms)
    }

    pub fn set(&self) {
        // SAFETY: the handle is open while self is borrowed
        let _ = unsafe { SetEvent(raw(&self.0)) };
    }
}

/// A named mutex, held through the guard `lock` gives.
pub struct Mutex(OwnedHandle);

impl Mutex {
    pub fn open(name: &str) -> Option<Mutex> {
        Mutex::open_with(name, SYNCHRONIZE)
    }

    pub fn open_with(name: &str, access: u32) -> Option<Mutex> {
        let n = wide(name);
        // SAFETY: n is NUL-terminated and outlives the call; the handle returned is ours
        unsafe { OpenMutexW(SYNCHRONIZATION_ACCESS_RIGHTS(access), false, PCWSTR(n.as_ptr())).ok().map(|h| Mutex(owned(h))) }
    }

    /// Opens the mutex, or makes it if nobody has yet.
    pub fn create(name: &str) -> ::windows::core::Result<Mutex> {
        let n = wide(name);
        // SAFETY: n is NUL-terminated and outlives the call; the handle returned is ours
        unsafe { CreateMutexW(None, false, PCWSTR(n.as_ptr())).map(|h| Mutex(owned(h))) }
    }

    /// Holds the mutex until the guard goes; None if its holder doesn't let go within `ms`.
    pub fn lock(&self, ms: u32) -> Option<Locked<'_>> {
        got(&self.0, ms).then(|| Locked { mutex: self, _one_thread: PhantomData })
    }
}

/// A held mutex, released when dropped. It can't leave the thread that got it, as only that one may release it.
pub struct Locked<'a> {
    mutex: &'a Mutex,
    _one_thread: PhantomData<*const ()>,
}

impl Drop for Locked<'_> {
    fn drop(&mut self) {
        // SAFETY: this thread got the mutex in lock, once for this guard
        let _ = unsafe { ReleaseMutex(raw(&self.mutex.0)) };
    }
}

/// The bytes of a view that can be used: none unless its first pages are committed and allow the access wanted.
fn usable(info: &MEMORY_BASIC_INFORMATION, writable: bool) -> usize {
    let mut allowed = PAGE_READWRITE.0 | PAGE_EXECUTE_READWRITE.0;
    if !writable {
        allowed |= PAGE_READONLY.0 | PAGE_WRITECOPY.0 | PAGE_EXECUTE_READ.0 | PAGE_EXECUTE_WRITECOPY.0;
    }
    if info.State != MEM_COMMIT || info.Protect.0 & (PAGE_GUARD.0 | PAGE_NOACCESS.0) != 0 || info.Protect.0 & allowed == 0 {
        return 0;
    }
    info.RegionSize.min(isize::MAX as usize)
}

/// WIN32_MEMORY_REGION_INFORMATION's MappedDataFile, MappedImage and MappedPhysical bits, which the windows crate gives no names. MappedPageFile
/// (1 << 3) isn't asked for, as an older Windows 10 may leave it empty.
const NOT_PLAIN_MEMORY: u32 = 1 << 1 | 1 << 2 | 1 << 4;

/// Whether the view at `at` is plain shared memory and not a file, a program's image or physical memory. Spout, UnityCapture and Telescope's
/// camera all make plain ones.
fn plain_memory(at: *const c_void) -> bool {
    let mut info = WIN32_MEMORY_REGION_INFORMATION::default();
    let size = std::mem::size_of::<WIN32_MEMORY_REGION_INFORMATION>();
    // SAFETY: info is an out buffer of the size given, and the address is only looked up
    let asked = unsafe { QueryVirtualMemoryInformation(GetCurrentProcess(), at, MemoryRegionInfo, (&raw mut info).cast(), size, None) };
    // SAFETY: both sides of the union are the same 32 bits
    asked.is_ok() && unsafe { info.Anonymous.Flags } & NOT_PLAIN_MEMORY == 0
}

/// A mapped view of a mapping, unmapped when dropped.
struct Mapped {
    _map: OwnedHandle,
    at: NonNull<u8>,
    len: usize,
}

// SAFETY: a view belongs to the process rather than to the thread that mapped it
unsafe impl Send for Mapped {}

impl Mapped {
    fn new(map: OwnedHandle, access: FILE_MAP, writable: bool) -> Option<Mapped> {
        // SAFETY: a live mapping handle; the whole mapping is asked for
        let view = unsafe { MapViewOfFile(raw(&map), access, 0, 0, 0) };
        let at = NonNull::new(view.Value.cast::<u8>())?;
        // Unmapped by Drop from here
        let mut mapped = Mapped { _map: map, at, len: 0 };
        if !plain_memory(view.Value) {
            return None;
        }
        let mut info = MEMORY_BASIC_INFORMATION::default();
        let size = std::mem::size_of::<MEMORY_BASIC_INFORMATION>();
        // SAFETY: info is an out buffer of the size given
        if unsafe { VirtualQuery(Some(view.Value), &mut info, size) } < size {
            return None;
        }
        mapped.len = usable(&info, writable);
        (mapped.len > 0).then_some(mapped)
    }

    fn open(name: &str, access: FILE_MAP, writable: bool) -> Option<Mapped> {
        let n = wide(name);
        // SAFETY: n is NUL-terminated and outlives the call; the handle returned is ours
        let map = unsafe { owned(OpenFileMappingW(access.0, false, PCWSTR(n.as_ptr())).ok()?) };
        Mapped::new(map, access, writable)
    }
}

impl Drop for Mapped {
    fn drop(&mut self) {
        // SAFETY: mapped in new, unmapped once
        let _ = unsafe { UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS { Value: self.at.as_ptr().cast::<c_void>() }) };
    }
}

/// A named mapping mapped whole, to read and write.
pub struct View(Mapped);

impl View {
    pub fn open(name: &str) -> Option<View> {
        Mapped::open(name, FILE_MAP_WRITE, true).map(View)
    }

    /// Makes the mapping of that many bytes, or opens it if it exists. True if it was made here.
    pub fn create(name: &str, bytes: usize) -> Option<(View, bool)> {
        let n = wide(name);
        // SAFETY: n is NUL-terminated and outlives the call; the error code is read straight after the call that sets it
        let (map, made) = unsafe {
            let handle = CreateFileMappingW(INVALID_HANDLE_VALUE, None, PAGE_READWRITE, (bytes as u64 >> 32) as u32, bytes as u32, PCWSTR(n.as_ptr())).ok()?;
            let made = GetLastError() != ERROR_ALREADY_EXISTS;
            (owned(handle), made)
        };
        Some((View(Mapped::new(map, FILE_MAP_WRITE, true)?), made))
    }

    /// The mapped size in bytes: whole pages, as a mapping can't be asked its exact size.
    pub fn len(&self) -> usize {
        self.0.len
    }

    pub fn is_empty(&self) -> bool {
        self.0.len == 0
    }

    pub fn region(&mut self) -> Region<'_> {
        // SAFETY: len committed, writable bytes stay mapped while self is borrowed; no reference to them is ever made
        unsafe { Region::new(self.0.at, self.0.len) }
    }
}

/// A named mapping mapped whole, to read only.
pub struct ReadView(Mapped);

impl ReadView {
    pub fn open(name: &str) -> Option<ReadView> {
        Mapped::open(name, FILE_MAP_READ, false).map(ReadView)
    }

    pub fn len(&self) -> usize {
        self.0.len
    }

    pub fn is_empty(&self) -> bool {
        self.0.len == 0
    }

    /// A private copy of the first `len` bytes, fewer if the mapping is smaller.
    pub fn to_vec(&self, len: usize) -> Vec<u8> {
        let mut out = vec![0u8; len.min(self.0.len)];
        // SAFETY: that many committed, readable bytes are mapped; another process may write them, which a byte copy tolerates
        unsafe { std::ptr::copy_nonoverlapping(self.0.at.as_ptr(), out.as_mut_ptr(), out.len()) };
        out
    }
}

/// Windows' own system folder (System32). Windows is asked, not PATH or %SystemRoot%: the programs started from it have to
/// be the real ones.
pub fn system_dir() -> Option<std::path::PathBuf> {
    let mut buf = [0u16; 260];
    // SAFETY: the buffer's length goes with it
    let n = unsafe { GetSystemDirectoryW(Some(&mut buf)) } as usize;
    (n > 0 && n < buf.len()).then(|| std::path::PathBuf::from(String::from_utf16_lossy(&buf[..n])))
}

/// A string Windows allocated for the caller.
struct TaskString(PWSTR);

impl Drop for TaskString {
    fn drop(&mut self) {
        // SAFETY: allocated by Windows for us to free; null is allowed
        unsafe { CoTaskMemFree(Some(self.0 .0 as *const c_void)) };
    }
}

/// Program Files from Windows' own setting (SHGetKnownFolderPath), not %ProgramFiles%, which whoever starts Telescope can point anywhere.
pub fn program_files() -> Option<std::path::PathBuf> {
    let mut out = TaskString(PWSTR::null());
    // SAFETY: a known folder id and a valid out pointer; a null token means the current user
    let result = unsafe { SHGetKnownFolderPath(&PROGRAM_FILES, 0, HANDLE::default(), &mut out.0) };
    if result != 0 || out.0.is_null() {
        return None;
    }
    // SAFETY: a successful call gave a NUL-terminated string
    let path = String::from_utf16_lossy(unsafe { out.0.as_wide() });
    Some(std::path::PathBuf::from(path))
}

/// Windows' build number (22000 and up is Windows 11), 0 if it can't be told.
pub fn windows_build() -> u32 {
    let mut info = OSVERSIONINFOW { dwOSVersionInfoSize: std::mem::size_of::<OSVERSIONINFOW>() as u32, ..Default::default() };
    // SAFETY: info is an out buffer whose size it says
    if unsafe { RtlGetVersion(&mut info) } == 0 {
        info.dwBuildNumber
    } else {
        0
    }
}

struct Key(HKEY);

impl Drop for Key {
    fn drop(&mut self) {
        // SAFETY: opened by RegOpenKeyExW, closed once
        let _ = unsafe { RegCloseKey(self.0) };
    }
}

fn open_key(root: HKEY, path: &str) -> Option<Key> {
    let p = wide(path);
    let mut out = HKEY::default();
    // SAFETY: p is NUL-terminated and out is a valid out value
    let result = unsafe { RegOpenKeyExW(root, PCWSTR(p.as_ptr()), None, KEY_READ, &mut out) };
    (result == ERROR_SUCCESS).then(|| Key(out))
}

fn query_string(key: &Key, name: &str) -> Option<String> {
    let n = wide(name);
    let text = |kind: REG_VALUE_TYPE| kind == REG_SZ || kind == REG_EXPAND_SZ;
    let mut kind = REG_VALUE_TYPE(0);
    let mut len = 0u32;
    // SAFETY: asks the type and size only
    let result = unsafe { RegQueryValueExW(key.0, PCWSTR(n.as_ptr()), None, Some(&mut kind), None, Some(&mut len)) };
    if result != ERROR_SUCCESS || !text(kind) {
        return None;
    }
    let mut buf = vec![0u16; (len as usize).div_ceil(2) + 1];
    let mut len = (buf.len() * 2) as u32;
    // SAFETY: len is the buffer's size in bytes
    let result = unsafe { RegQueryValueExW(key.0, PCWSTR(n.as_ptr()), None, Some(&mut kind), Some(buf.as_mut_ptr().cast()), Some(&mut len)) };
    // The value can have been replaced between the two calls
    if result != ERROR_SUCCESS || !text(kind) {
        return None;
    }
    let read = &buf[..(len as usize / 2).min(buf.len())];
    let end = read.iter().position(|&c| c == 0).unwrap_or(read.len());
    Some(String::from_utf16_lossy(&read[..end]))
}

fn query_dword(key: &Key, name: &str) -> Option<u32> {
    let n = wide(name);
    let mut kind = REG_VALUE_TYPE(0);
    let mut value = 0u32;
    let mut len = 4u32;
    // SAFETY: at most len bytes are written, the size of value
    let result = unsafe { RegQueryValueExW(key.0, PCWSTR(n.as_ptr()), None, Some(&mut kind), Some((&raw mut value).cast()), Some(&mut len)) };
    (result == ERROR_SUCCESS && kind == REG_DWORD && len == 4).then_some(value)
}

fn subkeys(key: &Key) -> Vec<String> {
    let mut out = Vec::new();
    for i in 0.. {
        let mut buf = [0u16; 512];
        let mut len = buf.len() as u32;
        // SAFETY: len is the buffer's length
        let result = unsafe { RegEnumKeyExW(key.0, i, Some(PWSTR(buf.as_mut_ptr())), &mut len, None, None, None, None) };
        if result != ERROR_SUCCESS {
            break;
        }
        out.push(String::from_utf16_lossy(&buf[..len as usize]));
    }
    out
}

/// A string value under HKEY_CLASSES_ROOT ("" for the default value).
pub fn classes_string(path: &str, name: &str) -> Option<String> {
    query_string(&open_key(HKEY_CLASSES_ROOT, path)?, name)
}

/// A string or number value under HKEY_CLASSES_ROOT, as a number.
pub fn classes_number(path: &str, name: &str) -> Option<i64> {
    let key = open_key(HKEY_CLASSES_ROOT, path)?;
    query_dword(&key, name).map(i64::from).or_else(|| query_string(&key, name)?.trim().parse().ok())
}

pub fn machine_string(path: &str, name: &str) -> Option<String> {
    query_string(&open_key(HKEY_LOCAL_MACHINE, path)?, name)
}

pub fn machine_subkeys(path: &str) -> Vec<String> {
    open_key(HKEY_LOCAL_MACHINE, path).map(|k| subkeys(&k)).unwrap_or_default()
}

pub fn classes_subkeys(path: &str) -> Vec<String> {
    open_key(HKEY_CLASSES_ROOT, path).map(|k| subkeys(&k)).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ::windows::Win32::System::Memory::SEC_RESERVE;

    #[test]
    fn a_view_shows_what_another_view_of_the_mapping_wrote() {
        let name = "Telescope test shared view";
        let (mut first, made) = View::create(name, 100).expect("a mapping");
        assert!(made && first.len() >= 100);
        let (_, made_again) = View::create(name, 100).expect("the same mapping");
        assert!(!made_again);
        first.region().write(4, b"abc");
        assert_eq!(ReadView::open(name).expect("a reader").to_vec(8), [0, 0, 0, 0, b'a', b'b', b'c', 0]);
        assert_eq!(View::open(name).expect("a writer").region().to_vec(4, 3), b"abc");
    }

    #[test]
    fn a_mapping_with_no_committed_memory_gives_no_view() {
        let name = "Telescope test reserved mapping";
        let n = wide(name);
        // SAFETY: n is NUL-terminated and outlives the call; the handle returned is ours
        let _reserved = unsafe { owned(CreateFileMappingW(INVALID_HANDLE_VALUE, None, PAGE_READWRITE | SEC_RESERVE, 0, 4096, PCWSTR(n.as_ptr())).expect("a mapping")) };
        assert!(View::open(name).is_none());
        assert!(ReadView::open(name).is_none());
    }

    #[test]
    fn a_mapping_of_a_file_gives_no_view() {
        let name = "Telescope test mapping of a file";
        let path = std::env::temp_dir().join(format!("telescope-mapping-{}", std::process::id()));
        std::fs::write(&path, [7u8; 4096]).expect("a file");
        let file = std::fs::File::options().read(true).write(true).open(&path).expect("the file");
        let n = wide(name);
        // SAFETY: the file is open, n is NUL-terminated and outlives the call; the handle returned is ours
        let of_a_file = unsafe { owned(CreateFileMappingW(HANDLE(file.as_raw_handle()), None, PAGE_READWRITE, 0, 4096, PCWSTR(n.as_ptr())).expect("a mapping")) };
        let (reader, writer, maker) = (ReadView::open(name).is_some(), View::open(name).is_some(), View::create(name, 4096).is_some());
        drop((of_a_file, file));
        let _ = std::fs::remove_file(&path);
        assert_eq!((reader, writer, maker), (false, false, false));
        let (made, _) = View::create(name, 4096).expect("the name is free again");
        assert!(ReadView::open(name).is_some());
        drop(made);
    }

    #[test]
    fn a_locked_mutex_is_let_go_when_the_guard_goes() {
        let name = "Telescope test mutex guard";
        let mutex = Mutex::create(name).expect("a mutex");
        let free_elsewhere = || std::thread::spawn(move || Mutex::open_with(name, SYNCHRONIZE).expect("the mutex").lock(0).is_some()).join().unwrap();
        let held = mutex.lock(0).expect("free");
        assert!(!free_elsewhere());
        drop(held);
        assert!(free_elsewhere());
    }

    #[test]
    fn what_windows_says_about_itself_can_be_read() {
        assert!(windows_build() > 7600);
        assert!(system_dir().expect("System32").join("kernel32.dll").is_file());
        assert!(program_files().expect("Program Files").is_dir());
        assert!(machine_string(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion", "ProductName").is_some());
        assert_eq!(machine_string(r"SOFTWARE\Telescope test no such key", "x"), None);
    }
}
