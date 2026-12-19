//! Tests for moving to an installed copy.

use super::*;
use crate::update_guard::{failed_build, read_journal, write_journal};
use serde_json::json;
use std::cell::RefCell;
use std::collections::BTreeMap;
use telescope_core::testing::scratch_dir;

fn write(path: &Path, data: &[u8]) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, data).unwrap();
}

/// A folder where the installer put Telescope.
fn installed(root: &Path) -> PathBuf {
    let folder = root.join("Programs").join("Telescope");
    write(&folder.join(EXE_NAME), b"exe");
    write(&folder.join("unins000.exe"), b"un");
    folder
}

/// Everything an unzipped copy has, and files of the user's own beside them.
fn unzipped(folder: &Path, extras: &[&str]) -> PathBuf {
    for name in ["TelescopeDesktop.exe", "THIRD_PARTY_NOTICES.txt", "Telescope.apk", "TelescopeDesktop.old.exe", ".update.json"] {
        write(&folder.join(name), b"x");
    }
    for name in ["lib-123/PyQt6/Qt6Core.dll", "lib-99/PyQt6/Qt6Core.dll", "lib-99/python313.dll", "platform-tools/adb.exe",
                 "platform-tools/AdbWinApi.dll", "platform-tools/NOTICE", "unitycapture/UnityCaptureFilter64.dll", "unitycapture/LICENSE",
                 "virtualcamera/TelescopeCamera.dll", ".update-staging/x.dll"] {
        write(&folder.join(name), b"x");
    }
    for name in extras {
        write(&folder.join(name), b"theirs");
    }
    folder.to_path_buf()
}

fn names(folder: &Path) -> Vec<String> {
    let mut found: Vec<String> = std::fs::read_dir(folder).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    found.sort();
    found
}

/// Every path under folder, relative and with forward slashes, sorted.
fn tree(folder: &Path) -> Vec<String> {
    fn walk(base: &Path, dir: &Path, out: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            out.push(entry.path().strip_prefix(base).unwrap().to_string_lossy().replace('\\', "/"));
            if entry.file_type().unwrap().is_dir() {
                walk(base, &entry.path(), out);
            }
        }
    }
    let mut out = Vec::new();
    walk(folder, folder, &mut out);
    out.sort();
    out
}

/// A stand-in for the installer: its arguments, and how it ends.
struct Run {
    code: i32,
    fail: Option<fn() -> SetupRun>,
    calls: RefCell<Vec<Vec<String>>>,
}

impl Run {
    fn ok() -> Run {
        Run { code: 0, fail: None, calls: RefCell::new(Vec::new()) }
    }
    fn call(&self, argv: &[String]) -> SetupRun {
        self.calls.borrow_mut().push(argv.to_vec());
        match self.fail {
            Some(fail) => fail(),
            None => SetupRun::Exited(self.code),
        }
    }
}

fn install(run: &Run, setup: &Path, old: &Path, location: Option<PathBuf>, folders: &[PathBuf]) -> Result<InstallResult, UpdateError> {
    let (run_it, locate) = (|argv: &[String]| run.call(argv), || location.clone());
    install_with_setup(setup, old, 200, &SetupEnv { run: &run_it, locate: &locate, installed_build: &|_| None, folders })
}

/// Ops that hold back the named files for a number of tries, as an exiting copy does.
struct Held {
    counts: RefCell<std::collections::HashMap<String, u32>>,
    order: RefCell<Vec<String>>,
}

impl Held {
    fn new(held: &[(&str, u32)]) -> Held {
        Held { counts: RefCell::new(held.iter().map(|(n, c)| (n.to_string(), *c)).collect()), order: RefCell::new(Vec::new()) }
    }
    fn remove(&self, path: &Path) -> io::Result<()> {
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        self.order.borrow_mut().push(name.clone());
        let mut counts = self.counts.borrow_mut();
        if counts.get(&name).copied().unwrap_or(0) > 0 {
            *counts.get_mut(&name).unwrap() -= 1;
            return Err(io::Error::new(io::ErrorKind::PermissionDenied, "in use"));
        }
        update_guard::remove(path)
    }
}

fn removing(old: &Path, current: &Path, tries: u32, held: &Held, folders: &[PathBuf], adb_dest: PathBuf) -> bool {
    let remove = |p: &Path| held.remove(p);
    remove_unzipped_copy_with(old, current, tries, Duration::ZERO, folders, &Ops { remove: &remove, ours: &ours, adb_dest })
}

fn plain(old: &Path, current: &Path, adb_dest: PathBuf) -> bool {
    removing(old, current, 20, &Held::new(&[]), &[], adb_dest)
}

fn link_to(path: &Path, exe: &str) -> PathBuf {
    let mut bytes = b"L\x00\x00\x00".to_vec();
    bytes.extend([1u8; 40]);
    bytes.extend(exe.encode_utf16().flat_map(u16::to_le_bytes));
    bytes.extend([0, 0]);
    write(path, &bytes);
    path.to_path_buf()
}

#[test]
fn setup_runs_silently_clears_journal_notes_pending_move_and_handles_same_folder() {
    // Case 1: silent setup run, relaunch args, clears old journal, writes pending move atomically
    {
        let root = scratch_dir("move");
        let (inst, old) = (installed(&root), root.join("Downloads").join("Telescope"));
        std::fs::create_dir_all(&old).unwrap();
        write_journal(&inst, &json!({"platform": "windows", "to_build": 150, "state": "trial", "started": true})).unwrap();
        let run = Run::ok();
        let result = install(&run, &root.join("TelescopeSetup.exe"), &old, Some(inst.clone()), &[]).unwrap();
        assert_eq!(*run.calls.borrow(), [[root.join("TelescopeSetup.exe").to_string_lossy().into_owned(), "/VERYSILENT".into(), "/SUPPRESSMSGBOXES".into(),
                                          "/NORESTART".into(), "/SP-".into(), "/CURRENTUSER".into()]], "silent args");
        assert_eq!(result.relaunch, [inst.join(EXE_NAME).to_string_lossy().into_owned(), "--after-update".into(), "--moved-from".into(), old.to_string_lossy().into_owned()], "relaunch args");
        assert_eq!(read_journal(&inst), None, "old journal cleared");
        assert_eq!(pending_move(&inst), Some(old.clone()), "pending move noted");
        assert_eq!(failed_build(&old), None, "no failed build yet");
        let notes: Vec<String> = names(&inst).into_iter().filter(|n| n.starts_with(".moved-from")).collect();
        assert_eq!(notes, [".moved-from"], "pending move written atomically without leftover tmp");
    }

    // Case 2: installing over the same folder notes no move and deletes nothing
    {
        let root = scratch_dir("move");
        let inst = installed(&root);
        let result = install(&Run::ok(), &root.join("s.exe"), &inst, Some(inst.clone()), &[]).unwrap();
        assert!(!result.relaunch.contains(&"--moved-from".to_string()), "same installed folder");

        let old = unzipped(&root.join("Telescope"), &[]);
        let result = install(&Run::ok(), &root.join("s.exe"), &old, Some(old.clone()), &[]).unwrap();
        assert_eq!(result.relaunch, [old.join(EXE_NAME).to_string_lossy().into_owned(), "--after-update".into()], "same unzipped folder");
        assert_eq!(pending_move(&old), None, "same folder: no pending move");
        assert!(!plain(&old, &old, root.join("adb")), "same folder: refuses self-delete");
        assert!(old.join(EXE_NAME).exists());
    }
}

#[test]
fn once_the_installed_copy_is_started_the_old_one_holds_that_build_back() {
    let old = scratch_dir("move").join("Telescope");
    std::fs::create_dir_all(&old).unwrap();
    mark_started_elsewhere(0, &old);
    assert!(!old.join(update_guard::FAILED).exists(), "build 0 writes no marker");
    mark_started_elsewhere(200, &old);
    assert_eq!(failed_build(&old), Some(200), "it's only seen if the installed copy didn't start");
}

#[test]
fn a_pending_move_is_finished_at_a_later_start_and_forgotten_when_gone() {
    // Case 1: finishes once held files release and drops note
    {
        let root = scratch_dir("move");
        let (inst, old) = (installed(&root), unzipped(&root.join("Downloads").join("Telescope"), &[]));
        std::fs::write(inst.join(PENDING_MOVE), old.to_string_lossy().as_bytes()).unwrap();
        let held = Held::new(&[("Telescope.apk", 1000)]);
        let finish = || {
            let remove = |p: &Path| held.remove(p);
            let ops = Ops { remove: &remove, ours: &ours, adb_dest: root.join("adb") };
            finish_move_with(&old, &inst, &[], 20, Duration::ZERO, &ops)
        };
        assert!(!finish(), "held file prevents completion");
        assert_eq!(pending_move(&inst), Some(old.clone()), "still pending for next start");
        held.counts.borrow_mut().insert("Telescope.apk".into(), 0);
        assert!(finish(), "completes after release");
        assert!(!old.exists() && pending_move(&inst).is_none());
    }

    // Case 2: pending move to a missing folder is forgotten
    {
        let root = scratch_dir("move");
        let inst = installed(&root);
        std::fs::write(inst.join(PENDING_MOVE), root.join("gone").to_string_lossy().as_bytes()).unwrap();
        assert!(!finish_move_with(&root.join("gone"), &inst, &[], 20, Duration::ZERO, &Ops { remove: &update_guard::remove, ours: &ours, adb_dest: root.join("adb") }));
        assert_eq!(pending_move(&inst), None, "gone folder forgotten");
    }
}

#[test]
fn a_damaged_pending_move_note_is_ignored_and_removed() {
    for contents in [&b"C:\\Users\\\xc3"[..], b"\xff\xfe", b"", b"relative\\path", b"C:\\a\x00b"] {
        let inst = installed(&scratch_dir("move"));
        std::fs::write(inst.join(PENDING_MOVE), contents).unwrap(); // a cut-off write, say
        assert_eq!(pending_move(&inst), None, "{contents:?}");
        assert!(!inst.join(PENDING_MOVE).exists(), "not tried again at every start: {contents:?}");
    }
}

#[test]
fn bundled_adb_is_preserved_without_overwriting_downloaded_or_user_platform_tools() {
    // Case 1: bundled adb is kept for the installed copy
    {
        let root = scratch_dir("move");
        let (old, kept) = (unzipped(&root.join("Telescope"), &[]), root.join("LocalAppData").join("Telescope").join("platform-tools"));
        assert!(plain(&old, &installed(&root), kept.clone()));
        assert_eq!(names(&kept), ["AdbWinApi.dll", "NOTICE", "adb.exe"], "bundled adb kept");
        assert!(!old.exists());
    }

    // Case 2: existing downloaded adb is not overwritten
    {
        let root = scratch_dir("move");
        let kept = root.join("LocalAppData").join("Telescope").join("platform-tools");
        write(&kept.join("adb.exe"), b"newer");
        assert!(plain(&unzipped(&root.join("Telescope"), &[]), &installed(&root), kept.clone()));
        assert_eq!(std::fs::read(kept.join("adb.exe")).unwrap(), b"newer", "downloaded adb kept");
    }

    // Case 3: user's own platform-tools (with fastboot.exe) is not taken as Telescope's adb
    {
        let root = scratch_dir("move");
        let downloads = unzipped(&root.join("Downloads"), &[]);
        write(&downloads.join("platform-tools").join("fastboot.exe"), b"theirs");
        plain(&downloads, &installed(&root), root.join("LocalAppData").join("Telescope").join("platform-tools"));
        assert!(!root.join("LocalAppData").join("Telescope").exists(), "user platform-tools ignored");
    }

    // Case 4: downloaded_adb_dir path resolution matches adb_download.py
    let home = Path::new("/home/someone");
    assert_eq!(downloaded_adb_dir(Some("C:/Users/l/AppData/Local"), home), Path::new("C:/Users/l/AppData/Local/Telescope/platform-tools"));
    assert_eq!(downloaded_adb_dir(None, home), home.join("AppData").join("Local").join("Telescope").join("platform-tools"));
    assert_eq!(downloaded_adb_dir(Some(""), home), downloaded_adb_dir(None, home));
}

#[test]
fn a_failed_install_leaves_this_copy_as_it_is() {
    let cases: [(Run, Option<&str>, &str); 4] = [
        (Run { code: 5, ..Run::ok() }, None, "stopped (code 5)"),
        (Run { fail: Some(|| SetupRun::TimedOut), ..Run::ok() }, None, "took too long"),
        (Run { fail: Some(|| SetupRun::CouldNotStart(io::Error::from_raw_os_error(if cfg!(windows) { 5 } else { 13 }))), ..Run::ok() }, None, "Couldn't start the installer"),
        (Run::ok(), Some("nowhere"), "wasn't where expected"),
    ];
    for (run, locate, says) in cases {
        let root = scratch_dir("move");
        let old = root.join("old");
        write(&old.join(EXE_NAME), b"exe");
        let location = if locate.is_some() { None } else { Some(installed(&root)) };
        let err = install(&run, &root.join("s.exe"), &old, location, &[]).unwrap_err();
        assert!(err.0.contains(says), "{says}: {}", err.0);
        assert!(!err.0.contains("os error"), "the system's words, as Python's strerror: {}", err.0);
        assert!(old.join(EXE_NAME).exists());
    }

    // Installed folder without exe is also an error and writes no pending move
    let root = scratch_dir("move");
    let folder = root.join("Programs").join("Telescope");
    std::fs::create_dir_all(&folder).unwrap();
    let old = root.join("old");
    std::fs::create_dir_all(&old).unwrap();
    let err = install(&Run::ok(), &root.join("s.exe"), &old, Some(folder.clone()), &[]).unwrap_err();
    assert!(err.0.contains("wasn't where expected"), "missing exe: {}", err.0);
    assert!(!folder.join(PENDING_MOVE).exists());
}

/// The uninstall entry's values, as the fake registry keeps them.
#[derive(Default)]
struct Entry(RefCell<BTreeMap<String, String>>, RefCell<Vec<String>>);

impl Entry {
    fn with(values: &[(&str, &str)]) -> Entry {
        Entry(RefCell::new(values.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()), RefCell::default())
    }
    fn get(&self, name: &str) -> String {
        self.0.borrow().get(name).cloned().unwrap_or_default()
    }
}

impl Uninstall for Entry {
    fn read(&self, _hive: &str, _key: &str, name: &str) -> Option<String> {
        self.0.borrow().get(name).cloned()
    }
    fn write_text(&self, _key: &str, name: &str, value: &str) -> io::Result<()> {
        self.1.borrow_mut().push(name.into());
        self.0.borrow_mut().insert(name.into(), value.into());
        Ok(())
    }
    fn write_number(&self, key: &str, name: &str, value: u32) -> io::Result<()> {
        self.write_text(key, name, &value.to_string())
    }
}

#[test]
fn uninstall_entry_lookup_all_users_and_version_update() {
    // Case 1: HKCU InstallLocation lookup
    {
        struct Reg {
            opened: RefCell<Vec<(String, String, String)>>,
            value: Option<&'static str>,
        }
        impl Uninstall for Reg {
            fn read(&self, hive: &str, key: &str, name: &str) -> Option<String> {
                self.opened.borrow_mut().push((hive.into(), key.into(), name.into()));
                self.value.map(String::from)
            }
            fn write_text(&self, _key: &str, _name: &str, _value: &str) -> io::Result<()> { unreachable!() }
            fn write_number(&self, _key: &str, _name: &str, _value: u32) -> io::Result<()> { unreachable!() }
        }
        let reg = Reg { opened: RefCell::new(Vec::new()), value: Some(r"C:\Users\l\AppData\Local\Programs\Telescope\") };
        assert!(installed_location_in(&reg).is_some());
        assert_eq!(*reg.opened.borrow(), [("HKCU".to_string(),
            r"Software\Microsoft\Windows\CurrentVersion\Uninstall\{BF097F77-F8B9-4F70-B23C-0B500DB1A07C}_is1".to_string(), "InstallLocation".to_string())]);
        assert_eq!(installed_location_in(&Reg { opened: RefCell::new(Vec::new()), value: None }), None);
        assert_eq!(installed_location_in(&Reg { opened: RefCell::new(Vec::new()), value: Some("") }), None);
    }

    // Case 2: HKLM all-users install detection
    {
        struct Machine(Option<&'static str>);
        impl Uninstall for Machine {
            fn read(&self, hive: &str, _key: &str, _name: &str) -> Option<String> {
                if hive == "HKLM" { self.0.map(String::from) } else { None }
            }
            fn write_text(&self, _key: &str, _name: &str, _value: &str) -> io::Result<()> { unreachable!() }
            fn write_number(&self, _key: &str, _name: &str, _value: u32) -> io::Result<()> { unreachable!() }
        }
        let dir = scratch_dir("all-users");
        let mine: &'static str = Box::leak(dir.to_string_lossy().into_owned().into_boxed_str());
        assert!(installed_for_all_users_in(&dir, &Machine(Some(mine))), "matches HKLM");
        assert!(!installed_for_all_users_in(&dir, &Machine(Some(r"C:\Somewhere\Else"))));
        assert!(!installed_for_all_users_in(&dir, &Machine(Some(""))));
        assert!(!installed_for_all_users_in(&dir, &Machine(None)), "per-user has no HKLM entry");
    }

    // Case 3: note_installed_version updates own entry and leaves other copies alone
    {
        let dir = scratch_dir("note-version");
        let reg = Entry::with(&[("InstallLocation", dir.to_str().unwrap()), ("DisplayVersion", "3.3.1"), ("MajorVersion", "3"), ("MinorVersion", "3")]);
        assert!(note_installed_version_in(&dir, "3.4.1", &reg));
        assert_eq!(reg.get("DisplayVersion"), "3.4.1");
        assert_eq!((reg.get("MajorVersion"), reg.get("MinorVersion")), ("3".to_string(), "4".to_string()));
        let writes = reg.1.borrow().len();
        assert!(!note_installed_version_in(&dir, "3.4.1", &reg), "already right");
        assert_eq!(reg.1.borrow().len(), writes, "nothing written");
        assert!(note_installed_version_in(&dir, "3.5rc1.0", &reg));
        assert_eq!((reg.get("MajorVersion"), reg.get("MinorVersion")), ("3".to_string(), "4".to_string()), "non-digit part skipped");

        let root = scratch_dir("note-other");
        let inst = root.join("Programs/Telescope");
        std::fs::create_dir_all(&inst).unwrap();
        let reg = Entry::with(&[("InstallLocation", inst.to_str().unwrap()), ("DisplayVersion", "3.3.1")]);
        assert!(!note_installed_version_in(&root, "3.4.1", &reg), "other copy untouched");
        assert_eq!(reg.get("DisplayVersion"), "3.3.1");
        assert!(!note_installed_version_in(&root, "3.4.1", &Entry::default()), "not installed at all");
    }
}

#[test]
fn installer_script_matches_app_id_and_clears_migration_files() {
    let iss = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../installer/Telescope.iss")).unwrap();
    assert!(iss.contains(&format!("AppId={{{SETUP_APP_ID}\n")), "AppId mismatch");
    let section = iss.split("[InstallDelete]").nth(1).expect("an [InstallDelete] section").split("\n[").next().unwrap();
    for name in [update_guard::JOURNAL, ".update.json.tmp", update_guard::OLD_EXE_NAME, update_guard::FAILED] {
        assert!(section.contains(&format!("Name: \"{{app}}\\{name}\"")), "InstallDelete missing {name}");
    }
}

#[test]
fn unzipped_copy_removal_cleans_telescope_and_rust_files_while_keeping_user_files() {
    // Case 1: standalone unzipped copy is removed completely
    {
        let root = scratch_dir("move");
        let old = unzipped(&root.join("Telescope"), &[]);
        assert!(plain(&old, &installed(&root), root.join("adb")));
        assert!(!old.exists(), "empty folder removed");
    }

    // Case 2: zip unpacked into Downloads removes only Telescope's files
    {
        let root = scratch_dir("move");
        let downloads = unzipped(&root.join("Downloads"), &["holiday.jpg", "Telescope-windows-portable.zip", "lib.txt"]);
        std::fs::create_dir(downloads.join("Games")).unwrap();
        assert!(plain(&downloads, &installed(&root), root.join("adb")));
        assert_eq!(names(&downloads), ["Games", "Telescope-windows-portable.zip", "holiday.jpg", "lib.txt"]);
    }

    // Case 3: Rust build's ui-kit and DLL files are removed while user files remain
    {
        let root = scratch_dir("move");
        let downloads = unzipped(&root.join("Downloads"), &["holiday.jpg"]);
        for name in ["ui-kit/ui-kit.slint", "ui-kit/theme.slint", "ui-kit/icons.slint", "ui-kit/icons/x.svg", "ui-kit/widgets/card.slint",
                     "avcodec-62.dll", "avformat-62.dll", "avutil-60.dll", "swresample-6.dll", "swscale-9.dll", "rnnoise.dll", "vcruntime140_1.dll", "msvcp140.dll", "msvcp140_1.dll"] {
            write(&downloads.join(name), b"x");
        }
        assert!(plain(&downloads, &installed(&root), root.join("adb")));
        assert_eq!(names(&downloads), ["holiday.jpg"]);
    }
}

#[test]
fn lookalike_folders_libraries_and_user_files_in_ui_kit_stay() {
    // Case 1: lookalike DLLs and incomplete ui-kit stay
    {
        let root = scratch_dir("move");
        let downloads = unzipped(&root.join("Downloads"), &["avcodec.dll", "avcodec-x.dll", "swscale-9.txt"]);
        write(&downloads.join("ui-kit/ui-kit.slint"), b"theirs");
        write(&downloads.join("ui-kit/mine.txt"), b"theirs");
        assert!(plain(&downloads, &installed(&root), root.join("adb")));
        assert_eq!(names(&downloads), ["avcodec-x.dll", "avcodec.dll", "swscale-9.txt", "ui-kit"], "lookalike DLLs and partial ui-kit");
    }

    // Case 2: full ui-kit containing an unknown user file (.md) stays intact
    {
        let root = scratch_dir("move");
        let downloads = unzipped(&root.join("Downloads"), &[]);
        for file in ["ui-kit.slint", "theme.slint", "icons.slint", "menus/any.slint", "my-notes.md"] {
            write(&downloads.join("ui-kit").join(file), b"kit");
        }
        assert!(plain(&downloads, &installed(&root), root.join("adb")));
        assert!(downloads.join("ui-kit/my-notes.md").exists(), "user file inside full ui-kit kept");
    }

    // Case 3: user folders with Telescope-like names stay
    {
        let root = scratch_dir("move");
        let downloads = unzipped(&root.join("Downloads"), &[]);
        for name in ["platform-tools/fastboot.exe", "lib-photos/cat.jpg", "lib-7/notes.txt", "unitycapture/mine.txt"] {
            write(&downloads.join(name), b"theirs");
        }
        assert!(plain(&downloads, &installed(&root), root.join("adb")));
        assert_eq!(tree(&downloads), [
            "lib-7", "lib-7/notes.txt", "lib-photos", "lib-photos/cat.jpg",
            "platform-tools", "platform-tools/AdbWinApi.dll", "platform-tools/NOTICE", "platform-tools/adb.exe", "platform-tools/fastboot.exe",
            "unitycapture", "unitycapture/LICENSE", "unitycapture/UnityCaptureFilter64.dll", "unitycapture/mine.txt"]);
    }

    // Case 4: lib-* folders without build number or without PyQt6 stay
    {
        let root = scratch_dir("move");
        let downloads = unzipped(&root.join("Downloads"), &[]);
        for name in ["lib-abc/PyQt6/x.dll", "lib-456/notes.txt"] {
            write(&downloads.join(name), b"theirs");
        }
        assert!(plain(&downloads, &installed(&root), root.join("adb")));
        assert_eq!(names(&downloads), ["lib-456", "lib-abc"]);
    }
}

#[test]
fn the_exe_goes_last_so_a_cut_short_clean_up_still_runs() {
    let root = scratch_dir("move");
    let old = unzipped(&root.join("Telescope"), &[]);
    let held = Held::new(&[("Telescope.apk", 1000)]);
    assert!(!removing(&old, &installed(&root), 2, &held, &[], root.join("adb")));
    assert!(!held.order.borrow().contains(&"TelescopeDesktop.exe".to_string()));
    assert!(old.join(EXE_NAME).exists());
    let held = Held::new(&[]);
    assert!(removing(&old, &installed(&root.join("x")), 20, &held, &[], root.join("adb")));
    assert_eq!(held.order.borrow().last().map(String::as_str), Some("TelescopeDesktop.exe"));
}

#[test]
fn held_files_retry_and_unreadable_folder_keeps_exe() {
    // Case 1: unreadable subfolder keeps exe intact
    {
        let root = scratch_dir("move");
        let old = unzipped(&root.join("Telescope"), &[]);
        let ours_but = |entry: &Path| {
            if entry.file_name().is_some_and(|n| n == "platform-tools") {
                return Err(io::Error::new(io::ErrorKind::PermissionDenied, "Access is denied"));
            }
            ours(entry)
        };
        let ops = Ops { remove: &update_guard::remove, ours: &ours_but, adb_dest: root.join("adb") };
        assert!(!remove_unzipped_copy_with(&old, &installed(&root), 2, Duration::ZERO, &[], &ops));
        assert!(old.join(EXE_NAME).exists(), "unreadable folder keeps exe");
    }

    // Case 2: files held by exiting copy are retried until released or tries exhausted
    {
        let root = scratch_dir("move");
        let old = unzipped(&root.join("Telescope"), &[]);
        let held = Held::new(&[("TelescopeDesktop.exe", 2)]);
        assert!(removing(&old, &installed(&root), 20, &held, &[], root.join("adb")), "retried and removed");
        assert!(!old.exists());

        let old = unzipped(&root.join("Telescope2"), &[]);
        let held = Held::new(&[("TelescopeDesktop.exe", 99)]);
        assert!(!removing(&old, &installed(&root.join("x")), 3, &held, &[], root.join("adb")), "gave up after tries");
        assert!(old.join(EXE_NAME).exists());
    }
}

#[test]
fn it_refuses_anything_that_isnt_an_unzipped_telescope() {
    // The copy that's running; another installed copy, which its own uninstaller removes; a folder with no exe in it
    for make in 0..3 {
        let root = scratch_dir("move");
        let current = installed(&root);
        let target = match make {
            0 => current.clone(),
            1 => {
                let folder = unzipped(&root.join("Other"), &[]);
                write(&folder.join("unins000.exe"), b"u");
                folder
            }
            _ => {
                let folder = root.join("NotTelescope");
                write(&folder.join("notes.txt"), b"x");
                folder
            }
        };
        let before = tree(&target);
        assert!(!plain(&target, &current, root.join("adb")), "case {make}");
        assert_eq!(tree(&target), before, "case {make}");
    }
}

#[test]
fn only_packaged_windows_copy_on_fixed_drive_counts_as_unzipped() {
    let root = scratch_dir("move");
    let nobody = |_: &Path| false;
    write(&root.join(EXE_NAME), b"x");
    assert!(is_unzipped_copy(&Place::of_with(&root, true, None, &nobody)), "packaged windows copy");
    let on = |kind: u32| is_unzipped_copy(&Place::of_with(&root, true, None, &|_| carried_by("C:", &|_| kind)));
    assert!(on(3), "fixed drive");
    assert!(!on(2) && !on(4), "removable and network drives");
    assert!(carried_by(r"\\server\share", &|_| 3), "UNC share");
    write(&root.join("unins000.exe"), b"u");
    assert!(!is_unzipped_copy(&Place::of_with(&root, true, None, &nobody)), "has uninstaller");
    let local = root.join("AppData").join("Local");
    let setups_folder = local.join("Programs").join("Telescope");
    write(&setups_folder.join(EXE_NAME), b"x");
    assert!(!is_unzipped_copy(&Place::of_with(&setups_folder, true, local.to_str(), &nobody)), "install dir");
    assert!(!is_unzipped_copy(&Place::of_with(&root.join("nope"), true, None, &nobody)), "source checkout");
    let packaged = scratch_dir("move");
    write(&packaged.join(EXE_NAME), b"x");
    assert!(!is_unzipped_copy(&Place::of_with(&packaged, false, None, &nobody)), "non-windows");
}

#[test]
fn desktop_shortcut_requests_icon_and_stays_while_old_exe_remains() {
    // Case 1: desktop shortcut requests desktopicon and is removed after old copy goes
    {
        let root = scratch_dir("move");
        let desktop = root.join("Desktop");
        std::fs::create_dir_all(&desktop).unwrap();
        let (inst, old) = (installed(&root), unzipped(&root.join("Downloads").join("Telescope"), &[]));
        let dead = link_to(&desktop.join("TelescopeDesktop.exe - Shortcut.lnk"), &old.join(EXE_NAME).to_string_lossy().to_uppercase());
        let other = link_to(&desktop.join("Notes.lnk"), &root.join("notes.exe").to_string_lossy());
        let run = Run::ok();
        install(&run, &root.join("s.exe"), &old, Some(inst.clone()), std::slice::from_ref(&desktop)).unwrap();
        assert_eq!(run.calls.borrow()[0].last().unwrap(), "/MERGETASKS=desktopicon");
        assert!(removing(&old, &inst, 20, &Held::new(&[]), &[desktop], root.join("adb")));
        assert!(!dead.exists() && other.exists());
    }

    // Case 2: no desktop shortcut -> no /MERGETASKS=desktopicon
    {
        let root = scratch_dir("move");
        let (inst, old) = (installed(&root), root.join("Telescope"));
        std::fs::create_dir_all(&old).unwrap();
        let run = Run::ok();
        install(&run, &root.join("s.exe"), &old, Some(inst), std::slice::from_ref(&root)).unwrap();
        assert!(!run.calls.borrow()[0].contains(&"/MERGETASKS=desktopicon".to_string()));
    }

    // Case 3: shortcut stays while old exe cannot be removed
    {
        let root = scratch_dir("move");
        let desktop = root.join("Desktop");
        std::fs::create_dir_all(&desktop).unwrap();
        let old = unzipped(&root.join("Telescope"), &[]);
        let link = link_to(&desktop.join("Telescope.lnk"), &old.join(EXE_NAME).to_string_lossy());
        let held = Held::new(&[("TelescopeDesktop.exe", 1000)]);
        assert!(!removing(&old, &installed(&root), 2, &held, &[desktop], root.join("adb")));
        assert!(link.exists(), "shortcut kept while exe stays");
    }
}

#[test]
fn shortcuts_are_found_whatever_the_case_and_encoding_of_the_path() {
    type Encode = fn(&str) -> Vec<u8>;
    let encoders: [Encode; 3] = [
        |t| t.encode_utf16().flat_map(u16::to_le_bytes).collect(),
        |t| std::iter::once(0).chain(t.encode_utf16().flat_map(u16::to_le_bytes)).collect(),
        |t| t.chars().map(|c| c as u32 as u8).collect(), // latin-1
    ];
    for encode in encoders {
        let root = scratch_dir("move");
        let exe = root.join("Åsa").join("Downloads").join("Telescope").join(EXE_NAME);
        let mut bytes = b"L\x00\x00\x00".to_vec();
        bytes.extend(encode(&exe.to_string_lossy().to_uppercase()));
        bytes.extend([0, 0]);
        write(&root.join("x.lnk"), &bytes);
        assert_eq!(shortcuts_to(&exe, std::slice::from_ref(&root)), [root.join("x.lnk")]);
        assert!(shortcuts_to(&root.join("Other").join(EXE_NAME), std::slice::from_ref(&root)).is_empty());
    }
}

#[cfg(unix)]
#[test]
fn symlinks_in_the_unzipped_copy_are_never_followed() {
    use std::os::unix::fs::symlink;
    let root = scratch_dir("move");
    let outside = root.join("Outside");
    write(&outside.join("PyQt6").join("keep.dll"), b"mine");
    write(&outside.join("adb.exe"), b"mine");
    write(&outside.join("telescope.log"), b"mine");
    let old = unzipped(&root.join("Telescope"), &[]);
    symlink(&outside, old.join("lib-456")).unwrap();
    symlink(&outside, old.join("platform-tools-link")).unwrap();
    std::fs::remove_file(old.join("THIRD_PARTY_NOTICES.txt")).unwrap();
    symlink(outside.join("adb.exe"), old.join("THIRD_PARTY_NOTICES.txt")).unwrap();
    symlink(outside.join("telescope.log"), old.join("telescope.log")).unwrap();
    assert!(plain(&old, &installed(&root), root.join("adb")));
    assert_eq!(tree(&outside), ["PyQt6", "PyQt6/keep.dll", "adb.exe", "telescope.log"]);
    assert_eq!(std::fs::read(outside.join("telescope.log")).unwrap(), b"mine", "the log link goes, not what it points at");
    assert_eq!(names(&old), ["THIRD_PARTY_NOTICES.txt", "lib-456", "platform-tools-link"]);
}

/// What update_as_admin did: the program and arguments it started.
fn admin_update(answer: Result<(), i32>, streaming: bool) -> (Result<InstallResult, UpdateError>, Vec<(PathBuf, String)>) {
    let started = RefCell::new(Vec::new());
    let start = |program: &Path, args: &str| {
        started.borrow_mut().push((program.to_path_buf(), args.to_string()));
        answer
    };
    let is_streaming = || streaming;
    let result = update_as_admin(Path::new("Setup.exe"), Path::new(r"C:\Program Files\Telescope Desktop"), &AdminEnv { start: &start, streaming: &is_streaming });
    (result, started.into_inner())
}

#[test]
fn admin_setup_args_and_accepted_prompt() {
    let args = admin_setup_args(Path::new(r"C:\Program Files\Telescope Desktop"));
    assert!(args.contains("/VERYSILENT") && args.contains("/ALLUSERS") && args.contains("/RELAUNCH=1"));
    assert!(args.ends_with(r#"/DIR="C:\Program Files\Telescope Desktop""#), "{args}");

    let (result, started) = admin_update(Ok(()), false);
    assert_eq!(result.unwrap(), InstallResult { relaunch: Vec::new(), skipped: Vec::new() });
    assert_eq!(started, [(PathBuf::from("Setup.exe"), args)]);
}

#[test]
fn admin_update_declined_failed_or_blocked_by_stream() {
    assert_eq!(admin_update(Err(1223), false).0.unwrap_err().0, declined_text(), "declined");
    assert_eq!(admin_update(Err(-268435457), false).0.unwrap_err().0, not_started_text(), "negative err");
    assert_eq!(admin_update(Err(2), false).0.unwrap_err().0, not_started_text(), "win err 2");

    let (result, started) = admin_update(Ok(()), true);
    assert!(result.unwrap_err().0.contains("Stop streaming"), "blocked by stream");
    assert!(started.is_empty(), "no prompt for an update that won't run");
}
