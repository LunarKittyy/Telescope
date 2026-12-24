//! Starting a program as admin through the Windows shell, which asks for permission.

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::time::Duration;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_TIMEOUT};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE};
use windows::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject};
use windows::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW};
use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;

const ERROR_INVALID_HANDLE: i32 = 6;
const ERROR_INVALID_PARAMETER: i32 = 87;

/// NUL-terminated UTF-16; a NUL inside would cut the text short.
fn wide(text: &OsStr) -> Result<Vec<u16>, i32> {
    let mut units: Vec<u16> = text.encode_wide().collect();
    if units.contains(&0) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    units.push(0);
    Ok(units)
}

/// A program started as admin.
pub struct Admin(HANDLE);

impl Admin {
    /// Its exit code once it has ended, None while it still runs after limit.
    pub fn ended_within(&self, limit: Duration) -> Result<Option<i32>, i32> {
        // SAFETY: the process handle is open until this is dropped
        let waited = unsafe { WaitForSingleObject(self.0, limit.as_millis() as u32) };
        if waited == WAIT_TIMEOUT {
            return Ok(None);
        }
        let mut code = 0;
        // SAFETY: the same handle and a number that outlives the call
        unsafe { GetExitCodeProcess(self.0, &mut code) }.map_err(|e| code_of(&e))?;
        Ok(Some(code as i32))
    }
}

impl Drop for Admin {
    fn drop(&mut self) {
        // SAFETY: opened by ShellExecuteExW for this one owner
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// Windows' error code out of an HRESULT that wraps one.
fn code_of(e: &windows::core::Error) -> i32 {
    e.code().0 & 0xffff
}

/// Asks for admin permission and starts program with no window. The error is Windows' own, ERROR_CANCELLED for a No at the prompt.
pub fn run_as_admin(program: &Path, args: &str) -> Result<Admin, i32> {
    let (program, args) = (wide(program.as_os_str())?, wide(args.as_ref())?);
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
        lpVerb: w!("runas"),
        lpFile: PCWSTR(program.as_ptr()),
        lpParameters: PCWSTR(args.as_ptr()),
        nShow: SW_HIDE.0,
        ..Default::default()
    };
    // Shell extensions can need a single-threaded apartment; a thread that already has another kind keeps it
    // SAFETY: no reserved pointer; a success is matched by CoUninitialize below, on this thread
    let initialised = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) }.is_ok();
    // SAFETY: the size is the struct's own and its texts are NUL-terminated UTF-16 that outlives the call
    let started = unsafe { ShellExecuteExW(&mut info) }.map_err(|e| code_of(&e));
    if initialised {
        // SAFETY: matches the CoInitializeEx above
        unsafe { CoUninitialize() };
    }
    started?;
    if info.hProcess.is_invalid() { Err(ERROR_INVALID_HANDLE) } else { Ok(Admin(info.hProcess)) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_nul_inside_an_argument_is_refused() {
        assert_eq!(run_as_admin(Path::new("nothing.exe"), "a\0b").err(), Some(ERROR_INVALID_PARAMETER));
    }
}
