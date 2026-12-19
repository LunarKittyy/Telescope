//! Tests for diagnostics.

use super::*;
use crate::testing::scratch_dir;
use log::Log;

fn state(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
    pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
}

/// A word for each number, since lines that differ only in their numbers collapse into one.
fn letters(mut i: usize) -> String {
    let mut out = String::new();
    loop {
        out.push((b'g' + (i % 20) as u8) as char);
        i /= 20;
        if i == 0 {
            return out;
        }
    }
}

/// A line without its date and time.
fn body(line: &str) -> &str {
    line.splitn(3, ' ').nth(2).unwrap()
}

#[test]
fn sanitize_keeps_plain_log_text_and_redacts_private_fields() {
    {
        for text in [
            "GET http://192.168.1.20:7479/v1/state failed",
            "phone at 10.0.0.5 didn't answer",
            "reached fe80::1c2:3aff:fe44:5566 over wifi",
            "Authorization: Bearer abc123def456",
            "token=Zx9_kq2-LmN8pQrS7tUvWxYz0aBcDeF",
            "pairing payload had nonce: 55aa55aa",
        ] {
            let out = sanitize(text);
            for secret in ["192.168", "10.0.0.5", "fe80", "abc123def456", "Zx9_kq2", "55aa55aa", "http://"] {
                assert!(!out.contains(secret), "network addresses and secrets: {text} -> {out}");
            }
        }
    }

    {
        let text = "12:30:45 stream dropped after 3 frames at 1920x1080, version 0.5.0";
        assert_eq!(sanitize(text), text, "ordinary log text");
    }

    {
        let home = scratch_dir("diag").join("someone");
        let text = format!("can't read {}/.config/telescope/config.json", home.display());
        assert_eq!(sanitize_at(&text, Some(&home)), "can't read ~/.config/telescope/config.json", "home directory");
    }

    {
        assert_eq!(sanitize_at("code=\u{200d}AbCdEfGhIjKlMnOpQrStUvWx", None), "code=\u{200d}<redacted>", "zero-width joiners");
        assert_eq!(sanitize_at("at \u{200d}10.0.0.5\u{200d}", None), "at \u{200d}<ip>\u{200d}", "zero-width joiners");
        assert_eq!(sanitize_at("see x\u{200d}http://host/p", None), "see x\u{200d}<url>", "zero-width joiners");
    }
}

#[test]
fn repeated_log_messages_collapse_without_losing_their_latest_values() {
    {
        let events = EventLog::new();
        for _ in 0..40 {
            events.note("Status: Reconnecting");
        }
        assert_eq!(events.lines(REPORT_LINES).last().unwrap(), "    (repeated 39 more times)", "repeated line");
        events.note("Status: Streaming");
        let lines = events.lines(REPORT_LINES);
        assert_eq!(lines.len(), 3, "repeated line");
        assert!(lines[0].ends_with("NOTE Status: Reconnecting"), "repeated line");
        assert_eq!(lines[1], "    (repeated 39 more times)", "repeated line");
        assert!(lines[2].ends_with("NOTE Status: Streaming"), "repeated line");
    }

    {
        let events = EventLog::new();
        events.note("Status: Starting the phone's camera\u{2026}");
        events.note("Status: Starting the phone's camera...");
        for i in 1..13 {
            events.note(&format!("Status: Waiting for the phone's camera... ({i}s)"));
        }
        let lines = events.lines(REPORT_LINES);
        assert_eq!(lines.len(), 4, "ticking progress");
        assert!(lines[0].ends_with("NOTE Status: Starting the phone's camera..."), "ticking progress");
        assert_eq!(lines[1], "    (repeated 1 more times)", "ticking progress");
        assert!(lines[2].ends_with("NOTE Status: Waiting for the phone's camera..."), "ticking progress");
    }

    {
        let events = EventLog::new();
        for fps in ["29.8", "30.1", "12.0", "28.5"] {
            events.note(&format!("Status: {fps} fps 1920x1080"));
        }
        events.note("Status: stopped");
        let lines = events.lines(REPORT_LINES);
        assert_eq!(lines.len(), 3, "changing numeric fields: {lines:?}");
        assert!(lines[0].ends_with("NOTE Status: 29.8 fps 1920x1080"), "changing numeric fields");
        assert_eq!(lines[1], "    (repeated 3 more times, last: Status: 28.5 fps 1920x1080)", "changing numeric fields");
        // A run of identical lines says no more than it did
        let same = EventLog::new();
        same.note("Status: 5 fps");
        same.note("Status: 5 fps");
        same.note("Status: 6 fps");
        same.note("Status: 5 fps");
        assert_eq!(same.lines(REPORT_LINES)[1], "    (repeated 3 more times)", "changing numeric fields");
        let two = EventLog::new();
        two.note("Status: 5 fps");
        two.note("Status: 6 fps");
        assert_eq!(two.lines(REPORT_LINES)[1], "    (repeated 1 more times, last: Status: 6 fps)", "changing numeric fields");
        // Different words are different lines
        let words = EventLog::new();
        words.note("Plugin 3 failed");
        words.note("Plugin 3 recovered");
        assert_eq!(words.lines(REPORT_LINES).len(), 2, "changing numeric fields");
    }

    {
        assert_eq!(without_numbers("p95 12.3 ms, max 2048 ms at 1920x1080, v1.2.3, 7."), "p# # ms, max # ms at #x#, v#, #.", "whole numeric fields");
    }
}

#[test]
fn writes_to_the_file_and_reads_it_back_after_a_restart() {
    let path = scratch_dir("diag").join("logs").join("telescope.log");
    let first = EventLog::with_file(&path, MAX_BYTES);
    first.note("Status: Streaming");
    first.add("CRASH", "RuntimeError: boom");
    first.close();

    let second = EventLog::with_file(&path, MAX_BYTES);
    second.add("START", "Telescope 0.5.0");
    let lines = second.lines(REPORT_LINES);
    assert_eq!(lines.iter().map(|l| body(l)).collect::<Vec<_>>(), ["NOTE Status: Streaming", "CRASH RuntimeError: boom", "START Telescope 0.5.0"]);
    assert!(fs::read_to_string(&path).unwrap().contains("boom"));
    second.close();
}

#[test]
fn log_rotation_keeps_writing_and_preserves_a_previous_file_when_possible() {
    {
        let dir = scratch_dir("diag");
        let path = dir.join("telescope.log");
        let events = EventLog::with_file(&path, 2000);
        for i in 0..200 {
            events.note(&format!("event {}", letters(i)));
        }
        events.close();
        assert!(fs::metadata(&path).unwrap().len() < 2200, "successful rotation");
        assert!(dir.join("telescope.log.1").exists(), "successful rotation");
        assert!(!dir.join("telescope.log.2").exists(), "successful rotation");
        let reread = EventLog::with_file(&path, MAX_BYTES);
        assert!(reread.lines(REPORT_LINES).last().unwrap().ends_with(&format!("event {}", letters(199))), "successful rotation");
        reread.close();
    }

    {
        let dir = scratch_dir("diag");
        let path = dir.join("telescope.log");
        // Something that can't be replaced by the log: a folder with a file in it, where the previous log goes
        fs::create_dir_all(dir.join("telescope.log.1")).unwrap();
        fs::write(dir.join("telescope.log.1").join("held"), "x").unwrap();
        let events = EventLog::with_file(&path, 200);
        for i in 0..20 {
            events.note(&format!("event {}", letters(i)));
        }
        events.close();
        assert!(fs::read_to_string(&path).unwrap().contains(&format!("event {}", letters(19))), "failed rotation");
    }
}

#[test]
fn report_is_bounded() {
    let events = EventLog::with_file(&scratch_dir("diag").join("telescope.log"), MAX_BYTES);
    for i in 0..2000 {
        events.note(&format!("event {} {}", letters(i), "x".repeat(1000)));
        events.note(&format!("event {} different {}", letters(i), "y".repeat(1000)));
    }
    let lines = events.lines(REPORT_LINES);
    assert_eq!(lines.len(), REPORT_LINES);
    // Fits a GitHub comment with room to spare
    assert!(lines.iter().map(|l| l.len() + 1).sum::<usize>() < 65536 * 3);
    let report = report_for(&events, "0.5.0 dev", "", &[], "");
    assert!(report.len() < REPORT_BUDGET + 2000, "{} bytes", report.len());
    events.close();
}

#[test]
fn without_a_file_it_keeps_the_last_lines_in_memory() {
    let events = EventLog::new();
    for i in 0..500 {
        events.note(&format!("event {}", letters(i)));
    }
    let lines = events.lines(REPORT_LINES);
    assert_eq!(lines.len(), REPORT_LINES);
    assert!(lines.last().unwrap().ends_with(&format!("event {}", letters(499))));
}

#[test]
fn file_lines_are_sanitized() {
    let path = scratch_dir("diag").join("telescope.log");
    let events = EventLog::with_file(&path, MAX_BYTES);
    events.note("Can't reach http://192.168.1.4:7480/v1/ping");
    events.close();
    assert!(!fs::read_to_string(&path).unwrap().contains("192.168"));
}

#[test]
fn link_log_makes_and_repoints_the_shortcut() {
    let dir = scratch_dir("diag");
    let target = dir.join("tmp").join("telescope.log");
    fs::create_dir_all(target.parent().unwrap()).unwrap();
    fs::write(&target, "").unwrap();
    let link = dir.join("app").join("telescope.log");
    fs::create_dir_all(link.parent().unwrap()).unwrap();
    link_log(&link, &target);
    if !fs::symlink_metadata(&link).is_ok_and(|m| m.file_type().is_symlink()) {
        eprintln!("no symlink rights here");
        return;
    }
    assert_eq!(fs::canonicalize(&link).unwrap(), fs::canonicalize(&target).unwrap());
    let elsewhere = dir.join("elsewhere.log");
    fs::write(&elsewhere, "").unwrap();
    // The temp folder moved: repoint
    link_log(&link, &elsewhere);
    assert!(fs::symlink_metadata(&link).unwrap().file_type().is_symlink());
    assert_eq!(fs::canonicalize(&link).unwrap(), fs::canonicalize(&elsewhere).unwrap());
}

#[test]
fn link_log_leaves_a_real_file_alone() {
    let dir = scratch_dir("diag");
    let link = dir.join("telescope.log");
    fs::write(&link, "mine").unwrap();
    link_log(&link, &dir.join("other.log"));
    assert_eq!(fs::read_to_string(&link).unwrap(), "mine");
}

fn record(events: &EventLog, level: log::Level, target: &str, text: &str) {
    events.log(&log::Record::builder().args(format_args!("{text}")).level(level).target(target).build());
}

#[test]
fn keeps_telescope_info_but_only_warnings_from_libraries() {
    let events = EventLog::new();
    record(&events, log::Level::Debug, "telescope::test_diag", "too detailed");
    record(&events, log::Level::Info, "telescope::test_diag", "migrated config");
    record(&events, log::Level::Info, "zeroconf::test_diag", "library chatter");
    record(&events, log::Level::Warn, "zeroconf::test_diag", "library trouble");
    record(&events, log::Level::Error, "telescope::test_diag", "decode failed");
    let lines = events.lines(REPORT_LINES);
    assert_eq!(lines.len(), 3);
    assert!(lines[0].contains("INFO telescope::test_diag: migrated config"));
    assert!(lines[1].contains("WARNING zeroconf::test_diag: library trouble"));
    assert!(lines[2].contains("ERROR telescope::test_diag: decode failed"));
}

#[test]
fn describe_exception_has_no_full_path() {
    let text = describe("disk full", file!(), line!());
    assert!(text.starts_with("panic: disk full at diagnostics_tests.rs:"), "{text}");
    assert!(!text.contains('/') && !text.contains('\\'));
    assert!(describe("x", r"C:\Users\someone\src\main.rs", 3).ends_with("at main.rs:3"));
}

#[test]
fn install_records_thread_crashes_and_keeps_old_hooks() {
    let dir = scratch_dir("diag");
    let events: &'static EventLog = Box::leak(Box::new(EventLog::new()));
    let seen = std::sync::Arc::new(Mutex::new(Vec::<String>::new()));
    let original = std::panic::take_hook();
    let recorder = seen.clone();
    std::panic::set_hook(Box::new(move |info| {
        // The hook is the process's: a test panicking on another thread at this moment lands here too
        let said = describe_panic(info);
        if said.contains("worker died") {
            recorder.lock().unwrap().push(said);
        }
    }));
    start(events, &dir.join("tmp"), Some(&dir.join("app")), "0.5.0 dev");
    fs::create_dir_all(dir.join("app")).unwrap();
    let thread = std::thread::spawn(|| panic!("worker died"));
    assert!(thread.join().is_err());
    let _ = std::panic::take_hook();
    std::panic::set_hook(original);
    events.close();
    assert_eq!(seen.lock().unwrap().len(), 1, "the hook that was there before still runs");
    let log = fs::read_to_string(dir.join("tmp").join("telescope.log")).unwrap();
    assert!(log.contains("START Telescope 0.5.0 dev"), "{log}");
    assert!(log.contains("CRASH panic: worker died"), "{log}");
    let link = dir.join("app").join("telescope.log");
    assert!(fs::symlink_metadata(&link).is_ok_and(|m| m.file_type().is_symlink()) || !link.exists());
}

#[test]
fn report() {
    let events = EventLog::new();
    events.note("Status: Can't reach the phone at 192.168.1.4");
    let text = report_for(&events, "0.5.0 dev", "0123456789", &state(&[("Connection", "usb"), ("Phone app", "0.5.0")]), "wayland");
    let lines: Vec<&str> = text.lines().collect();
    assert!(lines[0].starts_with("Telescope "));
    assert_eq!(lines[0], "Telescope 0.5.0 dev (0123456)");
    assert!(lines.contains(&"Connection: usb"));
    assert!(lines.contains(&"Phone app: 0.5.0"));
    assert!(lines.iter().any(|l| l.contains("Slint wayland")));
    assert!(lines.contains(&"Log (1 lines):"));
    assert!(!text.contains("192.168"));
}

#[test]
fn report_without_problems() {
    let text = report_for(&EventLog::new(), "0.5.0 dev", "", &[], "");
    assert_eq!(text.lines().last().unwrap(), "Log: empty");
}

#[test]
fn windows_11_is_named_from_the_build_number() {
    for (release, build, shown) in [("10", 26200, "Windows 11"), ("10", 19045, "Windows 10"), ("11", 26200, "Windows 11")] {
        let version = format!("10.0.{build}");
        assert_eq!(windows_line(release, build, &version), format!("OS: {shown} (10.0.{build})"));
    }
}

#[test]
fn the_log_folder_is_per_user_on_linux_and_in_telescope_on_windows() {
    let temp = Path::new("/tmp");
    assert_eq!(log_dir_for(None, temp, false, "luna"), Path::new("/tmp/telescope-luna"));
    assert_eq!(log_dir_for(None, temp, true, "luna"), Path::new("/tmp/Telescope"));
    assert_eq!(log_dir_for(Some("/work/profile".into()), temp, false, "luna"), Path::new("/work/profile/logs"));
}

#[test]
fn the_os_name_comes_from_os_release() {
    assert_eq!(pretty_name("NAME=Nobara\nPRETTY_NAME=\"Nobara Linux 44\"\n").as_deref(), Some("Nobara Linux 44"));
    assert_eq!(pretty_name("NAME=x\n"), None);
}

#[test]
fn the_log_folder_is_where_the_python_app_kept_it_on_linux_and_windows() {
    // What the Python app's log_dir() gave, with the temp folder at /the/temp and the user luna
    let cases = [(false, false, "/the/temp/telescope-luna"), (true, false, "/the/temp/Telescope"), (false, true, "/work/profile/logs")];
    for (windows, dev, expected) in cases {
        let ours = log_dir_for(dev.then(|| "/work/profile".into()), Path::new("/the/temp"), windows, "luna");
        assert_eq!(ours.to_string_lossy().replace('\\', "/"), expected, "windows {windows}, dev {dev}");
    }
}

#[test]
fn sanitizer_matches_the_python_reference_vectors() {
    {
        // What diagnostics.sanitize() made of each, with the home folder at /home/someone
        let samples: [(&str, &str); 30] = [
            ("GET http://192.168.1.20:7479/v1/state failed", "GET <url> failed"),
            ("see HTTPS://Example.com/a?b=c, then", "see <url> then"),
            ("ftp+x://host/path next", "<url> next"),
            ("phone at 10.0.0.5:7480 didn't answer", "phone at <ip> didn't answer"),
            ("1.2.3 and 1.2.3.4.5 and 999.999.999.999", "1.2.3 and <ip>.5 and <ip>"),
            ("v1.2.3.4x", "v1.2.3.4x"),
            ("a.b.c.d", "a.b.c.d"),
            ("reached fe80::1c2:3aff:fe44:5566 over wifi", "reached <ip> over wifi"),
            ("1:2:3:4:5:6:7:8 here", "<ip> here"),
            ("1:2:3:4:5:6:7:8:9 here", "1:2:3:4:5:6:7:8:9 here"),
            ("12:30:45 time", "12:30:45 time"),
            ("a :: b", "a <ip> b"),
            ("std::vec::Vec and Foo::bar", "std::vec::Vec and Foo::bar"),
            ("x::1 and ::1 and 1::", "x::1 and <ip> and <ip>"),
            ("fe80::1zz", "fe80::1zz"),
            ("abc:def: ok", "abc:def: ok"),
            ("AB:CD::EF!", "<ip>!"),
            ("Authorization: Bearer abc123def456", "Authorization: Bearer <redacted>"),
            ("token=Zx9_kq2-LmN8pQrS7tUvWxYz0aBcDeF", "token=<redacted>"),
            ("pairing payload had nonce: 55aa55aa", "pairing payload had nonce: <redacted>"),
            ("SECRET \"quoted\", rest", "SECRET \"<redacted>\", rest"),
            ("bearer\t\tx", "bearer\t\tx"),
            ("token: 'a b'", "token: '<redacted> b'"),
            ("key QWERTYUIOPASDFGHJKLZXCVBNM1234== end", "key <redacted> end"),
            ("short ABCDEFGHIJKLMNOPQRSTUV end", "short ABCDEFGHIJKLMNOPQRSTUV end"),
            ("path /usr/local/share/telescope/very/long/path/name/here", "path /<redacted>"),
            ("Caf\u{e9} 192.168.0.1 \u{fc}n\u{ef}", "Caf\u{e9} <ip> \u{fc}n\u{ef}"),
            ("x\u{2026}y 10.1.1.1/24", "x\u{2026}y <ip>/24"),
            ("/home/someone/.config and /home/someone2", "~/.config and /home/<user>"),
            ("", ""),
        ];
        for (text, want) in samples {
            assert_eq!(sanitize_at(text, Some(Path::new("/home/someone"))), want, "inline Python examples: {text:?}");
        }
    }

    {
        let fixture = recorded();
        let home = Path::new(fixture["home"].as_str().unwrap());
        let cases = fixture["cases"].as_array().unwrap();
        let wrong: Vec<String> = cases.iter().filter_map(|case| {
            let (text, want) = (case[0].as_str().unwrap(), case[1].as_str().unwrap());
            let got = sanitize_at(text, Some(home));
            (got != want).then(|| format!("{text:?}: want {want:?}, got {got:?}"))
        }).collect();
        assert!(wrong.is_empty(), "recorded Unicode examples: {} of {} differ, first:\n{}", wrong.len(), cases.len(), wrong.iter().take(5).cloned().collect::<Vec<_>>().join("\n"));
    }
}

/// What Python's sanitize() did with text around zero-width, combining and other odd characters (recorded from the Python app).
fn recorded() -> serde_json::Value {
    serde_json::from_str(include_str!("../fixtures/sanitize.json")).unwrap()
}

#[test]
fn word_digit_and_space_characters_are_the_ones_python_names() {
    let fixture = recorded();
    let listed = |key: &str| -> Vec<(u32, u32)> {
        fixture[key].as_array().unwrap().iter().map(|r| (r[0].as_u64().unwrap() as u32, r[1].as_u64().unwrap() as u32)).collect()
    };
    let (word, digit, space) = (listed("word"), listed("digit"), listed("space"));
    let has = |ranges: &[(u32, u32)], c: char| ranges.iter().any(|(lo, hi)| (*lo..=*hi).contains(&(c as u32)));
    let mut wrong = Vec::new();
    for c in (0..=char::MAX as u32).filter_map(char::from_u32) {
        let is_space = matches!(project(c, View::Letters), b'\t' | b'\n' | 0x0b | 0x0c | b'\r' | b' ');
        if is_word(c) != has(&word, c) || is_digit(c) != has(&digit, c) || is_space != has(&space, c) {
            wrong.push(format!("U+{:04X}", c as u32));
        }
    }
    assert!(wrong.is_empty(), "{} differ from Python's {}, first: {:?}", wrong.len(), fixture["unicode"], &wrong[..wrong.len().min(10)]);
}

fn log_line(i: usize, level: &str) -> String {
    format!("2026-11-04 12:00:00 {level} line {i} {}", "x".repeat(80))
}

#[test]
fn the_report_keeps_the_tail_and_every_warning_and_drops_ordinary_lines_first() {
    let lines: Vec<String> = (0..1000).map(|i| log_line(i, if i % 100 == 7 { "WARNING" } else { "INFO" })).collect();
    let all = pick_log(&lines, 400, usize::MAX);
    // 400 of the tail, and the warnings before it (7, 107 ... 507: six), with the runs between left out
    assert_eq!(all.iter().filter(|l| !l.starts_with("    (")).count(), 406);
    assert!(all.iter().any(|l| l.contains("line 107 ")) && !all.iter().any(|l| l.contains("line 108 ")));
    assert!(all.iter().any(|l| l.starts_with("    (") && l.ends_with("lines left out)")));
    // Short of room, the oldest ordinary lines go first and warnings stay longest
    let room = 150 * 120;
    let tight = pick_log(&lines, 400, room);
    assert!(tight.iter().map(|l| l.len() + 1).sum::<usize>() <= room + 10 * 40, "{}", tight.iter().map(|l| l.len() + 1).sum::<usize>());
    assert!(tight.iter().any(|l| l.contains("line 999 ")) && !tight.iter().any(|l| l.contains("line 600 ")));
    assert!(tight.iter().filter(|l| l.contains("WARNING")).count() >= 6 || tight.last().unwrap().contains("line 999 "));
    let none_left = pick_log(&lines, 10, 50);
    assert!(none_left.iter().all(|l| l.starts_with("    (") || l.contains("line 99")), "{none_left:?}");
}

#[test]
fn a_whole_report_fits_a_comment_and_has_nothing_private_in_it() {
    let home = std::env::home_dir().unwrap_or_else(|| "/home/luna".into());
    let home = home.display().to_string();
    let events = EventLog::new();
    for i in 0..3000 {
        let w = letters(i);
        events.note(&format!("Status: Streaming {w} fps to http://192.168.1.{}:7479/v1/state from {home}/.config", i % 250));
        events.add("INFO", &format!("telescope::worker: frame {w} took {i} ms, phone 10.0.0.{} mac aa:bb:cc:dd:ee:{:02x} luna@example.com", i % 200, i % 256));
        if i % 200 == 0 {
            events.add("WARNING", &format!("telescope::link: unreachable {w} 2001:db8:85a3::8a2e:370:{i} at {home}\\AppData serial 0A1B2C3D4E5F{i}"));
        }
    }
    let state = state(&[("Connection", "wifi"), ("Webcams", &format!("{home}/cam.local (4 modes)")), ("Phone app", "0.5.0")]);
    let report = report_for(&events, "5.0.1", "38f8aff7aa", &state, "wayland");
    assert!(report.len() < REPORT_BUDGET + 2000, "{} bytes", report.len());
    assert!(report.chars().count() < 65_536);
    assert!(report.contains("Machine: ") && report.contains("Graphics: ") && report.contains("Worst moments"), "{}", &report[..600.min(report.len())]);
    let ip = regex::Regex::new(r"\b\d{1,3}\.\d{1,3}\.\d{1,3}\.\d{1,3}\b").unwrap();
    let mac = regex::Regex::new(r"(?i)\b[0-9a-f]{2}(:[0-9a-f]{2}){5}\b").unwrap();
    let email = regex::Regex::new(r"(?i)[a-z0-9._-]+@[a-z0-9-]+\.[a-z]+").unwrap();
    for line in report.lines() {
        assert!(!line.contains(&home) && !line.to_lowercase().contains(&home.to_lowercase()), "home path: {line}");
        assert!(!ip.is_match(line) && !mac.is_match(line) && !email.is_match(line) && !line.contains("2001:db8"), "address: {line}");
    }
    // The warnings from the start are still there
    assert!(report.contains("WARNING telescope::link: unreachable"));
}

#[test]
fn the_final_pass_hides_what_a_section_let_through() {
    let report = "Machine: fine\nWebcams: C:\\Users\\Someone\\x\nmail me@example.org\n";
    let out = sanitize_lines(report);
    assert!(out.contains("<email>") && out.contains("<user>"), "{out}");
}

#[test]
fn a_failed_start_names_the_reason_and_the_log() {
    let (title, text) = start_failed_text("panic: no window at main.rs:3", Path::new("C:\\Temp\\Telescope\\telescope.log"));
    assert_eq!(title, "Telescope can't start");
    assert!(text.contains("What went wrong: panic: no window at main.rs:3") && text.contains("The log is at C:\\Temp\\Telescope\\telescope.log") && text.ends_with("Open the log?"), "{text}");
}

#[test]
fn the_failure_box_is_for_the_start_only_and_only_once() {
    let events = EventLog::new();
    set_starting(false);
    show_start_failure(&events, "later");
    assert!(!STARTING.load(std::sync::atomic::Ordering::SeqCst));
    set_starting(true);
    show_start_failure(&events, "early");
    assert!(!STARTING.load(std::sync::atomic::Ordering::SeqCst), "the box is shown once, then the start counts as over");
}

#[test]
fn closing_for_a_plugin_that_hid_things_leaves_a_crash_line_and_tells_the_next_start() {
    let dir = scratch_dir("closing");
    let events = EventLog::new();
    assert!(events.open(&dir.join("telescope.log")));
    // Inside catch_plugin the panic hook writes nothing, so the report has to
    let _ = catch_plugin(|| report_closing(&events, "plugin blur: frame_step: no"));
    let log = fs::read_to_string(dir.join("telescope.log")).unwrap();
    assert!(log.contains("CRASH plugin blur: frame_step: no"), "{log}");
    // The next start says why, once
    assert_eq!(take_closing_reason(&dir).as_deref(), Some("plugin blur: frame_step: no"));
    assert_eq!(take_closing_reason(&dir), None);
    let (title, text) = closing_text("plugin blur: no", Path::new("/tmp/telescope.log"));
    assert_eq!(title, "Telescope had to close");
    assert!(text.contains("What went wrong: plugin blur: no") && text.contains("The log is at /tmp/telescope.log"), "{text}");
}
