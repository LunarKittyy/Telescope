//! Starting a downloaded program as admin on Windows. It runs from a new folder in Program Files that only admins can change and that's
//! deleted once the program ends, or at the next sign-in if the computer restarts first. The download is copied there and that copy is what gets checked.

use crate::powershell::{self, GET_SHA256, OWN_MODULES};
use std::path::Path;

/// ERROR_CANCELLED: No at Windows' admin prompt.
const ERROR_CANCELLED: i32 = 1223;
const EXIT_CHANGED: i32 = 2;
const EXIT_ERROR: i32 = 5;
/// What the folders in Program Files are called, before a number of their own.
#[cfg(windows)]
const FOLDER: &str = "Telescope setup ";
/// The file the script leaves beside the program once that has started.
const STARTED: &str = "started";
/// The new folder's owner and rights: admins and the system change it, everyone reads it, and owning a file in it gives no more than that.
const RIGHTS: &str = "O:BAG:BAD:P(A;OICI;FA;;;BA)(A;OICI;FA;;;SY)(A;OICI;0x1200a9;;;BU)(A;OICI;RC;;;OW)";

/// What to start as admin.
#[derive(Clone, Copy, Debug)]
pub struct Download<'a> {
    pub file: &'a Path,
    /// What the file has to hash to, in hex.
    pub sha256: &'a str,
    /// The program to start when the file is a zip. Its files are unpacked beside each other first.
    pub program: Option<&'a str>,
    pub args: &'a str,
}

/// Why the program didn't start.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotStarted {
    /// No at the admin prompt.
    Refused,
    /// The copy doesn't have the right hash.
    Changed,
    /// Windows' error code or the script's.
    Failed(i32),
}

impl NotStarted {
    /// From the error code Windows gives when nothing got to run as admin.
    pub fn from_windows(code: i32) -> NotStarted {
        if code == ERROR_CANCELLED { NotStarted::Refused } else { NotStarted::Failed(code) }
    }
}

/// What the script's end says about a program nobody saw start. It ends after the program does, so 0 is one that was quick.
#[cfg(any(windows, test))]
fn ended(code: i32) -> Result<(), NotStarted> {
    match code {
        0 => Ok(()),
        EXIT_CHANGED => Err(NotStarted::Changed),
        code => Err(NotStarted::Failed(code)),
    }
}

/// The script that runs as admin. folder is the new folder's name in Program Files.
pub fn script(download: &Download, folder: &str) -> String {
    let name = download.file.file_name().unwrap_or_default().to_string_lossy();
    let (file, copy) = (powershell::text(&download.file.to_string_lossy()), powershell::text(&name));
    let (sha256, folder, rights) = (powershell::text(download.sha256), powershell::text(folder), powershell::text(RIGHTS));
    let (program, args) = (powershell::text(download.program.unwrap_or(&name)), powershell::text(download.args));
    // A setup that is one file unpacks itself into the temp folder and runs from there. One out of a pack can open a web page, and the browser
    // would take over a temp folder that goes
    let own_temp = if download.program.is_none() {
        r#"$temp = Join-Path $folder 'temp'
    [void][IO.Directory]::CreateDirectory($temp)
    foreach ($name in 'TEMP', 'TMP') { $start.EnvironmentVariables[$name] = $temp }
    "#
    } else {
        ""
    };
    let unpack = if download.program.is_some() {
        r#"Add-Type -AssemblyName System.IO.Compression.FileSystem
    $zip = [IO.Compression.ZipFile]::OpenRead($copy)
    try {
        foreach ($entry in $zip.Entries) {
            if ($entry.Name -and $entry.Name -eq $entry.FullName) { [IO.Compression.ZipFileExtensions]::ExtractToFile($entry, (Join-Path $folder $entry.Name)) }
        }
    } finally { $zip.Dispose() }
    "#
    } else {
        ""
    };
    format!(r#"$ErrorActionPreference = 'Stop'
trap {{ exit {EXIT_ERROR} }}
{OWN_MODULES}
{GET_SHA256}
$programs = [Environment]::GetFolderPath('ProgramFiles')
$own = {folder}
$folder = Join-Path $programs $own
if (Test-Path -LiteralPath $folder) {{ exit {EXIT_ERROR} }}
$rights = New-Object Security.AccessControl.DirectorySecurity
$rights.SetSecurityDescriptorSddlForm({rights})
# Should the computer restart before the end, or something still have the folder open then, Windows deletes it at the next sign-in
$later = [Microsoft.Win32.Registry]::LocalMachine.CreateSubKey('SOFTWARE\Microsoft\Windows\CurrentVersion\RunOnce')
$later.SetValue($own, ('rundll32.exe "' + [Environment]::SystemDirectory + '\advpack.dll",DelNodeRunDLL32 "' + $folder + '"'))
[void][IO.Directory]::CreateDirectory($folder, $rights)
try {{
    $copy = Join-Path $folder {copy}
    $from = [IO.File]::OpenRead({file})
    try {{
        $to = [IO.File]::Create($copy)
        try {{ $from.CopyTo($to) }} finally {{ $to.Dispose() }}
    }} finally {{ $from.Dispose() }}
    if ((Get-Sha256 $copy) -ne {sha256}) {{ exit {EXIT_CHANGED} }}
    {unpack}$start = New-Object Diagnostics.ProcessStartInfo
    $start.FileName = Join-Path $folder {program}
    $start.Arguments = {args}
    $start.WorkingDirectory = $folder
    $start.UseShellExecute = $false
    {own_temp}$running = [Diagnostics.Process]::Start($start)
    [IO.File]::WriteAllText((Join-Path $folder '{STARTED}'), '')
    $running.WaitForExit()
}} finally {{
    Remove-Item -LiteralPath $folder -Recurse -Force -ErrorAction SilentlyContinue
    if (-not (Test-Path -LiteralPath $folder)) {{ $later.DeleteValue($own, $false) }}
}}
exit 0
"#)
}

#[cfg(windows)]
pub use real::start;

#[cfg(windows)]
mod real {
    use super::*;
    use crate::shell_start;
    use std::path::PathBuf;
    use std::time::{Duration, SystemTime, UNIX_EPOCH};
    use windows::Win32::System::SystemInformation::GetSystemDirectoryW;

    /// A name no other run has.
    pub(super) fn folder_name() -> String {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos();
        format!("{FOLDER}{:x}{now:x}", std::process::id())
    }

    /// Windows' own PowerShell, from its system folder rather than PATH.
    pub(super) fn powershell_exe() -> PathBuf {
        let mut buf = [0u16; 260];
        // SAFETY: the buffer's length goes with it
        let n = unsafe { GetSystemDirectoryW(Some(&mut buf)) } as usize;
        PathBuf::from(String::from_utf16_lossy(&buf[..n.min(buf.len())])).join(r"WindowsPowerShell\v1.0\powershell.exe")
    }

    /// Asks for admin permission and starts the download, which goes on after this returns.
    pub fn start(download: &Download) -> Result<(), NotStarted> {
        let name = folder_name();
        let args = powershell::arguments(&script(download, &name)).join(" ");
        let admin = shell_start::run_as_admin(&powershell_exe(), &args).map_err(NotStarted::from_windows)?;
        // The folder is only looked at here, the script finds Program Files by itself
        let started = std::env::var_os("ProgramFiles").map(|p| PathBuf::from(p).join(&name).join(STARTED));
        loop {
            if let Some(code) = admin.ended_within(Duration::from_millis(100)).map_err(NotStarted::Failed)? {
                return ended(code);
            }
            if started.as_ref().is_some_and(|s| s.exists()) {
                return Ok(());
            }
        }
    }
}

#[cfg(not(windows))]
pub fn start(_download: &Download) -> Result<(), NotStarted> {
    Err(NotStarted::Failed(50)) // ERROR_NOT_SUPPORTED
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::powershell::testing::{text_after, ODD};

    fn at(script: &str, part: &str) -> usize {
        script.find(part).unwrap_or_else(|| panic!("no {part:?} in {script}"))
    }

    #[test]
    fn the_copy_is_checked_before_anything_in_the_folder_runs() {
        let download = Download { file: Path::new("pack.zip"), sha256: "ab12", program: Some("setup.exe"), args: "/quiet" };
        let script = script(&download, "Telescope setup 1");
        let steps = ["$later.SetValue($own", "CreateDirectory($folder, $rights)", "$from.CopyTo($to)", "(Get-Sha256 $copy) -ne", "ExtractToFile($entry", "$start.FileName = Join-Path $folder ",
                     "::Start($start)", "'started'", "$running.WaitForExit()", "Remove-Item -LiteralPath $folder", "$later.DeleteValue($own"].map(|part| at(&script, part));
        assert!(steps.is_sorted(), "{steps:?} in {script}");
        assert_eq!(text_after(&script, "$start.FileName = Join-Path $folder "), "setup.exe");
        assert_eq!([text_after(&script, "$copy) -ne "), text_after(&script, "$start.Arguments = ")], ["ab12", "/quiet"]);
    }

    #[test]
    fn a_program_that_isnt_packed_starts_from_its_copy() {
        let download = Download { file: &Path::new("folder").join("Setup.exe"), sha256: "ab12", program: None, args: "" };
        let script = script(&download, "Telescope setup 1");
        assert!(!script.contains("Compression"), "{script}");
        for place in ["$copy = Join-Path $folder ", "$start.FileName = Join-Path $folder "] {
            assert_eq!(text_after(&script, place), "Setup.exe");
        }
        assert_eq!(text_after(&script, "$from = [IO.File]::OpenRead("), download.file.to_string_lossy());
    }

    #[test]
    fn a_name_is_never_part_of_the_script() {
        for odd in ODD {
            let name = format!("Marker {odd}; calc {odd}");
            let download = Download { file: Path::new(&name), sha256: &name, program: Some(&name), args: &name };
            let script = script(&download, &name);
            assert!(script.is_ascii() && !script.contains("Marker") && !script.contains("calc"), "{odd:?}: {script}");
        }
    }

    /// Windows starts nothing with a command line of 32,767 characters or more.
    #[test]
    fn the_longest_folder_still_fits_a_command_line() {
        let file = "\u{2019}".repeat(260);
        let download = Download { file: Path::new(&file), sha256: &"a".repeat(64), program: Some("VBCABLE_Setup_x64.exe"), args: &"\u{2019}".repeat(320) };
        let length = powershell::arguments(&script(&download, &"a".repeat(60))).join(" ").len();
        assert!(length < 32_000, "{length}");
    }

    #[test]
    fn a_no_a_changed_file_and_a_failure_are_told_apart() {
        assert_eq!([NotStarted::from_windows(1223), NotStarted::from_windows(2)], [NotStarted::Refused, NotStarted::Failed(2)]);
        assert_eq!([ended(0), ended(EXIT_CHANGED), ended(EXIT_ERROR)], [Ok(()), Err(NotStarted::Changed), Err(NotStarted::Failed(EXIT_ERROR))]);
    }

    /// The script itself, for a computer where this already runs as admin, as on GitHub's.
    #[cfg(windows)]
    mod as_admin {
        use super::super::real::{folder_name, powershell_exe};
        use super::*;
        use std::path::PathBuf;
        use std::process::Command;

        /// Program Files, or None where this can't write there.
        fn programs() -> Option<PathBuf> {
            let programs = PathBuf::from(std::env::var_os("ProgramFiles")?);
            let probe = programs.join(format!("Telescope test {}", std::process::id()));
            let admin = std::fs::create_dir(&probe).and_then(|()| std::fs::remove_dir(&probe)).is_ok();
            assert!(admin || std::env::var_os("CI").is_none(), "GitHub's Windows runs everything as admin");
            admin.then_some(programs)
        }

        /// If Windows still has the folder down for its clean-up at the next sign-in.
        fn cleaned_later(folder: &str) -> bool {
            let look = format!("exit [int]($null -ne [Microsoft.Win32.Registry]::LocalMachine.OpenSubKey('SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\RunOnce').GetValue({}))", powershell::text(folder));
            Command::new(powershell_exe()).args(powershell::arguments(&look)).status().unwrap().code() == Some(1)
        }

        fn sha256(file: &Path) -> String {
            let find = format!("{GET_SHA256}\n[Console]::Out.Write((Get-Sha256 {}))", powershell::text(&file.to_string_lossy()));
            let out = Command::new(powershell_exe()).args(powershell::arguments(&find)).output().unwrap();
            String::from_utf8(out.stdout).unwrap()
        }

        /// A folder with a program that writes where it runs and its temp folder into the file it's given.
        fn downloaded(name: &str) -> (PathBuf, PathBuf) {
            let dir = crate::testing::scratch_dir(name);
            let setup = dir.join("Setup.exe");
            std::fs::copy(powershell_exe().ancestors().nth(3).unwrap().join("cmd.exe"), &setup).unwrap();
            (setup, dir.join("said.txt"))
        }

        fn run(download: &Download, folder: &str) -> i32 {
            Command::new(powershell_exe()).args(powershell::arguments(&script(download, folder))).status().unwrap().code().unwrap()
        }

        #[test]
        fn it_runs_from_the_copy_which_is_gone_afterwards() {
            let Some(programs) = programs() else { return };
            let (setup, said) = downloaded("admin-start");
            let (hash, folder) = (sha256(&setup), folder_name());
            let args = format!("/d /c echo %CD%^|%TEMP%> \"{}\"", said.display());
            assert_eq!(run(&Download { file: &setup, sha256: &hash, program: None, args: &args }, &folder), 0);
            let own = programs.join(&folder);
            assert_eq!(std::fs::read_to_string(&said).unwrap().trim(), format!("{0}|{0}\\temp", own.display()));
            assert!(!own.exists() && !cleaned_later(&folder));
        }

        #[test]
        fn only_admins_can_change_what_runs() {
            let Some(programs) = programs() else { return };
            let (setup, said) = downloaded("admin-start-rights");
            let (hash, folder) = (sha256(&setup), folder_name());
            let args = format!("/d /c icacls \"{}\" > \"{}\"", programs.join(&folder).join("Setup.exe").display(), said.display());
            assert_eq!(run(&Download { file: &setup, sha256: &hash, program: None, args: &args }, &folder), 0);
            let rights = std::fs::read_to_string(&said).unwrap();
            let lines: Vec<&str> = rights.lines().filter(|l| l.contains(":(")).collect();
            assert_eq!(lines.len(), 4, "{rights}");
            assert!(lines.iter().all(|l| l.contains("(RX)") || l.contains("(Rc)") || l.contains("(RC)") || l.contains(r"BUILTIN\Administrators:") || l.contains(r"NT AUTHORITY\SYSTEM:")), "{rights}");
        }

        #[test]
        fn a_file_that_changed_after_its_check_never_runs() {
            let Some(programs) = programs() else { return };
            let (setup, said) = downloaded("admin-start-changed");
            let (hash, folder) = (sha256(&setup), folder_name());
            let mut bytes = std::fs::read(&setup).unwrap();
            bytes.push(0);
            std::fs::write(&setup, bytes).unwrap();
            let args = format!("/d /c echo ran> \"{}\"", said.display());
            assert_eq!(run(&Download { file: &setup, sha256: &hash, program: None, args: &args }, &folder), EXIT_CHANGED);
            assert!(!said.exists() && !programs.join(&folder).exists());
        }

        #[test]
        fn a_pack_is_unpacked_beside_its_program() {
            let Some(_) = programs() else { return };
            let (setup, said) = downloaded("admin-start-pack");
            let pack = setup.with_file_name("pack.zip");
            std::fs::write(setup.with_file_name("beside.txt"), "beside").unwrap();
            let zip = format!("Compress-Archive -LiteralPath {}, {} -DestinationPath {}", powershell::text(&setup.to_string_lossy()), powershell::text(&setup.with_file_name("beside.txt").to_string_lossy()), powershell::text(&pack.to_string_lossy()));
            assert!(Command::new(powershell_exe()).args(powershell::arguments(&zip)).status().unwrap().success());
            let args = format!("/d /c copy beside.txt \"{}\"", said.display());
            assert_eq!(run(&Download { file: &pack, sha256: &sha256(&pack), program: Some("Setup.exe"), args: &args }, &folder_name()), 0);
            assert_eq!(std::fs::read_to_string(&said).unwrap(), "beside");
        }
    }
}
