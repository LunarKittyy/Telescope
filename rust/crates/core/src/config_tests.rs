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
fn a_fresh_install_has_current_defaults_and_creates_no_backup() {
    {
        let dir = scratch_dir("config");
        assert_eq!(file_in(&dir).load(), json!({"version": 3, "selected_device": null, "plugin_configs": {}, "devices": {}}), "fresh defaults");
    }

    {
        let dir = scratch_dir("config");
        let cfg = ConfigFile::at(dir.join(CONFIG_FILENAME)).load();
        assert_eq!(cfg, empty(), "empty file and JSON format");
        assert_eq!(json::dumps(&cfg, Style::CONFIG),
                   "{\n  \"version\": 3,\n  \"selected_device\": null,\n  \"plugin_configs\": {},\n  \"devices\": {}\n}", "empty file and JSON format");
    }

    {
        // No file exists yet: nothing to preserve, and no folder is made just by looking
        let dir = scratch_dir("config").join("never-made");
        file_in(&dir).load();
        assert!(!dir.exists(), "uncreated folder");
    }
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
fn saving_is_atomic_and_uses_private_permissions() {
    {
        let f = file_in(&scratch_dir("config"));
        let mut cfg = f.load();
        f.save(&mut cfg);
        assert!(!f.path().with_extension("json.tmp").exists(), "saving the current defaults");
    }

    {
        let dir = scratch_dir("config").join("nested");
        let f = ConfigFile::at(dir.join(CONFIG_FILENAME));
        let mut cfg = json!({"selected_device": null, "version": 1});
        assert!(f.save(&mut cfg), "saving an old version into a new folder");
        let want = "{\n  \"selected_device\": null,\n  \"version\": 3\n}";
        let want = if cfg!(windows) { want.replace('\n', "\r\n") } else { want.to_string() };
        assert_eq!(fs::read_to_string(f.path()).unwrap(), want, "saving an old version into a new folder");
        assert!(!dir.join("telescope_config.json.tmp").exists(), "saving an old version into a new folder");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(f.path()).unwrap().permissions().mode() & 0o777, 0o600, "saving an old version into a new folder");
            assert_eq!(fs::metadata(&dir).unwrap().permissions().mode() & 0o777, 0o700, "saving an old version into a new folder");
        }
    }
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
fn invalid_files_reset_and_back_up_the_original_bytes() {
    let nested = format!("{}{}", "[".repeat(100_000), "]".repeat(100_000));
    let inputs: &[(&str, &[u8])] = &[
        ("malformed JSON", b"not valid json"),
        ("Latin-1", b"{\"version\": 3, \"selected_device\": \"Caf\xe9\"}"),
        ("stale version", br#"{"version": 1, "selected_device": "Old"}"#),
        ("deep nesting", nested.as_bytes()),
        ("minimal stale version", br#"{"version": 1}"#),
        ("array", b"[]"),
        ("missing version", b"{}"),
        ("boolean version", br#"{"version": true}"#),
        ("current version as a float", br#"{"version": 3.0}"#),
        ("string", br#""x""#),
    ];
    for &(name, input) in inputs {
        let (dir, f) = file_with(input);
        assert_eq!(f.load(), empty(), "{name}");
        let copies = backups(&dir);
        assert_eq!(copies.len(), 1, "{name}");
        assert_eq!(fs::read(&copies[0]).unwrap(), input, "{name}");
    }
}

#[test]
fn a_utf8_byte_order_mark_is_accepted_without_a_backup() {
    {
        let (_, f) = file_with(b"\xef\xbb\xbf{\"version\": 3, \"selected_device\": \"Pixel\"}");
        assert_eq!(f.load()["selected_device"], json!("Pixel"), "selected phone");
    }

    {
        let (dir, f) = file_with(b"\xef\xbb\xbf{\"version\": 3, \"plugin_configs\": {\"a\": {}}}");
        assert_eq!(f.load()["plugin_configs"], json!({"a": {}}), "plugin section");
        assert!(backups(&dir).is_empty(), "plugin section");
    }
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
fn malformed_config_sections_reset_independently() {
    {
        let result = migrate(json!({
            "version": 3,
            "plugin_configs": ["not", "a", "dict"],
            "devices": {"Phone": {"active_ip": "1.2.3.4"}},
            "selected_device": "Phone",
        }));
        assert_eq!(result["plugin_configs"], json!({}), "plugin configs section");
        assert_eq!(result["devices"], json!({"Phone": {"active_ip": "1.2.3.4"}}), "plugin configs section");
        assert_eq!(result["selected_device"], json!("Phone"), "plugin configs section");
    }

    {
        let result = migrate(json!({
            "version": 3,
            "plugin_configs": {"connection": {"mode": "wifi"}},
            "devices": {"Phone": {"active_ip": 12345}},
            "selected_device": "Phone",
        }));
        assert_eq!(result["plugin_configs"], json!({"connection": {"mode": "wifi"}}), "devices section");
        assert_eq!(result["devices"], json!({}), "devices section");
        assert_eq!(result["selected_device"], json!("Phone"), "devices section");
    }

    {
        assert_eq!(migrate(json!({"version": 3, "devices": {"Phone": "not-a-dict"}}))["devices"], json!({}), "devices section with non dict entry");
    }

    {
        let result = migrate(json!({
            "version": 3,
            "plugin_configs": {"connection": {"mode": "wifi"}},
            "devices": {},
            "selected_device": 42,
        }));
        assert_eq!(result["selected_device"], Value::Null, "selected device");
        assert_eq!(result["plugin_configs"], json!({"connection": {"mode": "wifi"}}), "selected device");
    }

    {
        let (_, f) = file_with(br#"{"version": 4, "selected_device": 5, "plugin_configs": [], "devices": {"a": {"active_ip": 3}}, "collapsed": "x", "new": {"keep": 1}}"#);
        let cfg = f.load();
        assert_eq!(cfg, json!({"version": 4, "selected_device": null, "plugin_configs": {}, "devices": {}, "collapsed": [], "new": {"keep": 1}}), "future version with multiple malformed sections");
        let keys: Vec<&String> = cfg.as_object().unwrap().keys().collect();
        assert_eq!(keys, ["version", "selected_device", "plugin_configs", "devices", "collapsed", "new"], "future version with multiple malformed sections");
    }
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
fn version_two_keeps_global_settings_and_drops_phone_data() {
    {
        let (_, f) = file_with(br#"{
            "version": 2,
            "selected_device": "Pixel",
            "plugin_configs": {"connection": {"devices": [{"name": "Pixel"}]}, "setup": {"canvas": [1920, 1080]}},
            "devices": {"Pixel": {"plugin_configs": {"camera_control": {"iso": 100}}}}
        }"#);
        let cfg = f.load();
        assert_eq!(cfg["version"], json!(3), "integer version with pairing data");
        assert_eq!(cfg["plugin_configs"], json!({"setup": {"canvas": [1920, 1080]}}), "integer version with pairing data");
        assert_eq!(cfg["devices"], json!({}), "integer version with pairing data");
        assert_eq!(cfg["selected_device"], Value::Null, "integer version with pairing data");
    }

    {
        let (_, f) = file_with(br#"{"version": 2.0, "selected_device": "Pixel", "plugin_configs": {"connection": {}, "setup": {"x": 1}}, "devices": {"Pixel": {}}}"#);
        assert_eq!(f.load(), json!({"version": 3, "selected_device": null, "plugin_configs": {"setup": {"x": 1}}, "devices": {}}), "float version with global settings");
    }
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
            return Err(io::Error::new(io::ErrorKind::PermissionDenied, "locked"));
        }
        fs::read(path)
    };
    let loaded = f.read_with(Mode::Lenient, &flaky, &|_| {}).unwrap();
    assert_eq!(loaded["selected_device"], json!("Phone1"));
    assert_eq!(calls.get(), 2);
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
fn a_bad_file_is_backed_up_once_and_reports_where_it_went() {
    {
        let (dir, mut f) = file_with(b"not valid json");
        thread_local!(static N: Cell<u32> = const { Cell::new(0) });
        // A different stamp each time, so a second copy would show as a second file
        f.clock = || N.with(|n| { n.set(n.get() + 1); format!("20250101T00000{}", n.get()) });
        for _ in 0..3 {
            f.load();
        }
        assert_eq!(backups(&dir).len(), 1, "repeated load with a changing clock");
    }

    {
        let (dir, f) = file_with(b"{\"version\": 3,");
        assert_eq!(f.load(), empty(), "truncated JSON");
        assert_eq!(f.load(), empty(), "truncated JSON");
        let copies = backups(&dir);
        assert_eq!(copies.len(), 1, "truncated JSON");
        assert_eq!(fs::read(&copies[0]).unwrap(), b"{\"version\": 3,", "truncated JSON");
        assert_eq!(f.take_reset_notice(), Some(copies[0].display().to_string()), "truncated JSON");
        assert_eq!(f.take_reset_notice(), None, "truncated JSON");
    }

    {
        let (_, f) = file_with(b"");
        assert_eq!(f.take_reset_notice(), None, "reset notice lifecycle");
        fs::write(f.path(), "not valid json").unwrap();
        f.load();
        f.load();
        let notice = f.take_reset_notice().unwrap();
        assert!(notice.contains(".invalid-"), "reset notice lifecycle: {notice}");
        assert_eq!(f.take_reset_notice(), None, "reset notice lifecycle");
    }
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

#[test]
fn config_and_profile_paths_follow_linux_and_windows_environment_rules() {
    for (windows, appdata, xdg, dev, config, profile) in [
        (false, None, None, None, "/home/luna/.config/telescope/telescope_config.json", Some("/home/luna/.config/telescope-rs")),
        (false, None, Some("/data/cfg"), None, "/data/cfg/telescope/telescope_config.json", Some("/data/cfg/telescope-rs")),
        (true, None, None, None, "C:/Users/luna/Telescope/telescope_config.json", None),
        (true, Some("C:/Users/luna/AppData/Roaming"), None, None, "C:/Users/luna/AppData/Roaming/Telescope/telescope_config.json", Some("C:/Users/luna/AppData/Roaming/telescope-rs")),
        (true, Some("C:/Users/luna/AppData/Roaming"), Some("/data/cfg"), None, "C:/Users/luna/AppData/Roaming/Telescope/telescope_config.json", None),
        (false, None, None, Some("/tmp/dev"), "/tmp/dev/telescope_config.json", None),
        (true, None, None, Some("/tmp/dev"), "/tmp/dev/telescope_config.json", None),
    ] {
        let env = PathEnv {
            windows,
            dev_profile: dev.map(PathBuf::from),
            appdata: appdata.map(str::to_string),
            xdg_config_home: xdg.map(str::to_string),
            home: PathBuf::from(if windows { "C:/Users/luna" } else { "/home/luna" }),
        };
        let key = format!("Windows={windows}, APPDATA={appdata:?}, XDG_CONFIG_HOME={xdg:?}, dev profile={dev:?}");
        assert_eq!(env.config_path(), PathBuf::from(config), "{key}");
        if let Some(profile) = profile {
            assert_eq!(env.own_profile_folder(), PathBuf::from(profile), "{key}");
        }
    }
}
