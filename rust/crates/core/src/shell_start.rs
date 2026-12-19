//! Starting a program through the Windows shell, which can ask for admin permission.

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use windows::core::PCWSTR;
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{SW_HIDE, SW_SHOWNORMAL};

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

/// ShellExecuteW; the error is the last error (ERROR_CANCELLED for a No at the prompt), or else the shell's own SE_ERR_* code.
pub fn shell_start(verb: &str, program: &Path, args: Option<&str>, folder: Option<&Path>, visible: bool) -> Result<(), i32> {
    let (verb, program) = (wide(verb.as_ref())?, wide(program.as_os_str())?);
    let args = args.map(|a| wide(a.as_ref())).transpose()?;
    let folder = folder.map(|f| wide(f.as_os_str())).transpose()?;
    let pointer = |text: &Option<Vec<u16>>| text.as_ref().map_or(PCWSTR::null(), |t| PCWSTR(t.as_ptr()));
    let show = if visible { SW_SHOWNORMAL } else { SW_HIDE };
    // Shell extensions can need a single-threaded apartment; a thread that already has another kind keeps it
    // SAFETY: no reserved pointer; a success is matched by CoUninitialize below, on this thread
    let initialised = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) }.is_ok();
    // SAFETY: each pointer is null where allowed, or NUL-terminated UTF-16 that outlives the call
    let result = unsafe { ShellExecuteW(None, PCWSTR(verb.as_ptr()), PCWSTR(program.as_ptr()), pointer(&args), pointer(&folder), show) };
    let result = result.0 as isize;
    // Read before anything else can replace it
    let last = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
    if initialised {
        // SAFETY: matches the CoInitializeEx above
        unsafe { CoUninitialize() };
    }
    match result {
        33.. => Ok(()),
        _ if last != 0 => Err(last),
        code => Err(code as i32),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_nul_inside_an_argument_is_refused() {
        let result = shell_start("open", Path::new("nothing.exe"), Some("a\0b"), None, false);
        assert_eq!(result, Err(ERROR_INVALID_PARAMETER));
    }
}
