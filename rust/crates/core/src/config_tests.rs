//! Tests for the settings file.

use super::*;
use crate::testing::scratch_dir;
use std::cell::Cell;

fn file_in(dir: &Path) -> ConfigFile {
    ConfigFile::at(dir.join(CONFIG_FILENAME))
}

fn file_with(text: &[u8]) -> (PathBuf, ConfigFile) {
    let dir = scratch_dir("config");
    let f = file_in(&dir);
    fs::write(f.path(), text).unwrap();
    (dir, f)
}

fn backups(dir: &Path) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = fs::read_dir(dir).unwrap().flatten().map(|e| e.path())
        .filter(|p| p.file_name().unwrap().to_string_lossy().starts_with(&format!("{CONFIG_FILENAME}.invalid-"))).collect();
    found.sort();
    found
}

#[cfg(unix)]
fn mode(path: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    fs::metadata(path).unwrap().permissions().mode() & 0o777
}

#[test]
fn fresh_config_is_empty_current_version() {
    let dir = scratch_dir("config");
    assert_eq!(file_in(&dir).load(), json!({"version": 3, "selected_device": null, "plugin_configs": {}, "devices": {}}));
}

#[test]
fn save_and_reload_roundtrip() {
    let f = file_in(&scratch_dir("config"));
    let mut cfg = f.load();
    cfg["selected_device"] = json!("Phone1");
    assert!(f.save(&mut cfg));
    assert_eq!(f.load()["selected_device"], json!("Phone1"));
    assert!(f.path().exists());
}

#[test]
fn save_is_atomic_no_leftover_tmp_file() {
    let f = file_in(&scratch_dir("config"));
    let mut cfg = f.load();
    f.save(&mut cfg);
    assert!(!f.path().with_extension("json.tmp").exists());
}

#[cfg(unix)]
#[test]
fn saved_config_is_private_whatever_the_umask() {
    /// Puts the umask back however the test ends.
    struct Umask(libc::mode_t);
    impl Drop for Umask {
        fn drop(&mut self) {
            // SAFETY: takes a plain number
            unsafe { libc::umask(self.0) };
        }
    }
    let f = file_in(&scratch_dir("config").join("fresh"));
    // SAFETY: takes a plain number. It is process-wide, which nextest's process per test keeps to this one
    let old = Umask(unsafe { libc::umask(0o022) });
    let saved = f.save(&mut empty());
    drop(old);
    assert!(saved);
    assert_eq!(mode(f.path()), 0o600);
    assert_eq!(mode(f.path().parent().unwrap()), 0o700);
}

#[cfg(unix)]
#[test]
fn saving_tightens_a_config_left_readable_by_others() {
    use std::os::unix::fs::PermissionsExt;
    let dir = scratch_dir("config");
    let f = file_in(&dir);
    fs::write(f.path(), "{}").unwrap();
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
    fs::set_permissions(f.path(), fs::Permissions::from_mode(0o644)).unwrap();
    assert!(f.save(&mut f.load()));
    assert_eq!(mode(f.path()), 0o600);
    assert_eq!(mode(&dir), 0o700);
}

#[cfg(unix)]
#[test]
fn a_backup_of_a_bad_config_is_private() {
    let (dir, f) = file_with(b"not valid json");
    f.load();
    let copies = backups(&dir);
    assert_eq!(copies.len(), 1);
    assert_eq!(mode(&copies[0]), 0o600);
}

#[test]
fn a_filesystem_that_refuses_chmod_still_saves() {
    let f = file_in(&scratch_dir("config"));
    let refuse = |_: &Path, _: u32| -> io::Result<()> { Err(io::Error::new(io::ErrorKind::PermissionDenied, "no Unix permissions here")) };
    let text = json::dumps(&empty(), Style::CONFIG);
    f.write_with(text.as_bytes(), &refuse).unwrap();
    assert_eq!(f.load(), empty());
}

#[test]
fn malformed_json_falls_back_to_empty() {
    let (_, f) = file_with(b"not valid json");
    assert_eq!(f.load()["version"], json!(3));
}

#[test]
fn malformed_json_is_backed_up_before_reset() {
    let (dir, f) = file_with(b"not valid json");
    f.load();
    let copies = backups(&dir);
    assert_eq!(copies.len(), 1);
    assert_eq!(fs::read(&copies[0]).unwrap(), b"not valid json");
}

#[test]
fn a_config_that_is_not_utf8_is_backed_up_not_fatal() {
    // "Café" in Latin-1
    let raw = b"{\"version\": 3, \"selected_device\": \"Caf\xe9\"}";
    let (dir, f) = file_with(raw);
    assert_eq!(f.load()["selected_device"], Value::Null);
    assert_eq!(fs::read(&backups(&dir)[0]).unwrap(), raw);
}

#[test]
fn a_config_saved_with_a_byte_order_mark_still_loads() {
    let (_, f) = file_with(b"\xef\xbb\xbf{\"version\": 3, \"selected_device\": \"Pixel\"}");
    assert_eq!(f.load()["selected_device"], json!("Pixel"));
}

#[test]
fn stale_version_config_is_backed_up_before_reset() {
    let original = br#"{"version": 1, "selected_device": "Old"}"#;
    let (dir, f) = file_with(original);
    assert_eq!(f.load(), empty());
    let copies = backups(&dir);
    assert_eq!(copies.len(), 1);
    assert_eq!(fs::read(&copies[0]).unwrap(), original);
}

#[test]
fn fresh_install_is_not_backed_up() {
    // No file exists yet: nothing to preserve, and no folder is made just by looking
    let dir = scratch_dir("config").join("never-made");
    file_in(&dir).load();
    assert!(!dir.exists());
}

#[test]
fn invalid_top_level_config_shapes_fall_back_to_empty() {
    for raw in [json!([]), json!("text"), json!(42), json!({"version": "two"})] {
        assert_eq!(migrate(raw.clone()), empty(), "{raw}");
    }
}

#[test]
fn current_version_config_keeps_custom_keys_and_fills_in_missing_sections() {
    let result = migrate(json!({"version": 3, "custom": true}));
    assert_eq!(result["custom"], json!(true));
    assert_eq!(result["plugin_configs"], json!({}));
    assert_eq!(result["devices"], json!({}));
    assert_eq!(result["selected_device"], Value::Null);
}

#[test]
fn future_version_config_is_preserved() {
    let future = json!({
        "version": 99, "custom": true,
        "plugin_configs": {"connection": {"mode": "wifi"}},
        "devices": {"Phone": {"active_ip": "1.2.3.4"}},
        "selected_device": "Phone",
    });
    assert_eq!(migrate(future.clone()), future);
}

fn env_for(windows: bool, set: bool) -> PathEnv {
    PathEnv {
        windows,
        dev_profile: None,
        appdata: set.then(|| "/appdata".into()),
        xdg_config_home: set.then(|| "/xdg".into()),
        home: PathBuf::from("/home/someone"),
    }
}

#[test]
fn linux_config_path_uses_xdg_or_home_fallback() {
    for xdg_set in [true, false] {
        let path = env_for(false, xdg_set).config_path();
        assert_eq!(path.file_name().unwrap(), "telescope_config.json");
        assert!(path.parent().unwrap().to_string_lossy().to_lowercase().contains("telescope"));
        let base = if xdg_set { "/xdg" } else { "/home/someone/.config" };
        assert_eq!(path, Path::new(base).join("telescope").join("telescope_config.json"));
    }
}

#[test]
fn windows_config_path_uses_appdata() {
    let path = env_for(true, true).config_path();
    assert_eq!(path.file_name().unwrap(), "telescope_config.json");
    assert_eq!(path, Path::new("/appdata").join("Telescope").join("telescope_config.json"));
}

#[test]
fn config_older_than_current_version_resets_to_empty() {
    for version in [0, 1] {
        let old = json!({
            "version": version,
            "selected_device": "Phone",
            "plugin_configs": {"connection": {"devices_list": [{"name": "Phone", "ip": "1.2.3.4"}]}},
        });
        assert_eq!(migrate(old), empty(), "version {version}");
    }
}

#[test]
fn config_missing_version_resets_to_empty() {
    assert_eq!(migrate(json!({"selected_device": "Phone"})), empty());
}

#[test]
fn malformed_legacy_device_entry_does_not_crash_and_resets_to_empty() {
    let (_, f) = file_with(br#"{"version": 1, "plugin_configs": {"connection": {"devices_list": [{}]}}}"#);
    assert_eq!(f.load(), empty());
}

#[test]
fn malformed_plugin_configs_section_resets_alone() {
    let result = migrate(json!({
        "version": 3,
        "plugin_configs": ["not", "a", "dict"],
        "devices": {"Phone": {"active_ip": "1.2.3.4"}},
        "selected_device": "Phone",
    }));
    assert_eq!(result["plugin_configs"], json!({}));
    assert_eq!(result["devices"], json!({"Phone": {"active_ip": "1.2.3.4"}}));
    assert_eq!(result["selected_device"], json!("Phone"));
}

#[test]
fn malformed_devices_section_resets_alone() {
    let result = migrate(json!({
        "version": 3,
        "plugin_configs": {"connection": {"mode": "wifi"}},
        "devices": {"Phone": {"active_ip": 12345}},
        "selected_device": "Phone",
    }));
    assert_eq!(result["plugin_configs"], json!({"connection": {"mode": "wifi"}}));
    assert_eq!(result["devices"], json!({}));
    assert_eq!(result["selected_device"], json!("Phone"));
}

#[test]
fn devices_section_with_non_dict_entry_resets_alone() {
    assert_eq!(migrate(json!({"version": 3, "devices": {"Phone": "not-a-dict"}}))["devices"], json!({}));
}

#[test]
fn a_malformed_device_entry_goes_alone() {
    let result = migrate(json!({
        "version": 3,
        "devices": {"Good": {"plugin_configs": {"transforms": {"zoom": 2}}}, "Bad": {"active_ip": 12345}, "Worse": "not-a-dict"},
    }));
    assert_eq!(result["devices"], json!({"Good": {"plugin_configs": {"transforms": {"zoom": 2}}}}));
}

#[test]
fn malformed_selected_device_resets_alone() {
    let result = migrate(json!({
        "version": 3,
        "plugin_configs": {"connection": {"mode": "wifi"}},
        "devices": {},
        "selected_device": 42,
    }));
    assert_eq!(result["selected_device"], Value::Null);
    assert_eq!(result["plugin_configs"], json!({"connection": {"mode": "wifi"}}));
}

#[test]
fn valid_current_version_config_round_trips_through_migrate() {
    let cfg = json!({
        "version": 3,
        "plugin_configs": {"connection": {"mode": "usb"}},
        "devices": {"Phone": {"active_ip": "10.0.0.1", "plugin_configs": {"transforms": {"zoom": 2}}}},
        "selected_device": "Phone",
    });
    assert_eq!(migrate(cfg.clone()), cfg);
}

#[test]
fn save_failure_returns_false_and_sets_version() {
    let dir = scratch_dir("config");
    let f = file_in(&dir);
    // A folder where the file goes: the rename over it fails, as os.replace does in the Python test
    fs::create_dir(f.path()).unwrap();
    let mut cfg = json!({"version": 0});
    assert!(!f.save(&mut cfg));
    assert_eq!(cfg["version"], json!(CONFIG_VERSION));
}

#[test]
fn v2_config_keeps_global_settings_but_drops_pairing_and_per_phone_settings() {
    let (_, f) = file_with(br#"{
        "version": 2,
        "selected_device": "Pixel",
        "plugin_configs": {"connection": {"devices": [{"name": "Pixel"}]}, "setup": {"canvas": [1920, 1080]}},
        "devices": {"Pixel": {"plugin_configs": {"camera_control": {"iso": 100}}}}
    }"#);
    let cfg = f.load();
    assert_eq!(cfg["version"], json!(3));
    assert_eq!(cfg["plugin_configs"], json!({"setup": {"canvas": [1920, 1080]}}));
    assert_eq!(cfg["devices"], json!({}));
    assert_eq!(cfg["selected_device"], Value::Null);
}

#[test]
fn a_briefly_locked_config_is_read_again_not_reset() {
    let f = file_in(&scratch_dir("config"));
    let mut cfg = f.load();
    cfg["selected_device"] = json!("Phone1");
    f.save(&mut cfg);
    let calls = Cell::new(0);
    let flaky = |path: &Path| {
        calls.set(calls.get() + 1);
        if calls.get() == 1 {
            return Err(io::Error::new(io::ErrorKind::ResourceBusy, "locked"));
        }
        fs::read(path)
    };
    let loaded = f.read_with(Mode::Lenient, &flaky, &|_| {}).unwrap();
    assert_eq!(loaded["selected_device"], json!("Phone1"));
    assert_eq!(calls.get(), 2);
}

#[cfg(unix)]
#[test]
fn a_config_without_the_rights_to_read_it_is_given_up_without_a_wait() {
    let f = file_in(&scratch_dir("config"));
    let denied = |_: &Path| Err(io::Error::from(io::ErrorKind::PermissionDenied));
    assert!(f.read_with(Mode::Strict, &denied, &|_| panic!("waited")).is_err());
}

#[test]
fn a_config_that_stays_locked_at_start_is_never_saved_over_and_is_taken_in_once_readable() {
    let f = file_in(&scratch_dir("config"));
    let mut cfg = f.load();
    cfg["selected_device"] = json!("Phone1");
    f.save(&mut cfg);
    let locked = |_: &Path| Err(io::Error::new(io::ErrorKind::PermissionDenied, "locked"));
    assert_eq!(f.read_with(Mode::Start, &locked, &|_| {}).unwrap(), empty());
    // Readable again, but what the app holds is defaults: every save that reads first refuses
    assert!(f.load_strict().is_err());
    assert!(!f.update(|c| c["selected_device"] = Value::Null));
    assert_eq!(f.load()["selected_device"], json!("Phone1"));
    assert_eq!(f.reread_after_unread_start().unwrap().unwrap()["selected_device"], json!("Phone1"));
    assert!(f.reread_after_unread_start().is_none());
    assert!(f.load_strict().is_ok());
}

#[test]
fn a_start_while_the_drive_with_the_config_is_away_doesnt_save_over_it_later() {
    let f = file_in(&scratch_dir("config"));
    let away = |path: &Path| read_if_there(path, &|_| false);
    assert_eq!(f.read_with(Mode::Start, &away, &|_| {}).unwrap(), empty());
    // The drive is back, with the settings on it
    fs::write(f.path(), json::dumps(&json!({"version": CONFIG_VERSION, "selected_device": "Phone1"}), Style::CONFIG)).unwrap();
    assert!(f.load_strict().is_err(), "what the app holds is defaults");
    assert_eq!(f.reread_after_unread_start().unwrap().unwrap()["selected_device"], json!("Phone1"));
}

#[cfg(unix)]
#[test]
fn a_link_to_a_drive_that_is_away_isnt_a_first_start() {
    let real = json::dumps(&json!({"version": CONFIG_VERSION, "selected_device": "Phone1"}), Style::CONFIG);
    for links_the_file in [false, true] {
        let dir = scratch_dir("config");
        let (home, drive) = (dir.join("home"), dir.join("drive"));
        fs::create_dir(&home).unwrap();
        let f = file_in(&if links_the_file { home.clone() } else { home.join("telescope") });
        let link = if links_the_file { f.path().to_path_buf() } else { home.join("telescope") };
        std::os::unix::fs::symlink(if links_the_file { drive.join(CONFIG_FILENAME) } else { drive.clone() }, &link).unwrap();
        assert_eq!(f.load_at_start(), empty());
        assert!(f.is_unread() && f.load_strict().is_err());
        fs::create_dir(&drive).unwrap();
        fs::write(drive.join(CONFIG_FILENAME), &real).unwrap();
        assert_eq!(f.reread_after_unread_start().unwrap().unwrap()["selected_device"], json!("Phone1"));
        assert!(!f.is_unread() && f.save(&mut f.load()));
        assert!(link.is_symlink(), "saving writes through the link");
        assert_eq!(file_in(&drive).load()["selected_device"], json!("Phone1"));
    }
}

#[test]
fn a_drive_mounted_over_the_folder_after_the_start_isnt_saved_over() {
    let f = file_in(&scratch_dir("config"));
    let other_device = || with_set_aside(f.path(), |s| s.seen.as_mut().unwrap().device = Some(u64::MAX));
    f.load_at_start();
    assert!(f.save(&mut empty()), "a first start saves");
    other_device();
    assert!(cfg!(windows) || f.reread_after_unread_start().is_none(), "the same settings under a new device number are this app's own");
    fs::write(f.path(), json::dumps(&json!({"version": CONFIG_VERSION, "selected_device": "Phone1"}), Style::CONFIG)).unwrap();
    assert!(f.load_strict().is_ok(), "another program's change on the same drive is merged as before");
    other_device();
    if cfg!(unix) {
        assert!(f.load_strict().is_err());
        assert_eq!(f.reread_after_unread_start().unwrap().unwrap()["selected_device"], json!("Phone1"));
    }
    assert!(f.load_strict().is_ok(), "read in, so saving goes on");
}

#[test]
fn a_first_start_is_one_where_the_drive_is_there() {
    let f = file_in(&scratch_dir("config"));
    assert_eq!(f.load_at_start(), empty());
    assert!(f.load_strict().is_ok(), "and it can save");
    #[cfg(windows)]
    if let Some(drive) = ('D'..='Z').rev().map(|letter| format!("{letter}:\\")).find(|root| !Path::new(root).exists()) {
        let f = ConfigFile::at(Path::new(&drive).join("Telescope").join("telescope_config.json"));
        assert_eq!(f.load_at_start(), empty());
        assert!(f.load_strict().is_err());
    }
}

#[test]
fn a_config_nested_too_deep_is_backed_up_not_fatal() {
    let text = format!("{}{}", "[".repeat(100_000), "]".repeat(100_000));
    let (dir, f) = file_with(text.as_bytes());
    assert_eq!(f.load(), empty());
    assert_eq!(backups(&dir).len(), 1);
}

#[test]
fn loading_a_bad_config_again_before_saving_backs_it_up_once() {
    let (dir, mut f) = file_with(b"not valid json");
    thread_local!(static N: Cell<u32> = const { Cell::new(0) });
    // A different stamp each time, so a second copy would show as a second file
    f.clock = || N.with(|n| { n.set(n.get() + 1); format!("20250101T00000{}", n.get()) });
    for _ in 0..3 {
        f.load();
    }
    assert_eq!(backups(&dir).len(), 1);
}

#[test]
fn a_bad_config_whose_backup_failed_is_never_saved_over() {
    let (dir, mut f) = file_with(b"not valid json");
    f.clock = || "20250101T000000".to_string();
    // A folder where the copy should go, so the copy can't be written
    let blocker = dir.join(format!("{CONFIG_FILENAME}.invalid-20250101T000000"));
    fs::create_dir(&blocker).unwrap();
    assert!(f.load_strict().is_err());
    assert!(!f.update(|c| c["selected_device"] = json!("Phone1")));
    assert_eq!(fs::read(f.path()).unwrap(), b"not valid json");
    // The start holds defaults and leaves saving closed, even though the file reads fine again
    assert_eq!(f.load_at_start(), empty());
    assert!(!f.update(|c| c["selected_device"] = json!("Phone1")));
    assert_eq!(fs::read(f.path()).unwrap(), b"not valid json");
    // Once the copy can be made it is, and saving opens
    fs::remove_dir(&blocker).unwrap();
    assert_eq!(f.reread_after_unread_start().unwrap().unwrap(), empty());
    assert_eq!(fs::read(&blocker).unwrap(), b"not valid json");
    assert!(f.update(|c| c["selected_device"] = json!("Phone1")));
}

#[test]
fn a_reset_is_reported_once_with_where_the_copy_went() {
    let (_, f) = file_with(b"");
    assert_eq!(f.take_reset_notice(), None);
    fs::write(f.path(), "not valid json").unwrap();
    f.load();
    f.load();
    let notice = f.take_reset_notice().unwrap();
    assert!(notice.copy.contains(".invalid-") && !notice.restored, "{notice:?}");
    assert_eq!(f.take_reset_notice(), None);
}

/// The file as a start of its own sees it: what an earlier one remembered is per path, so each gets a folder of its own.
fn next_start(dir: &Path) -> ConfigFile {
    let next = scratch_dir("config-next");
    for entry in fs::read_dir(dir).unwrap().flatten() {
        fs::copy(entry.path(), next.join(entry.file_name())).unwrap();
    }
    file_in(&next)
}

#[test]
fn a_file_cut_in_half_brings_back_what_the_last_start_read() {
    let paired = br#"{"version": 3, "plugin_configs": {"connection": {"phones": [{"id": "a"}]}}, "devices": {}, "selected_device": "a"}"#;
    for damaged in [&paired[..60], b"", b"{}", &[0u8; 200]] {
        let (dir, f) = file_with(paired);
        let good = f.load_at_start();
        fs::write(f.path(), damaged).unwrap();
        let next = next_start(&dir);
        assert_eq!(next.load_at_start(), good);
        let notice = next.take_reset_notice().unwrap();
        assert!(notice.restored);
        assert_eq!(fs::read(notice.copy).unwrap(), damaged, "the damaged file is still kept aside");
        // Every save reads the file again first, and has to find the same settings there
        assert!(next.update(|cfg| cfg["selected_device"] = json!("b")));
        assert_eq!(next.load()["plugin_configs"], good["plugin_configs"]);
    }
}

#[test]
fn only_a_start_that_read_the_file_changes_the_good_copy() {
    let (dir, f) = file_with(br#"{"version": 3, "selected_device": "a"}"#);
    let good = dir.join(format!("{CONFIG_FILENAME}.good"));
    f.load();
    assert!(!good.exists(), "a command only looks");
    f.load_at_start();
    let kept = fs::read(&good).unwrap();
    #[cfg(unix)]
    assert_eq!(mode(&good), 0o600, "it holds the pairings too");
    fs::write(f.path(), "half").unwrap();
    let next = next_start(&dir);
    next.load_at_start();
    assert_eq!(fs::read(next.path().with_file_name(format!("{CONFIG_FILENAME}.good"))).unwrap(), kept);
}

#[test]
fn a_damaged_file_is_copied_once_however_many_starts_find_it() {
    let (dir, f) = file_with(b"half a fi");
    f.load();
    let next = next_start(&dir);
    next.load();
    let copies = backups(next.path().parent().unwrap());
    assert_eq!(copies.len(), 1, "{copies:?}");
    assert_eq!(next.take_reset_notice().unwrap().copy, copies[0].display().to_string());
}

#[test]
fn the_config_path_is_where_the_python_app_kept_it_on_linux_and_windows() {
    // What the Python app's config_path() gave for each of these, with sys.platform and the environment set to match
    let cases = [
        (false, false, false, "/home/someone/.config/telescope/telescope_config.json"),
        (false, true, false, "/xdg/telescope/telescope_config.json"),
        (true, false, false, "/home/someone/Telescope/telescope_config.json"),
        (true, true, false, "/appdata/Roaming/Telescope/telescope_config.json"),
        (false, true, true, "/tmp/dev-profile/telescope_config.json"),
        (true, true, true, "/tmp/dev-profile/telescope_config.json"),
    ];
    for (windows, env_set, dev, expected) in cases {
        let want = PathEnv {
            windows,
            dev_profile: dev.then(|| PathBuf::from("/tmp/dev-profile")),
            appdata: env_set.then(|| "/appdata/Roaming".to_string()),
            xdg_config_home: env_set.then(|| "/xdg".to_string()),
            home: PathBuf::from("/home/someone"),
        };
        assert_eq!(want.config_path().to_string_lossy().replace('\\', "/"), expected, "windows {windows}, env {env_set}, dev {dev}");
    }
}

#[test]
fn what_a_killed_telescope_was_saving_goes_at_a_later_start() {
    let dir = scratch_dir("config");
    let f = file_in(&dir);
    assert!(f.save(&mut f.load()));
    let (old, running, theirs) = (dir.join("telescope_config.json.tmp-1-1"), dir.join("telescope_config.json.tmp-2-1"), dir.join("notes.tmp-1-1"));
    for (file, hours) in [(&old, 2), (&running, 0), (&theirs, 2)] {
        std::fs::write(file, "half").unwrap();
        let options = std::fs::File::options().write(true).open(file).unwrap();
        options.set_modified(std::time::SystemTime::now() - Duration::from_secs(hours * 3600)).unwrap();
    }
    f.load_at_start();
    assert_eq!([&old, &running, &theirs, &dir.join(CONFIG_FILENAME)].map(|p| p.exists()), [false, true, true, true]);
}

#[test]
fn saves_never_share_a_temp_file() {
    let dir = scratch_dir("config");
    let f = file_in(&dir);
    let mut cfg = f.load();
    // A leftover temp file of another writer must not be touched by this save
    let other = dir.join("telescope_config.json.tmp-1-1");
    std::fs::write(&other, "half").unwrap();
    assert!(f.save(&mut cfg));
    assert_eq!(std::fs::read_to_string(&other).unwrap(), "half");
}

/// A settings file on a server, as the app holds it after its start.
fn on_a_server(text: &[u8]) -> ConfigFile {
    let (_, f) = file_with(text);
    f.load_at_start();
    with_set_aside(f.path(), |s| s.on_server = true);
    f
}

/// The value at /plugin_configs/a/<k> in the file itself.
fn saved(f: &ConfigFile, k: &str) -> Value {
    f.read(Mode::Lenient).unwrap()["plugin_configs"]["a"][k].clone()
}

/// Waits until the drive's return got through to the thread that asked it.
fn until_it_answers(f: &ConfigFile) {
    let until = std::time::Instant::now() + Duration::from_secs(20);
    while !f.drive_answers() {
        assert!(std::time::Instant::now() < until, "it never noticed the drive is back");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn a_server_that_doesnt_answer_is_asked_once() {
    let f = on_a_server(br#"{"version": 3, "plugin_configs": {}}"#);
    until_it_answers(&f);
    let (back, waits) = mpsc::channel::<()>();
    let gone = f.in_time(move |_| { let _ = waits.recv(); }, Duration::from_millis(50));
    assert_eq!(gone.unwrap_err().kind(), io::ErrorKind::TimedOut);
    f.in_time::<()>(|_| panic!("asked again"), Duration::ZERO).unwrap_err();
    drop(back);
    until_it_answers(&f);
}

#[test]
fn a_one_shot_change_is_held_while_the_server_is_away_and_goes_with_the_next_save() {
    let f = on_a_server(br#"{"version": 3, "plugin_configs": {"a": {"k": 1, "other": 1, "gone": 1}}}"#);
    let back = f.stop_answering();
    assert!(f.update(|cfg| cfg["plugin_configs"]["a"]["k"] = json!(2)));
    assert!(f.update(|cfg| { cfg["plugin_configs"]["a"].as_object_mut().unwrap().remove("gone"); }), "and a second one on top");
    assert!(f.holds_changes() && saved(&f, "k") == json!(1));
    assert_eq!(f.load()["plugin_configs"]["a"], json!({"k": 2, "other": 1}), "the app goes on with both");
    // What another program saved meanwhile stays
    fs::write(f.path(), br#"{"version": 3, "plugin_configs": {"a": {"k": 1, "other": 5, "gone": 1}}}"#).unwrap();
    drop(back);
    until_it_answers(&f);
    assert_eq!(f.load()["plugin_configs"]["a"], json!({"k": 2, "other": 5}));
    let mut next = f.load_strict().unwrap();
    assert!(f.save(&mut next) && !f.holds_changes());
    assert_eq!((saved(&f, "k"), saved(&f, "other"), saved(&f, "gone")), (json!(2), json!(5), Value::Null));
}

#[test]
fn a_change_back_to_the_old_value_is_a_change_too() {
    let f = on_a_server(br#"{"version": 3, "plugin_configs": {"a": {"k": 1}}}"#);
    until_it_answers(&f);
    fs::write(f.path(), br#"{"version": 3, "plugin_configs": {"a": {"k": 2}}}"#).unwrap();
    assert!(f.update(|cfg| cfg["plugin_configs"]["a"]["k"] = json!(1)) && !f.holds_changes());
    assert_eq!(saved(&f, "k"), json!(1));
}

#[test]
fn the_last_save_waits_for_a_server_that_takes_3_s() {
    let f = on_a_server(br#"{"version": 3, "plugin_configs": {"a": {"k": 1}}}"#);
    let mut back = Some(f.stop_answering());
    assert!(f.update(|cfg| cfg["plugin_configs"]["a"]["k"] = json!(2)));
    let mut waited = Duration::ZERO;
    f.wait_for_drive(Duration::from_secs(15), &mut |step| {
        waited += step;
        if waited == Duration::from_secs(3) {
            back = None;
            // The thread that asked ends now, which the clock of this test doesn't cover
            while with_set_aside(f.path(), |s| s.asking.as_ref().is_some_and(|asking| !asking.is_finished())) {
                std::thread::yield_now();
            }
        }
    });
    assert_eq!(waited, Duration::from_secs(3));
    let mut last = f.load_strict().unwrap();
    assert!(f.save(&mut last) && !f.holds_changes());
    assert_eq!(saved(&f, "k"), json!(2));
}

#[test]
fn the_last_save_gives_up_on_a_server_that_stays_away() {
    let f = on_a_server(br#"{"version": 3, "plugin_configs": {}}"#);
    let _away = f.stop_answering();
    let mut waited = Duration::ZERO;
    f.wait_for_drive(Duration::from_secs(15), &mut |step| waited += step);
    assert_eq!(waited, Duration::from_secs(15));
}

#[test]
fn a_disk_in_the_computer_is_never_given_a_limit() {
    let (_, f) = file_with(br#"{"version": 3, "plugin_configs": {}}"#);
    f.load_at_start();
    assert!(!f.on_server(), "{:?}", fs::canonicalize(f.path()));
}

#[test]
fn asking_whether_the_drive_answers_leaves_the_file_alone() {
    let (dir, f) = file_with(b"kept");
    f.answers_within(Duration::from_secs(20)).unwrap();
    assert_eq!(fs::read(f.path()).unwrap(), b"kept");
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 1, "and nothing beside it");
    let missing = file_in(&dir.join("none"));
    missing.answers_within(Duration::from_secs(20)).unwrap();
    assert!(!missing.path().exists());
}

#[test]
fn while_the_drive_doesnt_answer_a_look_at_the_settings_gets_the_last_ones() {
    let (_, f) = file_with(br#"{"version": 3, "plugin_configs": {"a": {"k": 1}}}"#);
    let k = |cfg: Value| cfg["plugin_configs"]["a"]["k"].clone();
    f.load_at_start();
    let back = f.stop_answering();
    // Another program's change, which only a read of the file itself would find
    fs::write(f.path(), br#"{"version": 3, "plugin_configs": {"a": {"k": 2}}}"#).unwrap();
    assert_eq!(k(f.load()), json!(1), "the file was read though the drive doesn't answer");
    drop(back);
    let until = std::time::Instant::now() + Duration::from_secs(20);
    while k(f.load()) != json!(2) {
        assert!(std::time::Instant::now() < until, "it never noticed the drive is back");
        std::thread::sleep(Duration::from_millis(5));
    }
}

const SLOW: Duration = Duration::from_millis(400);

/// A settings file as the window holds it: saves go aside, and how often they told that they ended.
fn aside(text: &[u8]) -> (ConfigFile, Arc<AtomicU64>) {
    let (_, f) = file_with(text);
    let ends = Arc::new(AtomicU64::new(0));
    let heard = ends.clone();
    f.save_aside(move || _ = heard.fetch_add(1, Ordering::SeqCst));
    f.load_at_start();
    (f, ends)
}

#[test]
fn a_save_aside_doesnt_wait_and_every_load_has_it_at_once() {
    let (f, ends) = aside(br#"{"version": 3, "plugin_configs": {"a": {"k": 0}}}"#);
    f.slow_down(Duration::ZERO, SLOW);
    let began = Instant::now();
    for k in 1..=20 {
        assert!(f.update(|cfg| cfg["plugin_configs"]["a"]["k"] = json!(k)));
        assert_eq!(f.load()["plugin_configs"]["a"]["k"], k);
    }
    assert!(began.elapsed() < SLOW, "{:?}", began.elapsed());
    assert!(f.is_behind() && !f.holds_changes(), "it's on its way, nothing failed");
    assert!(f.settle() && !f.is_behind());
    assert_eq!(saved(&f, "k"), 20, "the newest wins");
    assert!(began.elapsed() < SLOW * 5, "the ones that waited are one write: {:?}", began.elapsed());
    assert_eq!((f.take_ended(), f.take_ended()), (Some(true), None));
    let until = Instant::now() + Duration::from_secs(20);
    while ends.load(Ordering::SeqCst) == 0 {
        assert!(Instant::now() < until, "nobody was told");
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn what_another_program_saved_during_a_slow_write_stays() {
    let (f, _) = aside(br#"{"version": 3, "plugin_configs": {"a": {"k": 1, "other": 1}}}"#);
    // The write reads the file after this long, which leaves time for the other program
    f.update(|_| {});
    f.settle();
    f.slow_down(SLOW, Duration::ZERO);
    assert!(f.update(|cfg| cfg["plugin_configs"]["a"]["k"] = json!(2)));
    fs::write(f.path(), br#"{"version": 3, "plugin_configs": {"a": {"k": 1, "other": 5}}}"#).unwrap();
    assert!(f.settle());
    f.slow_down(Duration::ZERO, Duration::ZERO);
    assert_eq!((saved(&f, "k"), saved(&f, "other")), (json!(2), json!(5)));
}

#[test]
fn a_change_from_outside_is_seen_by_the_next_load() {
    let (f, _) = aside(br#"{"version": 3, "plugin_configs": {"a": {"k": 1}}}"#);
    fs::write(f.path(), br#"{"version": 3, "plugin_configs": {"a": {"k": 7}}}"#).unwrap();
    let until = Instant::now() + Duration::from_secs(20);
    while f.load()["plugin_configs"]["a"]["k"] != 7 {
        assert!(Instant::now() < until, "never seen");
    }
}

#[test]
fn a_slow_read_is_given_up_for_what_the_app_knows() {
    let (f, _) = aside(br#"{"version": 3, "plugin_configs": {"a": {"k": 1}}}"#);
    f.slow_down(SLOW * 5, Duration::ZERO);
    let began = Instant::now();
    assert_eq!(f.load_strict().unwrap()["plugin_configs"]["a"]["k"], 1);
    assert_eq!(f.load()["plugin_configs"]["a"]["k"], 1);
    assert!(began.elapsed() < SLOW * 4, "{:?}", began.elapsed());
}

#[test]
fn a_write_aside_that_fails_is_told_and_the_next_one_takes_it_along() {
    let (f, _) = aside(br#"{"version": 3, "plugin_configs": {"a": {"k": 1, "l": 1}}}"#);
    f.refuse_saves(true);
    assert!(f.update(|cfg| cfg["plugin_configs"]["a"]["k"] = json!(2)));
    assert!(!f.settle() && f.holds_changes());
    assert_eq!(f.take_ended(), Some(false));
    assert_eq!(f.load()["plugin_configs"]["a"]["k"], 2, "the app goes on with it");
    f.refuse_saves(false);
    assert!(f.update(|cfg| cfg["plugin_configs"]["a"]["l"] = json!(2)));
    assert!(f.settle() && !f.holds_changes());
    assert_eq!((saved(&f, "k"), saved(&f, "l"), f.take_ended()), (json!(2), json!(2), Some(true)));
}

#[test]
fn a_reset_writes_before_it_returns_and_nothing_after_it() {
    let (f, _) = aside(br#"{"version": 3, "plugin_configs": {"a": {"k": 1}}}"#);
    f.slow_down(Duration::ZERO, SLOW / 4);
    assert!(f.update(|cfg| cfg["plugin_configs"]["a"]["k"] = json!(2)));
    f.save_through(&mut json!({"plugin_configs": {"a": {"k": 3}}})).unwrap();
    assert_eq!(saved(&f, "k"), 3);
    f.discard_saves();
    assert!(f.update(|cfg| cfg["plugin_configs"]["a"]["k"] = json!(4)) && f.settle());
    assert_eq!(saved(&f, "k"), 3);
    f.resume_saves();
    f.refuse_saves(true);
    assert!(f.save_through(&mut json!({"plugin_configs": {}})).is_err() && !f.is_behind(), "a reset that failed isn't tried again");
    assert!(f.update(|cfg| cfg["plugin_configs"]["a"]["k"] = json!(5)) && !f.settle());
    f.refuse_saves(false);
    f.save_through(&mut json!({"plugin_configs": {"a": {"k": 6}}})).unwrap();
    assert_eq!(saved(&f, "k"), 6, "one after a failed save works again");
}

#[test]
fn a_crash_waits_for_the_write_but_not_forever() {
    let (f, _) = aside(br#"{"version": 3, "plugin_configs": {"a": {"k": 1}}}"#);
    f.slow_down(Duration::ZERO, SLOW);
    assert!(f.update(|cfg| cfg["plugin_configs"]["a"]["k"] = json!(2)));
    assert!(!settle_all(Duration::from_millis(20)));
    // Other tests of this program can be writing too
    settle_all(Duration::from_secs(20));
    assert_eq!(saved(&f, "k"), 2);
}

#[test]
fn a_server_that_goes_away_during_a_save_aside_holds_the_change_and_nobody_waits() {
    let (f, _) = aside(br#"{"version": 3, "plugin_configs": {"a": {"k": 1}}}"#);
    let back = f.stop_answering();
    let began = Instant::now();
    assert!(f.update(|cfg| cfg["plugin_configs"]["a"]["k"] = json!(2)));
    assert!(began.elapsed() < ANSWERS_WITHIN, "{:?}", began.elapsed());
    assert!(!f.settle() && f.holds_changes());
    drop(back);
    f.wait_for_drive(Duration::from_secs(20), &mut std::thread::sleep);
    let mut last = f.load_strict().unwrap();
    assert!(f.save(&mut last) && f.settle());
    assert_eq!(saved(&f, "k"), 2);
}

#[test]
fn a_file_beside_the_settings_whose_write_failed_gets_one_more_try_when_the_app_quits() {
    let folder = crate::testing::scratch_dir("later-again").join("lists");
    let file = ConfigFile::at(folder.join("pictures.json"));
    // A file where the folder belongs refuses every write
    fs::write(&folder, b"").unwrap();
    file.write_later(b"[1]".to_vec());
    file.settle();
    assert!(settle_all(Duration::from_secs(20)), "a disk that still refuses doesn't hold it up");
    assert!(folder.is_file());
    fs::remove_file(&folder).unwrap();
    assert!(settle_all(Duration::from_secs(20)));
    assert_eq!(fs::read(file.path()).unwrap(), b"[1]");
}
