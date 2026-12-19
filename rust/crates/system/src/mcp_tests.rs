use super::*;
use telescope_core::settings::SettingSpec;
use telescope_core::testing::FakeHost;
use telescope_core::ui::ActionSpec;

fn spec_list() -> Vec<SettingSpec> {
    vec![
        SettingSpec::switch("on", "Whether it is applied", true),
        SettingSpec::number("contrast", "How far tones spread", 0.0, 2.0, 2, 1.0),
        SettingSpec::number("masters.gain", "Highlights", 0.0, 2.0, 2, 1.0),
        SettingSpec::choice("mode", "How", &[("fast", "Quick"), ("fine", "Careful")], "fast"),
    ]
}

struct Rig {
    plugin: McpPlugin,
    host: FakeHost,
    handle: McpHandle,
}

impl Rig {
    fn new() -> Rig {
        let mut host = FakeHost::new();
        host.settings = vec![PluginSettings { name: "grading".into(), title: "Colour grading".into(), settings: spec_list() }];
        host.plugin_configs.insert("grading".into(), json!({"on": true, "contrast": 1.0, "masters": {"gain": 1.0, "lift": 0.0}, "lut": "keep.cube"}));
        host.plugins = vec!["grading".into(), "mcp".into()];
        host.streaming = true;
        host.focused = Some("phone".into());
        let handle = McpHandle::default();
        let mut plugin = McpPlugin::new(handle.clone());
        plugin.setup(&mut host);
        Rig { plugin, host, handle }
    }

    fn deliver(&mut self) {
        for (token, data) in self.host.take_posted() {
            self.plugin.on_event(&mut self.host, &Event::Posted { owner: NAME.into(), token, data });
        }
    }

    /// A tool call from a connection's thread, answered by the plugin on this one. `between` runs while it waits, for events other plugins would send.
    fn ask_with(&mut self, tool: &str, args: Value, between: impl FnMut(&mut Rig)) -> Reply {
        self.ask_as_with(0, tool, args, between)
    }

    fn ask_as_with(&mut self, session: u64, tool: &str, args: Value, mut between: impl FnMut(&mut Rig)) -> Reply {
        let (handle, tool) = (self.handle.clone(), tool.to_string());
        let asked = std::thread::spawn(move || handle.call_as(session, &tool, args));
        while !asked.is_finished() {
            self.deliver();
            between(self);
            std::thread::sleep(Duration::from_millis(1));
        }
        asked.join().unwrap()
    }

    fn ask(&mut self, tool: &str, args: Value) -> Reply {
        self.ask_with(tool, args, |_| {})
    }

    fn ask_as(&mut self, session: u64, tool: &str, args: Value) -> Reply {
        self.ask_as_with(session, tool, args, |_| {})
    }

    fn config(&self) -> Value {
        self.host.plugin_configs["grading"].clone()
    }
}

fn never(_: &str, _: Value) -> Reply {
    panic!("no tool should run")
}

// ── The protocol ─────────────────────────────────────────────────────

#[test]
fn protocol_initialize_ping_notifications_and_tools_list() {
    // Initialize version negotiation & server info
    let ask = |version: &str| handle_message(&json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": version}}), &never).unwrap();
    let known = ask("2024-11-05");
    assert_eq!(known["id"], json!(1));
    assert_eq!(known["result"]["protocolVersion"], json!("2024-11-05"));
    assert_eq!(known["result"]["serverInfo"]["name"], json!("telescope"));
    assert!(known["result"]["capabilities"]["tools"].is_object());
    assert!(known["result"]["instructions"].as_str().unwrap().contains("status"));
    assert_eq!(ask("1999-01-01")["result"]["protocolVersion"], json!(LATEST), "unknown version falls back to LATEST");

    // Notifications and ping
    assert_eq!(handle_message(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}), &never), None);
    assert_eq!(handle_message(&json!({"jsonrpc": "2.0", "id": 7, "method": "ping"}), &never).unwrap()["result"], json!({}));

    // tools/list schemas and readOnlyHint
    let answer = handle_message(&json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}), &never).unwrap();
    let list = answer["result"]["tools"].as_array().unwrap();
    let names: Vec<&str> = list.iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["status", "stats", "watch", "diagnostics", "measure", "describe", "get", "set", "revert", "actions", "run_action"]);
    for t in list {
        assert_eq!(t["inputSchema"]["type"], json!("object"), "{t}");
        assert!(!t["description"].as_str().unwrap().is_empty());
    }
    let read_only = |name: &str| list.iter().find(|t| t["name"] == name).unwrap()["annotations"]["readOnlyHint"].clone();
    assert_eq!((read_only("describe"), read_only("set"), read_only("run_action")), (json!(true), json!(false), json!(false)));

    // Client hello naming ignores blank names
    let client_names = Arc::new(Mutex::new(Vec::new()));
    let hello: Arc<Hello> = {
        let client_names = client_names.clone();
        Arc::new(move |n| client_names.lock().unwrap().push(n.to_string()))
    };
    let call: Arc<Caller> = Arc::new(|_, _| Ok(json!({})));
    let (tx, _rx) = channel();
    let input = concat!(
        "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{\"protocolVersion\":\"2025-06-18\",\"clientInfo\":{\"name\":\"Claude Desktop\",\"version\":\"1\"}}}\n",
        "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"initialize\",\"params\":{\"clientInfo\":{\"name\":\"  \"}}}\n",
        "{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"initialize\",\"params\":{}}\n",
    );
    serve_connection(std::io::Cursor::new(input), Arc::new(Mutex::new(Lines(tx))), call, hello);
    assert_eq!(*client_names.lock().unwrap(), ["Claude Desktop"]);
}

#[test]
fn protocol_tools_call_and_error_handling() {
    // tools/call forwards args and flags tool errors
    let seen = Mutex::new(Vec::new());
    let call = |name: &str, args: Value| -> Reply {
        seen.lock().unwrap().push((name.to_string(), args));
        if name == "set" { Err("Nothing was changed.".into()) } else { Ok(json!({"fine": true})) }
    };
    let ask_call = |name: &str, arguments: Value| handle_message(&json!({"jsonrpc": "2.0", "id": "x", "method": "tools/call", "params": {"name": name, "arguments": arguments}}), &call).unwrap();
    let ok = ask_call("get", json!({"ids": ["a.b"]}));
    assert_eq!(ok["id"], json!("x"));
    assert_eq!(ok["result"]["isError"], json!(false));
    assert!(ok["result"]["content"][0]["text"].as_str().unwrap().contains("\"fine\": true"));
    let bad = ask_call("set", json!({"changes": {}}));
    assert_eq!((bad["result"]["isError"].clone(), bad["result"]["content"][0]["text"].clone()), (json!(true), json!("Nothing was changed.")));
    assert_eq!(seen.lock().unwrap()[0], ("get".to_string(), json!({"ids": ["a.b"]})));

    // Unknown tool/method are protocol errors; non-object arguments is a tool error
    let ask = |message: Value| handle_message(&message, &never).unwrap();
    assert_eq!(ask(json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "format_disk"}}))["error"]["code"], json!(-32602));
    assert_eq!(ask(json!({"jsonrpc": "2.0", "id": 2, "method": "resources/list"}))["error"]["code"], json!(-32601));
    assert_eq!(ask(json!({"jsonrpc": "2.0", "id": 3, "params": {}}))["error"]["code"], json!(-32600));
    assert_eq!(ask(json!({"jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": {"name": "get", "arguments": [1]}}))["result"]["isError"], json!(true));

    // Malformed JSON-RPC requests are refused without running any tool
    let call_msg = |extra: Value| {
        let mut m = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "set", "arguments": {"changes": {"a.b": 1}}}});
        for (k, v) in extra.as_object().unwrap() {
            if v.is_null() { m.as_object_mut().unwrap().remove(k); } else { m[k] = v.clone(); }
        }
        m
    };
    for bad in [call_msg(json!({"jsonrpc": null})), call_msg(json!({"jsonrpc": "1.0"})), call_msg(json!({"id": true})), call_msg(json!({"id": {"a": 1}})),
                call_msg(json!({"id": 1.5})), json!({"jsonrpc": "2.0", "id": null, "method": "ping"}), call_msg(json!({"id": [1]})), json!({}), json!([]), json!("x"), json!(7)] {
        let answer = handle_message(&bad, &never).unwrap_or_else(|| panic!("{bad} got no answer"));
        assert_eq!(answer["error"]["code"], json!(-32600), "{bad} gave {answer}");
    }
    assert_eq!(ask(call_msg(json!({"jsonrpc": "1.0"})))["id"], json!(1), "usable id echoed");
    assert_eq!(ask(call_msg(json!({"id": true})))["id"], json!(null), "unusable id nulled");
    assert_eq!(handle_message(&json!({"jsonrpc": "2.0", "id": "s", "method": "ping"}), &never).unwrap()["id"], json!("s"));
    assert_eq!(handle_message(&json!({"jsonrpc": "2.0", "id": 0, "method": "ping"}), &never).unwrap()["id"], json!(0));
    assert_eq!(handle_message(&json!({"jsonrpc": "2.0", "method": "notifications/cancelled"}), &never), None);
    assert_eq!(handle_message(&json!({"jsonrpc": "2.0", "id": 5, "result": {}}), &never), None);
}

/// A writer that hands every message to a channel, so a test waits for answers instead of polling.
struct Lines(Sender<String>);

impl Write for Lines {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let _ = self.0.send(String::from_utf8_lossy(buf).trim_end().to_string());
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn connection_line_by_line_nonblocking_and_oversize_cap() {
    // Case 1: slow tool does not block subsequent ping or parse error
    {
        let (release, wait) = channel::<()>();
        let wait = Mutex::new(wait);
        let call: Arc<Caller> = Arc::new(move |name, _| {
            if name == "measure" {
                let _ = wait.lock().unwrap().recv_timeout(Duration::from_secs(5));
            }
            Ok(json!({"tool": name}))
        });
        let (tx, rx) = channel();
        let input = concat!(
            "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/call\",\"params\":{\"name\":\"measure\"}}\n",
            "not json\n",
            "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"ping\"}\n",
            "{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n",
        );
        serve_connection(std::io::Cursor::new(input), Arc::new(Mutex::new(Lines(tx))), call, Arc::new(|_| {}));
        let first: Value = serde_json::from_str(&rx.recv_timeout(Duration::from_secs(5)).unwrap()).unwrap();
        let second: Value = serde_json::from_str(&rx.recv_timeout(Duration::from_secs(5)).unwrap()).unwrap();
        assert_eq!(first["error"]["code"], json!(-32700), "bad JSON answered");
        assert_eq!(second["id"], json!(2), "ping answered while measure running");
        release.send(()).unwrap();
        let last: Value = serde_json::from_str(&rx.recv_timeout(Duration::from_secs(5)).unwrap()).unwrap();
        assert_eq!(last["id"], json!(1));
        assert!(last["result"]["content"][0]["text"].as_str().unwrap().contains("measure"));
    }

    // Case 2: answer longer than MAX_LINE is replaced by an error within MAX_LINE
    {
        let call: Arc<Caller> = Arc::new(|_, _| Ok(json!({"text": "x".repeat(2 * MAX_LINE)})));
        let (tx, rx) = channel();
        let input = "{\"jsonrpc\":\"2.0\",\"id\":9,\"method\":\"tools/call\",\"params\":{\"name\":\"describe\"}}\n";
        serve_connection(std::io::Cursor::new(input), Arc::new(Mutex::new(Lines(tx))), call, Arc::new(|_| {}));
        let line = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(line.len() <= MAX_LINE, "{} bytes exceeds MAX_LINE", line.len());
        let answer: Value = serde_json::from_str(&line).unwrap();
        assert_eq!((answer["id"].clone(), answer["result"]["isError"].clone()), (json!(9), json!(true)));
        assert!(answer["result"]["content"][0]["text"].as_str().unwrap().contains("too long"));
    }
}

// ── Off by default, and what a connection finds ─────────────────────

#[test]
fn plugin_off_shutdown_and_optional_info() {
    // Optional metadata and empty settings
    let info = McpPlugin::new(McpHandle::default()).info();
    assert!(info.optional && !info.required);
    assert!(McpPlugin::new(McpHandle::default()).settings().is_empty());

    // Off by default refuses clients and calls
    let handle = McpHandle::default();
    assert!(!handle.is_on());
    let why = handle.open_client().err().unwrap();
    assert!(why.contains("switched off") && why.contains("Plugins"), "{why}");
    assert!(accept(&handle).is_err());
    assert_eq!(handle.call("status", json!({})).unwrap_err(), off());

    // Shutdown releases waiting calls
    let mut r = Rig::new();
    let handle = r.handle.clone();
    let waiting = std::thread::spawn(move || handle.call("measure", json!({})));
    while r.host.take_posted().is_empty() {
        std::thread::sleep(Duration::from_millis(1));
    }
    r.plugin.shutdown(&mut r.host);
    assert_eq!(waiting.join().unwrap().unwrap_err(), off());
    assert!(!r.handle.is_on());
}

#[test]
fn the_first_connection_is_announced_and_counted_until_it_goes() {
    let mut r = Rig::new();
    let client = r.handle.open_client().unwrap();
    assert_eq!(r.handle.clients(), 1);
    r.deliver();
    assert_eq!(r.host.notifications.len(), 1, "the person is told an AI app connected");
    let second = r.handle.open_client().unwrap();
    r.deliver();
    assert_eq!(r.host.notifications.len(), 1, "only the first one is announced");
    drop((client, second));
    assert_eq!(r.handle.clients(), 0);
    let status = r.ask("status", json!({})).unwrap();
    assert_eq!(status["mcp"]["clients"], json!(0));
}

// ── Reading ──────────────────────────────────────────────────────────

#[test]
fn status_says_what_is_going_on_without_any_address_or_token() {
    let mut r = Rig::new();
    r.host.canvas = (Some(1920), Some(1080));
    let status = r.ask("status", json!({})).unwrap();
    assert_eq!(status["streaming"]["streaming"], json!(true));
    assert_eq!(status["streaming"]["canvas"], json!({"width": 1920, "height": 1080}));
    assert_eq!(status["focused_source"], json!("phone"));
    assert!(status["plugins_running"].as_array().unwrap().iter().any(|p| p["name"] == "grading"));
    assert!(status["stats"].as_str().unwrap().contains("no stream is running"));
    assert_eq!(status["mcp"]["access"], json!("read_and_change"));
}

#[test]
fn describe_get_and_diagnostics_read_and_validate() {
    let mut r = Rig::new();
    // describe all, single plugin, missing plugin
    let all = r.ask("describe", json!({})).unwrap();
    let settings = all["plugins"][0]["settings"].as_array().unwrap();
    assert_eq!(settings.len(), 4);
    let gain = settings.iter().find(|s| s["id"] == "grading.masters.gain").unwrap();
    assert_eq!((gain["min"].clone(), gain["max"].clone(), gain["value"].clone(), gain["about"].clone()), (json!(0.0), json!(2.0), json!(1.0), json!("Highlights")));
    assert_eq!(r.ask("describe", json!({"plugin": "grading"})).unwrap(), all);
    assert!(r.ask("describe", json!({"plugin": "background"})).unwrap_err().contains("switched off"));

    // get by id, all, typo suggestion, non-list error
    let some = r.ask("get", json!({"ids": ["grading.contrast", "grading.masters.gain"]})).unwrap();
    assert_eq!(some["values"], json!({"grading.contrast": 1.0, "grading.masters.gain": 1.0}));
    assert_eq!(r.ask("get", json!({})).unwrap()["values"].as_object().unwrap().len(), 4);
    assert!(r.ask("get", json!({"ids": ["grading.contras"]})).unwrap_err().contains("Did you mean grading.contrast"));
    assert!(r.ask("get", json!({"ids": "grading.on"})).unwrap_err().contains("list"));

    // diagnostics text
    r.host.report = "Telescope 5.1\nStreaming: yes".into();
    assert_eq!(r.ask("diagnostics", json!({})).unwrap()["text"], json!("Telescope 5.1\nStreaming: yes"));
}

// ── Setting ──────────────────────────────────────────────────────────

#[test]
fn set_applies_atomically_and_rejects_bad_values() {
    // Multi-setting change applies in one preset and schedules save
    {
        let mut r = Rig::new();
        let done = r.ask("set", json!({"changes": {"grading.contrast": 1.4, "grading.masters.gain": 0.8, "grading.on": false}})).unwrap();
        let changed = done["changed"].as_array().unwrap();
        assert_eq!(changed.len(), 3);
        let contrast = changed.iter().find(|c| c["id"] == "grading.contrast").unwrap();
        assert_eq!((contrast["was"].clone(), contrast["now"].clone()), (json!(1.0), json!(1.4)));
        assert_eq!(r.config(), json!({"on": false, "contrast": 1.4, "masters": {"gain": 0.8, "lift": 0.0}, "lut": "keep.cube"}));
        assert_eq!(r.host.calls.iter().filter(|c| c.starts_with("apply_preset grading")).count(), 1);
        assert!(r.host.calls.iter().any(|c| c == "schedule_save"));
    }

    // Multiple bad values list every problem and apply nothing
    {
        let mut r = Rig::new();
        let before = r.config();
        let err = r.ask("set", json!({"changes": {"grading.contrast": 5, "grading.on": "yes", "grading.nope": 1, "grading.mode": "slow", "other.thing": 1}})).unwrap_err();
        assert!(err.starts_with("Nothing was changed."), "{err}");
        for part in ["out of range", "true or false", "grading.nope", "fast | fine", "other.thing"] {
            assert!(err.contains(part), "{part} in {err}");
        }
        assert_eq!(r.config(), before);
        assert!(!r.host.calls.iter().any(|c| c.starts_with("apply_preset")));
    }

    // Good value beside bad value changes nothing; invalid shapes rejected
    {
        let mut r = Rig::new();
        let before = r.config();
        let err = r.ask("set", json!({"changes": {"grading.contrast": 1.2, "grading.masters.gain": 2.5}})).unwrap_err();
        assert!(err.contains("masters.gain") && err.contains("out of range"), "{err}");
        assert_eq!(r.config(), before);
        for bad in [json!({}), json!({"changes": {}}), json!({"changes": [1]}), json!({"changes": "x"})] {
            assert!(r.ask("set", bad).unwrap_err().contains("changes has to be"));
        }
    }
}

#[test]
fn revert_restores_first_value_skips_hand_edits_and_other_camera() {
    // Case 1: reverts to first value, leaves hand edit, second revert is empty
    {
        let mut r = Rig::new();
        r.ask("set", json!({"changes": {"grading.contrast": 1.4, "grading.masters.gain": 0.8}})).unwrap();
        r.ask("set", json!({"changes": {"grading.contrast": 1.6}})).unwrap();
        r.host.plugin_configs.get_mut("grading").unwrap()["masters"]["gain"] = json!(0.3);
        let back = r.ask("revert", json!({})).unwrap();
        assert_eq!(back["reverted"].as_array().unwrap().len(), 1);
        assert_eq!(back["reverted"][0], json!({"id": "grading.contrast", "back_to": 1.0}));
        assert_eq!(back["left"][0]["id"], json!("grading.masters.gain"));
        assert!(back["left"][0]["why"].as_str().unwrap().contains("by hand"));
        assert_eq!(r.config()["contrast"], json!(1.0));
        assert_eq!(r.config()["masters"]["gain"], json!(0.3));
        assert_eq!(r.ask("revert", json!({})).unwrap()["reverted"], json!([]));
    }

    // Case 2: different camera focused leaves setting alone
    {
        let mut r = Rig::new();
        r.ask("set", json!({"changes": {"grading.contrast": 1.4}})).unwrap();
        r.host.focused = Some("other phone".into());
        let back = r.ask("revert", json!({})).unwrap();
        assert_eq!(back["reverted"], json!([]));
        assert!(back["left"][0]["why"].as_str().unwrap().contains("different camera"));
        assert_eq!(r.config()["contrast"], json!(1.4));
    }

    // Case 3: hand edit of another setting does not stop revert of this one
    {
        let mut r = Rig::new();
        set_contrast(&mut r, 0, 1.4);
        let mut config = r.config();
        config["masters"]["lift"] = json!(0.2);
        r.host.edit_by_hand("grading", config);
        let back = r.ask("revert", json!({})).unwrap();
        assert_eq!(back["reverted"], json!([{"id": "grading.contrast", "back_to": 1.0}]), "{back}");
        assert_eq!(r.config()["masters"]["lift"], json!(0.2));
    }
}

/// A plugin's own rule for settings that depend on each other: no highlights at all means no contrast either.
fn no_gain_no_contrast(_: &str, config: &mut Value) {
    if config["masters"]["gain"] == json!(0.0) {
        config["contrast"] = json!(1.0);
    }
}

/// A plugin that keeps a whole-number setting as an integer, as one with a u32 field gives it back.
fn whole_numbers(name: &str, config: &mut Value) {
    if let Some(n) = config["level"].as_f64().filter(|_| name == "count") {
        config["level"] = json!(n as i64);
    }
}

#[test]
fn whole_number_setting_and_coupled_rule_set_rollback_and_revert() {
    // Case 1: whole-number integer setting sets and reverts cleanly
    {
        let mut r = Rig::new();
        r.host.preset_rules = Some(whole_numbers);
        r.host.settings.insert(0, PluginSettings { name: "count".into(), title: "Count".into(), settings: vec![SettingSpec::number("level", "How many", 0.0, 10.0, 0, 5.0)] });
        r.host.plugin_configs.insert("count".into(), json!({"level": 5}));
        r.ask("set", json!({"changes": {"count.level": 7}})).unwrap();
        assert_eq!(r.host.plugin_configs["count"]["level"], json!(7));
        let back = r.ask("revert", json!({})).unwrap();
        assert_eq!(r.host.plugin_configs["count"]["level"], json!(5), "whole_number: {back}");
    }

    // Case 2: half-rejected coupled set rolls back across plugins and leaves nothing to revert
    {
        let mut r = Rig::new();
        r.host.preset_rules = Some(no_gain_no_contrast);
        r.host.settings.insert(0, PluginSettings { name: "alpha".into(), title: "Alpha".into(), settings: vec![SettingSpec::switch("on", "Whether", false)] });
        r.host.plugin_configs.insert("alpha".into(), json!({"on": false}));
        let before = (r.config(), r.host.plugin_configs["alpha"].clone());
        let err = r.ask("set", json!({"changes": {"alpha.on": true, "grading.contrast": 1.4, "grading.masters.gain": 0.0}})).unwrap_err();
        assert!(err.starts_with("Nothing was changed.") && err.contains("kept contrast"), "half_taken: {err}");
        assert_eq!((r.config(), r.host.plugin_configs["alpha"].clone()), before);
        assert_eq!(r.ask("revert", json!({})).unwrap()["reverted"], json!([]));
    }

    // Case 3: rolled-back set preserves prior valid step in journal
    {
        let mut r = Rig::new();
        r.host.preset_rules = Some(no_gain_no_contrast);
        let start = r.config()["contrast"].clone();
        r.ask("set", json!({"changes": {"grading.contrast": 1.2}})).unwrap();
        r.ask("set", json!({"changes": {"grading.contrast": 1.4, "grading.masters.gain": 0.0}})).unwrap_err();
        let back = r.ask("revert", json!({})).unwrap();
        assert_eq!(r.config()["contrast"], start, "prior_step: {back}");
    }

    // Case 4: coupled side-effect change is reported and reverted together in one write
    {
        let mut r = Rig::new();
        r.host.preset_rules = Some(no_gain_no_contrast);
        r.host.plugin_configs.get_mut("grading").unwrap()["contrast"] = json!(1.4);
        let done = r.ask("set", json!({"changes": {"grading.masters.gain": 0.0}})).unwrap();
        assert_eq!(r.config()["contrast"], json!(1.0));
        let ids: Vec<&str> = done["changed"].as_array().unwrap().iter().map(|c| c["id"].as_str().unwrap()).collect();
        assert_eq!(ids, ["grading.contrast", "grading.masters.gain"]);
        let back = r.ask("revert", json!({})).unwrap();
        assert_eq!(back["reverted"].as_array().unwrap().len(), 2, "coupled_revert: {back}");
        assert_eq!((r.config()["contrast"].clone(), r.config()["masters"]["gain"].clone()), (json!(1.4), json!(1.0)));
        assert_eq!(r.host.calls.iter().filter(|c| c.starts_with("apply_preset grading")).count(), 2);
    }
}

#[test]
fn per_connection_revert_isolation_and_multi_app_undo() {
    // Case 1: each connection reverts only its own changes; gone connection stays for undo_all
    {
        let mut r = Rig::new();
        let (a, b) = (r.handle.open_client().unwrap(), r.handle.open_client().unwrap());
        r.deliver();
        assert_ne!(a.session(), b.session());
        r.ask_as(a.session(), "set", json!({"changes": {"grading.contrast": 1.4}})).unwrap();
        let nothing = r.ask_as(b.session(), "revert", json!({})).unwrap();
        assert_eq!((nothing["reverted"].clone(), r.config()["contrast"].clone()), (json!([]), json!(1.4)));
        drop(a);
        r.deliver();
        r.ask_as(b.session(), "set", json!({"changes": {"grading.contrast": 1.6}})).unwrap();
        let back = r.ask_as(b.session(), "revert", json!({})).unwrap();
        assert_eq!(back["reverted"][0], json!({"id": "grading.contrast", "back_to": 1.4}));
        assert_eq!(r.config()["contrast"], json!(1.4));
        assert_eq!(r.host.notifications.len(), 1);
        assert!(r.plugin.journal.iter().any(|c| c.session == 1));
        r.plugin.undo_all(&mut r.host);
        assert_eq!(r.config()["contrast"], json!(1.0));
    }

    // Case 2a: undo_all unwinds in write order (not connection order)
    {
        let mut r = Rig::new();
        let (a, b) = (r.handle.open_client().unwrap(), r.handle.open_client().unwrap());
        r.deliver();
        set_contrast(&mut r, b.session(), 1.7);
        set_contrast(&mut r, a.session(), 1.4);
        r.ui(HEADER, "undo", vec![]);
        assert_eq!(r.config()["contrast"], json!(1.0), "undo_all unwinds in write order");
        assert!(!r.plugin.can_undo());
    }

    // Case 2b: earlier app cannot revert later app's write
    {
        let mut r = Rig::new();
        let (a, b) = (r.handle.open_client().unwrap(), r.handle.open_client().unwrap());
        r.deliver();
        set_contrast(&mut r, b.session(), 1.7);
        set_contrast(&mut r, a.session(), 1.4);
        let back = r.ask_as(b.session(), "revert", json!({})).unwrap();
        assert_eq!(back["reverted"], json!([]), "earlier app cannot revert later app's write");
        assert_eq!(r.config()["contrast"], json!(1.4));
    }

    // Case 3: alternating multi-app writes (A -> B -> A) unwind together with revision counting
    {
        let mut r = Rig::new();
        let (a, b) = (r.handle.open_client().unwrap(), r.handle.open_client().unwrap());
        r.deliver();
        set_contrast(&mut r, a.session(), 1.4);
        set_contrast(&mut r, b.session(), 1.7);
        set_contrast(&mut r, a.session(), 1.9);
        r.plugin.undo_all(&mut r.host);
        assert_eq!(r.config()["contrast"], json!(1.0), "alternating writes undone together");
    }
}

// ── Actions ──────────────────────────────────────────────────────────

fn with_actions(r: &mut Rig) {
    let action = |id: &str| ActionSpec { id: id.into(), label: id.into(), group: "Grading".into(), params: vec![], repeats: false, on_release: false, current: None, keywords: String::new() };
    r.host.actions = vec![("grading".into(), action("grading.reset"))];
}

#[test]
fn actions_listing_and_out_of_reach_enforcement() {
    // Case 1: lists safe actions and excludes phone.pick / OUT_OF_REACH
    {
        let mut r = Rig::new();
        let action = |id: &str| ActionSpec { id: id.into(), label: id.into(), group: "Phone".into(), params: vec![], repeats: false, on_release: false, current: None, keywords: String::new() };
        r.host.actions = vec![("connection".into(), action("phone.pick")), ("grading".into(), action("grading.reset"))];
        let listed = r.ask("actions", json!({})).unwrap();
        let ids: Vec<&str> = listed["actions"].as_array().unwrap().iter().map(|a| a["id"].as_str().unwrap()).collect();
        assert_eq!(ids, ["grading.reset"]);
        assert!(r.ask("run_action", json!({"action": "phone.pick"})).unwrap_err().contains("left to the person"));
        assert!(!r.host.calls.iter().any(|c| c.starts_with("run_action")));
    }

    // Case 2: run_action succeeds on allowed action and rejects OUT_OF_REACH & bad inputs
    {
        let mut r = Rig::new();
        with_actions(&mut r);
        let said = r.ask("run_action", json!({"action": "grading.reset"})).unwrap();
        assert_eq!(said["said"], json!("grading.reset ran"));
        assert!(said.get("changed").is_none() && said["note"].as_str().unwrap().contains("nothing to put back"), "{said}");
        for id in OUT_OF_REACH {
            let why = r.ask("run_action", json!({"action": id})).unwrap_err();
            assert!(why.contains("left to the person"), "{id}: {why}");
        }
        assert!(!r.host.calls.iter().any(|c| c.starts_with("run_action") && (c.contains("start_stream") || c.contains("stop"))));
        assert!(r.ask("run_action", json!({"action": "nope"})).unwrap_err().contains("no action called"));
        assert!(r.ask("run_action", json!({})).unwrap_err().contains("action has to be"));
        assert!(r.ask("run_action", json!({"action": "grading.reset", "params": 3})).unwrap_err().contains("params has to be"));
    }
}

#[test]
fn an_actions_params_are_checked_so_a_typo_does_not_run_the_default() {
    let mut r = Rig::new();
    let slider = json!([
        {"name": "op", "kind": "choice", "default": "up", "choices": [["up", "Increase by"], ["set", "Set to"]]},
        {"name": "amount", "kind": "number", "default": 5.0, "minimum": 0.0, "maximum": 10.0, "shown_if": ["op", ["up"]]},
        {"name": "value", "kind": "number", "default": null, "minimum": -100.0, "maximum": 100.0, "shown_if": ["op", ["set"]]},
    ]);
    r.host.actions = vec![("grading".into(), ActionSpec { id: "grading.tint".into(), label: "Tint".into(), group: "Grading".into(), params: slider.as_array().unwrap().clone(),
                                                          repeats: true, on_release: false, current: Some(0.0), keywords: String::new() })];
    let bad = |r: &mut Rig, params: Value| r.ask("run_action", json!({"action": "grading.tint", "params": params})).unwrap_err();
    assert!(bad(&mut r, json!({"ammount": 3})).contains("has no setting 'ammount'"));
    assert!(bad(&mut r, json!({"op": "sideways"})).contains("up | set"));
    assert!(bad(&mut r, json!({"amount": 50})).contains("out of range"));
    assert!(bad(&mut r, json!({"amount": "lots"})).contains("has to be a number"));
    assert!(bad(&mut r, json!({"op": "set"})).contains("needs value"));
    assert!(r.host.calls.iter().all(|c| !c.starts_with("run_action")), "nothing ran");
    r.ask("run_action", json!({"action": "grading.tint", "params": {"op": "set", "value": "-20"}})).unwrap();
    let ran = r.host.calls.iter().find(|c| c.starts_with("run_action")).unwrap().clone();
    assert!(ran.contains("-20") && ran.contains("\"op\":\"set\""), "{ran}");
}

// ── Measuring is a job ───────────────────────────────────────────────

#[test]
fn measure_job_delivery_timeout_refusal_and_foreign_token() {
    // Case 1: measure succeeds and cancels expiry timer
    {
        let mut r = Rig::new();
        let mut answered = false;
        let reply = r.ask_with("measure", json!({}), |r| {
            let asked = r.host.events.iter().find_map(|e| match e {
                Event::PictureMeasureRequested { token } => Some(token.clone()),
                _ => None,
            });
            if let (Some(token), false) = (asked, answered) {
                answered = true;
                assert!(r.host.is_scheduled(&format!("job:{token}")));
                r.plugin.on_event(&mut r.host, &Event::PictureMeasured { token: token.clone(), ok: true, message: String::new(), data: json!({"frames": 12}) });
                assert!(!r.host.is_scheduled(&format!("job:{token}")));
            }
        });
        assert_eq!(reply.unwrap(), json!({"frames": 12}));
    }

    // Case 2: timeout, refusal, and foreign token
    {
        let mut r = Rig::new();
        r.plugin.on_event(&mut r.host, &Event::PictureMeasured { token: "other".into(), ok: true, message: String::new(), data: json!({}) });
        assert!(r.plugin.jobs.is_empty(), "foreign token ignored");

        let mut fired = false;
        let nobody = r.ask_with("measure", json!({}), |r| {
            if let (true, false) = (!r.host.scheduled.is_empty(), fired) {
                fired = true;
                let token = r.host.scheduled[0].1.clone();
                r.plugin.on_event(&mut r.host, &Event::TimerFired { owner: NAME.into(), token });
            }
        });
        assert!(nobody.unwrap_err().contains("Colour grading switched on"));

        let mut told = false;
        let refused = r.ask_with("measure", json!({}), |r| {
            let token = r.host.events.iter().rev().find_map(|e| match e {
                Event::PictureMeasureRequested { token } if token != "measure1" => Some(token.clone()),
                _ => None,
            });
            if let (Some(token), false) = (token, told) {
                told = true;
                r.plugin.on_event(&mut r.host, &Event::PictureMeasured { token, ok: false, message: "No stream is running".into(), data: Value::Null });
            }
        });
        assert_eq!(refused.unwrap_err(), "No stream is running");
    }
}

// ── Stats and watch: the real numbers, through core's snapshot only ──

use telescope_core::stats::{Counts, Drops, Rates, Snapshot, SourceSeries, SourceSnapshot};

fn snapshot_of(fps: Vec<f32>, lost: u64) -> Snapshot {
    let n = fps.len();
    let mut drops = vec![Drops::default(); n];
    if let Some(last) = drops.last_mut() {
        last.lost_on_link = lost;
    }
    Snapshot {
        at_ms: 1000 * n as u64,
        detailed: false,
        sources: vec![SourceSnapshot {
            source_id: "phone".into(), seconds: n as u64, target_fps: 30, totals: Counts { received: 900, delivered: 880, ..Counts::default() },
            drops: drops.last().copied().unwrap_or_default(), now: Rates { received_fps: *fps.last().unwrap_or(&0.0), ..Rates::default() },
            series: SourceSeries {
                received_fps: fps.clone(), delivered_fps: fps.clone(), decoded_fps: fps, mbps: vec![9.0; n], dropped_fps: vec![0.0; n], repeated_fps: vec![0.0; n],
                decode_ms: vec![5.0; n], step_ms: vec![2.0; n], camera_ms: vec![1.0; n], drop_totals: drops
            },
            ..SourceSnapshot::default()
        }],
        ..Snapshot::default()
    }
}

impl Rig {
    fn stats_arrive(&mut self, snapshot: Snapshot) {
        self.plugin.on_event(&mut self.host, &Event::StatsUpdated { snapshot });
    }

    /// The props last handed to a piece of the plugin's UI.
    fn props(&self, ui: &str) -> Value {
        let prefix = format!("set_ui_props {ui} ");
        self.host.calls.iter().rev().find_map(|c| c.strip_prefix(&prefix).map(|j| serde_json::from_str(j).unwrap())).unwrap_or(Value::Null)
    }

    fn ui(&mut self, ui: &str, callback: &str, args: Vec<Value>) {
        self.plugin.on_ui(&mut self.host, &UiEvent { ui: ui.into(), callback: callback.into(), args });
    }

    fn touched(&self) -> Vec<(Vec<String>, bool)> {
        self.host.events.iter().filter_map(|e| match e {
            Event::SettingsTouched { ids, changed } => Some((ids.clone(), *changed)),
            _ => None,
        }).collect()
    }

    fn read_only(&mut self) {
        self.plugin.set_config(&json!({"access": "read_only"})).unwrap();
    }
}

use telescope_core::ui::UiEvent;

#[test]
fn stats_summaries_errors_and_works_without_stats_plugin() {
    let mut r = Rig::new();
    assert!(!r.host.plugins.iter().any(|p| p == "stats"), "stats plugin off");
    assert!(r.ask("stats", json!({})).unwrap_err().contains("No stream is running"));
    r.stats_arrive(Snapshot::default());
    assert!(r.ask("stats", json!({})).unwrap_err().contains("No stream is running"));

    let mut fps = vec![30.0; 20];
    fps[14] = 11.0;
    r.stats_arrive(snapshot_of(fps, 6));
    assert!(r.ask("stats", json!({"window_seconds": 2})).unwrap_err().contains("5 to 60"));
    assert!(r.ask("stats", json!({"level": "loud"})).unwrap_err().contains("standard or nerd"));
    assert!(r.ask("stats", json!({"series": 3})).unwrap_err().contains("list of names"));

    let said = r.ask("stats", json!({"window_seconds": 20})).unwrap();
    let stream = &said["streams"][0];
    assert_eq!((stream["source"].clone(), stream["target_fps"].clone()), (json!("phone"), json!(30)));
    let received = &stream["series"]["received_fps"];
    assert_eq!((received["min"].as_f64(), received["max"].as_f64(), received["samples"].as_u64()), (Some(11.0), Some(30.0), Some(20)));
    assert_eq!(received["worst_moments"][0], json!({"seconds_ago": 5, "value": 11.0}), "{received}");
    assert_eq!(stream["dropped_in_window"], json!({"total": 6, "by_reason": {"lost_on_link": 6}}));
    assert!(stream["series"].get("decode_ms").is_none());
    let nerd = r.ask("stats", json!({"level": "nerd", "series": ["decode_ms"]})).unwrap();
    assert_eq!(nerd["streams"][0]["series"]["decode_ms"]["max"].as_f64(), Some(5.0));
    assert!(r.host.calls.iter().any(|c| c == "want_stats mcp true"));
    assert!(r.host.is_scheduled("unwant"));
}

#[test]
fn watch_collects_samples_and_validates_bounds_and_empty_stream() {
    // Case 1: collects per-second samples and releases frame demand
    {
        let mut r = Rig::new();
        let mut step = 0;
        let said = r.ask_with("watch", json!({"seconds": 10}), |r| {
            if !r.host.scheduled.iter().any(|(ms, t)| *ms == 10_000 && t.starts_with("watch:")) || step > 0 {
                return;
            }
            step = 1;
            assert!(r.host.frames_wanted.contains(NAME));
            for second in 1..=8 {
                let mut fps = vec![30.0; second];
                if second == 5 {
                    fps[4] = 8.0;
                }
                r.stats_arrive(snapshot_of(fps, if second >= 6 { 3 } else { 0 }));
            }
            let token = r.host.scheduled.iter().find(|(_, t)| t.starts_with("watch:")).unwrap().1.clone();
            r.plugin.on_event(&mut r.host, &Event::TimerFired { owner: NAME.into(), token });
        }).unwrap();
        let received = &said["streams"][0]["series"]["received_fps"];
        assert_eq!((received["samples"].as_u64(), received["min"].as_f64()), (Some(8), Some(8.0)), "{said}");
        assert_eq!(received["worst_moments"][0], json!({"seconds_ago": 3, "value": 8.0}));
        assert_eq!(said["streams"][0]["dropped_in_window"]["total"], json!(3));
        assert!(r.host.frames_wanted.is_empty());
    }

    // Case 2: out-of-range length rejected; empty stream reports error and releases nerd stats
    {
        let mut r = Rig::new();
        assert!(r.ask("watch", json!({"seconds": 1})).unwrap_err().contains("5 to 120"));
        assert!(r.ask("watch", json!({"seconds": 500})).unwrap_err().contains("5 to 120"));
        let mut fired = false;
        let said = r.ask_with("watch", json!({"seconds": 5, "level": "nerd"}), |r| {
            if let (Some((_, token)), false) = (r.host.scheduled.iter().find(|(_, t)| t.starts_with("watch:")).cloned(), fired) {
                fired = true;
                r.plugin.on_event(&mut r.host, &Event::TimerFired { owner: NAME.into(), token });
            }
        });
        assert!(said.unwrap_err().contains("No stream was running"));
        assert!(r.host.calls.iter().any(|c| c == "want_stats mcp true") && r.host.calls.iter().any(|c| c == "want_stats mcp false"));
    }
}

// ── Access level ─────────────────────────────────────────────────────

#[test]
fn access_level_config_gating_reads_and_ui_switching() {
    // Config defaults, round-trip, and unknown value fallback
    {
        let mut p = McpPlugin::new(McpHandle::default());
        assert_eq!((p.access(), p.get_config()), (Access::ReadAndChange, json!({"access": "read_and_change", "journal": []})));
        p.set_config(&json!({"access": "read_only"})).unwrap();
        assert_eq!((p.access(), p.get_config()), (Access::ReadOnly, json!({"access": "read_only", "journal": []})));
        p.set_config(&json!({"access": "everything"})).unwrap();
        assert_eq!(p.access(), Access::ReadAndChange);
        p.set_config(&json!({})).unwrap();
        assert_eq!(p.access(), Access::ReadAndChange);
    }

    // Read-only refuses set, revert, run_action without mutating or outlining, while allowing all reads
    {
        let mut r = Rig::new();
        with_actions(&mut r);
        r.stats_arrive(snapshot_of(vec![30.0; 10], 0));
        r.ask("set", json!({"changes": {"grading.contrast": 1.4}})).unwrap();
        r.host.events.clear();
        r.host.calls.clear();
        r.read_only();
        let before = r.config();

        for (tool, args) in [
            ("set", json!({"changes": {"grading.contrast": 1.6}})),
            ("revert", json!({})),
            ("run_action", json!({"action": "grading.reset"})),
        ] {
            let why = r.ask(tool, args).unwrap_err();
            assert!(why.contains("read only") && why.contains(&format!("{tool} was refused")), "{tool}: {why}");
        }
        assert_eq!(r.config(), before, "read_only changed nothing");
        assert!(r.plugin.can_undo(), "journal preserved for user undo");
        assert!(!r.host.calls.iter().any(|c| c.starts_with("apply_preset") || c.starts_with("run_action") || c == "schedule_save"));
        assert!(r.touched().is_empty(), "refused calls outline nothing");

        for (tool, args) in [("status", json!({})), ("describe", json!({})), ("get", json!({})), ("diagnostics", json!({})), ("actions", json!({})), ("stats", json!({}))] {
            assert!(r.ask(tool, args).is_ok(), "read_only should allow {tool}");
        }
    }

    // UI switching takes effect immediately and schedules save
    {
        let mut r = Rig::new();
        assert!(r.ask("set", json!({"changes": {"grading.contrast": 1.2}})).is_ok());
        r.ui(TAB, "access-picked", vec![json!(0)]);
        assert_eq!(r.plugin.access(), Access::ReadOnly);
        assert_eq!(r.props(TAB)["access-current"], json!(0));
        assert!(r.host.calls.iter().any(|c| c == "schedule_save"));
        assert!(r.ask("set", json!({"changes": {"grading.contrast": 1.3}})).is_err());
        r.ui(TAB, "access-picked", vec![json!(1)]);
        assert!(r.ask("set", json!({"changes": {"grading.contrast": 1.3}})).is_ok());
    }
}

// ── The activity log ─────────────────────────────────────────────────

#[test]
fn activity_log_formatting_refused_cap_and_truncation() {
    // Plain-word entries newest-first with client name and UI rows
    {
        let mut r = Rig::new();
        let client = r.handle.open_client().unwrap();
        r.handle.name_client(client.session(), "Claude Desktop");
        let s = client.session();
        r.ask_as(s, "status", json!({})).unwrap();
        r.ask_as(s, "get", json!({"ids": ["grading.contrast"]})).unwrap();
        r.ask_as(s, "set", json!({"changes": {"grading.contrast": 1.4, "grading.on": false}})).unwrap();
        r.ask_as(s, "set", json!({"changes": {"grading.contrast": 9}})).unwrap_err();
        let texts: Vec<String> = r.plugin.log().into_iter().map(|e| e.text).collect();
        assert_eq!(texts, ["Failed: Set Contrast to 9", "Set Contrast to 1.4, Colour grading to off", "Read Contrast", "Read status"]);
        assert!(r.plugin.log().iter().all(|e| e.who == "Claude Desktop" && !e.refused));
        assert_eq!(r.plugin.log()[0].time.len(), 8);
        let rows = r.props(TAB)["log"].clone();
        assert_eq!((rows[0]["text"].clone(), rows[3]["text"].clone()), (json!("Failed: Set Contrast to 9"), json!("Read status")));

        // Long list truncated
        r.ask("get", json!({"ids": ["grading.on", "grading.contrast", "grading.masters.gain", "grading.mode"]})).unwrap();
        assert_eq!(r.plugin.log()[0].text, "Read Colour grading, Contrast, Masters gain and 1 more");
    }

    // Refused entry formatting and anonymous client label
    {
        let mut r = Rig::new();
        r.read_only();
        r.ask("set", json!({"changes": {"grading.contrast": 1.4}})).unwrap_err();
        let entry = r.plugin.log().remove(0);
        assert!(entry.refused);
        assert_eq!((entry.text.as_str(), entry.who.as_str()), ("Refused (read only): Set Contrast to 1.4", "An AI app"));
        assert_eq!(r.props(TAB)["log"][0]["kind"], json!("refused"));
    }

    // Capped at LOG_KEPT and stays in memory only
    {
        let mut r = Rig::new();
        for _ in 0..45 {
            r.ask("status", json!({})).unwrap();
        }
        assert_eq!(r.plugin.log().len(), LOG_KEPT);
        assert_eq!(r.props(TAB)["log"].as_array().unwrap().len(), 30);
        assert_eq!(r.plugin.get_config(), json!({"access": "read_and_change", "journal": []}));
    }
}

// ── The header button ────────────────────────────────────────────────

#[test]
fn header_button_connection_activity_and_slow_call_state() {
    // Connected state & client names
    {
        let mut r = Rig::new();
        assert_eq!(r.plugin.header_widget().unwrap().props["connected"], json!(false));
        let client = r.handle.open_client().unwrap();
        r.deliver();
        assert_eq!((r.props(HEADER)["connected"].clone(), r.props(TAB)["clients"].clone()), (json!(true), json!(["An AI app"])));
        r.handle.name_client(client.session(), "Cursor");
        r.deliver();
        assert_eq!(r.props(TAB)["clients"], json!(["Cursor"]));
        drop(client);
        r.deliver();
        assert_eq!((r.props(HEADER)["connected"].clone(), r.props(TAB)["clients"].clone()), (json!(false), json!([])));
    }

    // Activity lights for read/change and settles on calm timer
    {
        let mut r = Rig::new();
        assert_eq!(r.plugin.header_widget().unwrap().props["activity"], json!(""));
        r.ask("get", json!({})).unwrap();
        assert_eq!(r.props(HEADER)["activity"], json!("read"));
        assert!(r.host.is_scheduled("calm"));
        r.ask("set", json!({"changes": {"grading.contrast": 1.4}})).unwrap();
        assert_eq!(r.props(HEADER)["activity"], json!("change"));
        r.plugin.on_event(&mut r.host, &Event::TimerFired { owner: NAME.into(), token: "calm".into() });
        assert_eq!(r.props(HEADER)["activity"], json!(""));
    }

    // Stays lit across calm timer during slow call
    {
        let mut r = Rig::new();
        let mut seen = Vec::new();
        r.ask_with("measure", json!({}), |r| {
            if seen.is_empty() && r.host.events.iter().any(|e| matches!(e, Event::PictureMeasureRequested { .. })) {
                seen.push(r.props(HEADER)["activity"].clone());
                r.plugin.on_event(&mut r.host, &Event::TimerFired { owner: NAME.into(), token: "calm".into() });
                seen.push(r.props(HEADER)["activity"].clone());
                let token = r.host.events.iter().rev().find_map(|e| match e {
                    Event::PictureMeasureRequested { token } => Some(token.clone()),
                    _ => None,
                }).unwrap();
                r.plugin.on_event(&mut r.host, &Event::PictureMeasured { token, ok: true, message: String::new(), data: json!({}) });
            }
        }).unwrap();
        assert_eq!(seen, [json!("read"), json!("read")]);
    }
}

#[test]
fn header_undo_button_multi_app_shared_setting_hand_edit_and_read_only() {
    // Multi-app undo updates UI, logs, and outlines controls
    {
        let mut r = Rig::new();
        let (a, b) = (r.handle.open_client().unwrap(), r.handle.open_client().unwrap());
        r.deliver();
        assert_eq!(r.props(HEADER)["can-undo"], json!(false));
        r.ask_as(a.session(), "set", json!({"changes": {"grading.contrast": 1.4}})).unwrap();
        r.ask_as(b.session(), "set", json!({"changes": {"grading.masters.gain": 0.5}})).unwrap();
        assert_eq!(r.props(HEADER)["can-undo"], json!(true));
        r.ui(HEADER, "undo", vec![]);
        assert_eq!((r.config()["contrast"].clone(), r.config()["masters"]["gain"].clone()), (json!(1.0), json!(1.0)));
        assert!(!r.plugin.can_undo());
        assert_eq!(r.props(HEADER)["can-undo"], json!(false));
        let entry = r.plugin.log().remove(0);
        assert_eq!((entry.who.as_str(), entry.text.as_str()), ("You", "Undid what the AI changed"));
        assert!(r.touched().last().is_some_and(|(ids, changed)| *changed && ids.contains(&"grading.contrast".to_string())));
    }

    // Shared setting across connections unwinds back to original
    {
        let mut r = Rig::new();
        let (a, b) = (r.handle.open_client().unwrap(), r.handle.open_client().unwrap());
        r.deliver();
        r.ask_as(a.session(), "set", json!({"changes": {"grading.contrast": 1.4}})).unwrap();
        r.ask_as(b.session(), "set", json!({"changes": {"grading.contrast": 1.7}})).unwrap();
        r.ui(HEADER, "undo", vec![]);
        assert_eq!(r.config()["contrast"], json!(1.0));
    }

    // Leaves hand edits alone and works even in read_only mode
    {
        let mut r = Rig::new();
        r.ask("set", json!({"changes": {"grading.contrast": 1.4, "grading.masters.gain": 0.5}})).unwrap();
        r.host.plugin_configs.get_mut("grading").unwrap()["masters"]["gain"] = json!(0.2);
        r.read_only();
        r.ui(HEADER, "undo", vec![]);
        assert_eq!((r.config()["contrast"].clone(), r.config()["masters"]["gain"].clone()), (json!(1.0), json!(0.2)));
    }
}

#[test]
fn header_open_copy_and_appimage_connect_entry() {
    let mut r = Rig::new();
    r.ui(HEADER, "open", vec![]);
    assert!(r.host.calls.iter().any(|c| c == "open_settings mcp"));
    r.ui(TAB, "copy-clicked", vec![]);
    let entry = McpPlugin::connect_entry();
    assert!(r.host.calls.iter().any(|c| *c == format!("copy_text {entry}")), "{:?}", r.host.calls);
    let json: Value = serde_json::from_str(&format!("{{{entry}}}")).expect("valid JSON entry");
    assert_eq!(json["telescope"]["args"], json!(["mcp"]));
    assert!(json["telescope"]["command"].as_str().is_some_and(|c| !c.is_empty()));

    let appimage = entry_for(vec!["/home/me/Telescope.AppImage".into(), "--appimage-extract-and-run".into()]);
    let json: Value = serde_json::from_str(&format!("{{{appimage}}}")).unwrap();
    assert_eq!(json["telescope"], json!({"command": "/home/me/Telescope.AppImage", "args": ["--appimage-extract-and-run", "mcp"]}));
    assert!(entry_for(Vec::new()).contains("\"command\": \"telescope\""));
}

// ── Outlines: which controls the AI touched ──────────────────────────

#[test]
fn outlines_highlight_set_named_get_and_revert_only() {
    let mut r = Rig::new();
    // Set outlines every changed setting
    r.ask("set", json!({"changes": {"grading.contrast": 1.4, "grading.masters.gain": 0.8}})).unwrap();
    assert_eq!(r.touched(), [(vec!["grading.contrast".to_string(), "grading.masters.gain".to_string()], true)]);

    // Named get outlines as look; bulk/status/long/failed calls make no outlines
    r.host.events.clear();
    r.ask("get", json!({"ids": ["grading.contrast", "grading.masters.gain"]})).unwrap();
    assert_eq!(r.touched(), [(vec!["grading.contrast".to_string(), "grading.masters.gain".to_string()], false)]);
    r.host.events.clear();
    r.ask("get", json!({})).unwrap();
    r.ask("describe", json!({})).unwrap();
    r.ask("status", json!({})).unwrap();
    r.ask("get", json!({"ids": ["grading.on", "grading.on", "grading.on", "grading.on", "grading.on", "grading.on", "grading.on"]})).unwrap();
    r.ask("get", json!({"ids": ["grading.nope"]})).unwrap_err();
    r.ask("set", json!({"changes": {"grading.contrast": 9}})).unwrap_err();
    assert!(r.touched().is_empty(), "{:?}", r.touched());

    // Revert outlines what went back
    r.ask("revert", json!({})).unwrap();
    let (mut ids, changed) = r.touched().remove(0);
    ids.sort_unstable();
    assert!(changed && ids == ["grading.contrast", "grading.masters.gain"]);
}

// ── The undo journal ─────────────────────────────────────────────────

fn set_contrast(r: &mut Rig, session: u64, value: f64) {
    r.ask_as(session, "set", json!({"changes": {"grading.contrast": value}})).unwrap();
}

fn by_hand(r: &mut Rig, contrast: f64) {
    let mut config = r.config();
    config["contrast"] = json!(contrast);
    r.host.edit_by_hand("grading", config);
}

#[test]
fn writing_after_hand_edit_including_same_value_keeps_human_edit() {
    // Case 1: write after hand edit reverts only to the hand edit
    {
        let mut r = Rig::new();
        set_contrast(&mut r, 0, 1.4);
        by_hand(&mut r, 1.7);
        set_contrast(&mut r, 0, 1.9);
        let back = r.ask("revert", json!({})).unwrap();
        assert_eq!(r.config()["contrast"], json!(1.7), "after_edit: {back}");
        assert_eq!(back["reverted"][0], json!({"id": "grading.contrast", "back_to": 1.7}));
        assert!(!r.plugin.can_undo());
    }

    // Case 2: writing the old AI value again after a hand edit is a new step reverting to hand edit
    {
        let mut r = Rig::new();
        set_contrast(&mut r, 0, 1.4);
        by_hand(&mut r, 1.7);
        set_contrast(&mut r, 0, 1.4);
        r.ask("revert", json!({})).unwrap();
        assert_eq!(r.config()["contrast"], json!(1.7), "equal_value_after_edit");
    }

    // Case 3: hand edit that lands back on AI's value is left alone on revert
    {
        let mut r = Rig::new();
        set_contrast(&mut r, 0, 1.4);
        by_hand(&mut r, 1.7);
        by_hand(&mut r, 1.4);
        let back = r.ask("revert", json!({})).unwrap();
        assert_eq!(back["reverted"], json!([]), "landed_same: {back}");
        assert!(back["left"][0]["why"].as_str().unwrap().contains("edited since"));
        assert_eq!(r.config()["contrast"], json!(1.4));
    }

    // Case 4: AI writing again after hand edit landed on same value is not folded into first step
    {
        let mut r = Rig::new();
        set_contrast(&mut r, 0, 1.4);
        by_hand(&mut r, 1.7);
        by_hand(&mut r, 1.4);
        set_contrast(&mut r, 0, 1.2);
        assert_eq!(r.plugin.journal.len(), 2, "not_folded: separate steps");
        let back = r.ask("revert", json!({})).unwrap();
        assert_eq!(r.config()["contrast"], json!(1.4), "not_folded: {back}");
        assert_eq!(back["reverted"], json!([{"id": "grading.contrast", "back_to": 1.4}]));
        assert!(back["left"][0]["why"].as_str().unwrap().contains("edited since"));
    }
}

/// A plugin's own rule: at unity gain the contrast is put back to 1 (as zooming out puts the pan back to the middle).
fn unity_gain_resets_contrast(_: &str, config: &mut Value) {
    if config["masters"]["gain"] == json!(1.0) {
        config["contrast"] = json!(1.0);
    }
}

#[test]
fn coupled_setting_revert_respects_human_edit_and_reverts_when_all_revert() {
    // Case 1: human edited coupled setting -> both stay untouched
    {
        let mut r = Rig::new();
        r.host.preset_rules = Some(unity_gain_resets_contrast);
        r.ask("set", json!({"changes": {"grading.masters.gain": 2.0, "grading.contrast": 1.5}})).unwrap();
        by_hand(&mut r, 1.8);
        let back = r.ask("revert", json!({})).unwrap();
        assert_eq!((r.config()["contrast"].clone(), r.config()["masters"]["gain"].clone()), (json!(1.8), json!(2.0)), "{back}");
        assert_eq!(back["reverted"], json!([]));
        let left: Vec<&str> = back["left"].as_array().unwrap().iter().map(|c| c["id"].as_str().unwrap()).collect();
        assert!(left.contains(&"grading.contrast") && left.contains(&"grading.masters.gain"));
        assert!(back["left"].as_array().unwrap().iter().any(|c| c["why"].as_str().unwrap().contains("would also have moved grading.contrast")));
    }

    // Case 2: neither edited by hand -> both revert together
    {
        let mut r = Rig::new();
        r.host.preset_rules = Some(unity_gain_resets_contrast);
        r.ask("set", json!({"changes": {"grading.masters.gain": 2.0, "grading.contrast": 1.5}})).unwrap();
        r.ask("revert", json!({})).unwrap();
        assert_eq!((r.config()["contrast"].clone(), r.config()["masters"]["gain"].clone()), (json!(1.0), json!(1.0)));
    }
}

#[test]
fn journal_noop_coalescing_back_to_start_and_ring_cap() {
    // Case 1: no-op writes leave journal empty
    {
        let mut r = Rig::new();
        set_contrast(&mut r, 0, 1.0);
        assert!(!r.plugin.can_undo() && r.plugin.journal.is_empty());
        assert_eq!(r.props(HEADER)["can-undo"], json!(false));
        for _ in 0..5 {
            let client = r.handle.open_client().unwrap();
            r.deliver();
            set_contrast(&mut r, client.session(), 1.0);
        }
        assert!(r.plugin.journal.is_empty());
    }

    // Case 2: repeated writes by same app coalesce and returning to start removes step
    {
        let mut r = Rig::new();
        for value in [1.1, 1.2, 1.3, 1.4] {
            set_contrast(&mut r, 0, value);
        }
        assert_eq!(r.plugin.journal.len(), 1);
        assert_eq!((r.plugin.journal[0].was.clone(), r.plugin.journal[0].now.clone()), (json!(1.0), json!(1.4)));
        set_contrast(&mut r, 0, 1.0);
        assert!(r.plugin.journal.is_empty() && !r.plugin.can_undo());
    }

    // Case 3: ring buffer caps at JOURNAL_KEPT in order
    {
        let mut r = Rig::new();
        let writes = JOURNAL_KEPT + 30;
        for i in 0..writes {
            let value = |n: usize| json!(0.5 + (n % 100) as f64 * 0.01);
            let was = if i == 0 { json!(1.0) } else { value(i - 1) };
            r.plugin.remember(1 + (i as u64 % 2), vec![("grading".into(), "contrast".into(), was, value(i))], None);
        }
        assert_eq!(r.plugin.journal.len(), JOURNAL_KEPT);
        assert!(r.plugin.journal.windows(2).all(|w| w[0].seq < w[1].seq));
        assert_eq!(r.plugin.journal.last().unwrap().seq, writes as u64);
    }
}

// ── Limits ───────────────────────────────────────────────────────────

#[test]
fn watch_deadlines_and_client_connection_cap() {
    assert!(deadline("watch", &json!({})) > Duration::from_secs(30));
    assert!(deadline("watch", &json!({"seconds": 120})) > Duration::from_secs(120));
    assert!(deadline("watch", &json!({"seconds": "soon"})) > Duration::from_secs(30));
    assert_eq!(deadline("stats", &json!({})), CALL_WAIT);

    let r = Rig::new();
    let clients: Vec<_> = (0..MAX_CLIENTS).map(|_| r.handle.open_client().unwrap()).collect();
    assert!(r.handle.open_client().err().unwrap().contains("Too many AI apps"));
    drop(clients);
    assert!(r.handle.open_client().is_ok());
}

#[test]
fn per_connection_and_global_call_concurrency_caps() {
    // Per-connection cap
    {
        let (release, wait) = channel::<()>();
        let wait = Mutex::new(wait);
        let call: Arc<Caller> = Arc::new(move |_, _| {
            let _ = wait.lock().unwrap().recv_timeout(Duration::from_secs(5));
            Ok(json!({"done": true}))
        });
        let (tx, rx) = channel();
        let input: String = (1..=PER_CONNECTION + 1)
            .map(|id| format!("{{\"jsonrpc\":\"2.0\",\"id\":{id},\"method\":\"tools/call\",\"params\":{{\"name\":\"watch\"}}}}\n"))
            .collect();
        serve_connection(std::io::Cursor::new(input), Arc::new(Mutex::new(Lines(tx))), call, Arc::new(|_| {}));
        let refused: Value = serde_json::from_str(&rx.recv_timeout(Duration::from_secs(5)).unwrap()).unwrap();
        assert_eq!((refused["id"].clone(), refused["result"]["isError"].clone()), (json!(PER_CONNECTION + 1), json!(true)));
        assert!(refused["result"]["content"][0]["text"].as_str().unwrap().contains("Too many calls"));
        for _ in 0..PER_CONNECTION {
            release.send(()).unwrap();
        }
        for _ in 0..PER_CONNECTION {
            let done: Value = serde_json::from_str(&rx.recv_timeout(Duration::from_secs(5)).unwrap()).unwrap();
            assert_eq!(done["result"]["isError"], json!(false));
        }
    }

    // Global cap
    {
        let r = Rig::new();
        let waiting: Vec<_> = (0..MAX_CALLS).map(|_| {
            let handle = r.handle.clone();
            std::thread::spawn(move || handle.call("watch", json!({})))
        }).collect();
        while r.handle.lock().waiting.len() < MAX_CALLS {
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(r.handle.call("status", json!({})).unwrap_err().contains("busy"));
        r.handle.detach();
        for w in waiting {
            assert_eq!(w.join().unwrap().unwrap_err(), off());
        }
    }
}

#[test]
fn disconnect_cancels_watch_and_stalled_writer_closes() {
    // Disconnected client cancels active watch and its timer
    {
        let mut r = Rig::new();
        let client = r.handle.open_client().unwrap();
        r.deliver();
        let (handle, session) = (r.handle.clone(), client.session());
        let waiting = std::thread::spawn(move || handle.call_as(session, "watch", json!({"seconds": 30})));
        while r.plugin.watches.is_empty() {
            r.deliver();
            std::thread::sleep(Duration::from_millis(1));
        }
        let token = r.host.scheduled.iter().find(|(_, t)| t.starts_with("watch:")).unwrap().1.clone();
        drop(client);
        assert_eq!(waiting.join().unwrap().unwrap_err(), "The AI app disconnected.");
        r.deliver();
        assert!(r.plugin.watches.is_empty() && r.plugin.open.is_empty());
        assert!(!r.host.is_scheduled(&token));
        assert_eq!(r.plugin.pending, 0);
    }

    // Stalled reader causes writer to time out and close connection
    #[cfg(unix)]
    {
        use crate::single_instance::Conn;
        let (ours, mut theirs) = std::os::unix::net::UnixStream::pair().unwrap();
        let writer = Conn::Unix(ours);
        writer.set_write_wait(Some(Duration::from_millis(100)));
        let mut closing = Closing(writer);
        let line = vec![b'x'; 1 << 16];
        assert!((0..4096).any(|_| closing.write_all(&line).is_err()), "write timed out");
        theirs.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let mut sink = vec![0u8; 1 << 16];
        let ended = loop {
            match theirs.read(&mut sink) {
                Ok(0) => break true,
                Ok(_) => {}
                Err(_) => break false,
            }
        };
        assert!(ended, "peer saw EOF");
    }
}

// ── The per-plugin times ─────────────────────────────────────────────

fn asked_for_times(r: &Rig) -> Vec<bool> {
    r.host.calls.iter().filter_map(|c| c.strip_prefix("want_stats mcp ").map(|on| on == "true")).collect()
}

#[test]
fn nerd_stats_timing_follows_standard_vs_nerd_watch() {
    for (label, args, during_unwant) in [
        ("standard", json!({"seconds": 24}), vec![true, false]),
        ("nerd", json!({"seconds": 20, "level": "nerd"}), vec![true]),
    ] {
        let mut r = Rig::new();
        r.stats_arrive(snapshot_of(vec![30.0; 10], 0));
        r.ask("stats", json!({"level": "nerd"})).unwrap();
        assert_eq!(asked_for_times(&r), [true], "{label}: initial nerd");
        let mut step = 0;
        r.ask_with("watch", args, |r| {
            if step == 0 && r.plugin.watches.len() == 1 {
                step = 1;
                r.plugin.on_event(&mut r.host, &Event::TimerFired { owner: NAME.into(), token: T_UNWANT.into() });
                assert_eq!(asked_for_times(r), during_unwant, "{label}: on unwant timer");
                let token = r.host.scheduled.iter().find(|(_, t)| t.starts_with("watch:")).unwrap().1.clone();
                r.stats_arrive(snapshot_of(vec![30.0; 3], 0));
                r.plugin.on_event(&mut r.host, &Event::TimerFired { owner: NAME.into(), token });
            }
        }).unwrap();
        assert_eq!(asked_for_times(&r), [true, false], "{label}: after watch ends");
    }
}

// ── Undo covers what actions change, survives a restart and tells the person's edits from its own ──

fn blur_action(r: &mut Rig) {
    let action = ActionSpec { id: "privacy_blur.auto".into(), label: "Privacy blur when someone walks in".into(), group: "Privacy blur".into(), params: vec![], repeats: false,
                              on_release: false, current: None, keywords: String::new() };
    r.host.actions = vec![("blur".into(), action)];
    r.host.plugin_configs.insert("blur".into(), json!({"on": true, "mode": "whole"}));
    r.host.plugins.push("blur".into());
    r.host.action_effects.insert("privacy_blur.auto".into(), ("blur".into(), json!({"on": false, "mode": "whole"})));
}

#[test]
fn run_action_changes_declared_and_undeclared_keys_and_reverts() {
    // Case 1: action moving declared settings is journalled, outlined, and reverted
    {
        let mut r = Rig::new();
        with_actions(&mut r);
        by_hand(&mut r, 1.4);
        let mut after = r.config();
        after["on"] = json!(false);
        after["contrast"] = json!(1.0);
        r.host.action_effects.insert("grading.reset".into(), ("grading".into(), after));
        let said = r.ask("run_action", json!({"action": "grading.reset"})).unwrap();
        let mut ids: Vec<&str> = said["changed"].as_array().unwrap().iter().map(|c| c["id"].as_str().unwrap()).collect();
        ids.sort_unstable();
        assert_eq!(ids, ["grading.contrast", "grading.on"], "declared: {said}");
        assert!(r.plugin.can_undo() && r.props(HEADER)["can-undo"] == json!(true));
        let (outlined, changed) = r.touched().remove(0);
        assert!(changed && outlined.contains(&"grading.on".to_string()) && outlined.contains(&"grading.contrast".to_string()));
        r.ask("revert", json!({})).unwrap();
        assert_eq!((r.config()["on"].clone(), r.config()["contrast"].clone()), (json!(true), json!(1.4)));
    }

    // Case 2: action toggling undeclared plugin state reverts via revert and header undo
    {
        let mut r = Rig::new();
        blur_action(&mut r);
        let said = r.ask("run_action", json!({"action": "privacy_blur.auto"})).unwrap();
        assert_eq!(said["changed"][0], json!({"id": "blur.on", "was": true, "now": false}), "undeclared: {said}");
        assert!(r.plugin.can_undo());
        let back = r.ask("revert", json!({})).unwrap();
        assert_eq!(back["reverted"], json!([{"id": "blur.on", "back_to": true}]));
        assert_eq!(r.host.plugin_configs["blur"], json!({"on": true, "mode": "whole"}));
        assert!(!r.plugin.can_undo());

        r.ask("set", json!({"changes": {"grading.contrast": 1.4}})).unwrap();
        r.ask("run_action", json!({"action": "privacy_blur.auto"})).unwrap();
        r.ui(HEADER, "undo", vec![]);
        assert_eq!((r.config()["contrast"].clone(), r.host.plugin_configs["blur"]["on"].clone()), (json!(1.0), json!(true)));
    }

    // Case 3: action moving undeclared key on plugin that declares other keys reverts too
    {
        let mut r = Rig::new();
        with_actions(&mut r);
        let mut grading = r.config();
        grading["lut"] = json!("other.cube");
        r.host.action_effects.insert("grading.reset".into(), ("grading".into(), grading));
        let said = r.ask("run_action", json!({"action": "grading.reset"})).unwrap();
        assert_eq!(said["changed"], json!([{"id": "grading.lut", "was": "keep.cube", "now": "other.cube"}]));
        r.ask("revert", json!({})).unwrap();
        assert_eq!(r.config()["lut"], json!("keep.cube"));
    }
}

#[test]
fn action_with_nothing_saved_reports_not_restored_and_journal_schedules_save() {
    let mut r = Rig::new();
    let saves = |r: &Rig| r.host.calls.iter().filter(|c| *c == "schedule_save").count();
    with_actions(&mut r);
    r.ask("run_action", json!({"action": "grading.reset"})).unwrap();
    assert!(!r.plugin.can_undo());
    let back = r.ask("revert", json!({})).unwrap();
    assert_eq!(back["reverted"], json!([]));
    assert_eq!(back["not_restored"][0]["action"], json!("grading.reset"));
    assert!(back["not_restored"][0]["why"].as_str().unwrap().contains("nothing to put back"));
    assert!(r.ask("revert", json!({})).unwrap().get("not_restored").is_none());

    let before_set = saves(&r);
    r.ask("set", json!({"changes": {"grading.contrast": 1.4}})).unwrap();
    let after_set = saves(&r);
    assert!(after_set > before_set);
    r.ask("run_action", json!({"action": "grading.reset"})).unwrap();
    assert!(saves(&r) > after_set);
    let before_undo = saves(&r);
    r.ui(HEADER, "undo", vec![]);
    assert!(saves(&r) > before_undo);
    assert_eq!(r.plugin.log().remove(0).text, "Undid what the AI changed, except 1 that couldn't be restored");
}

/// Saves the journal, starts a new run on the settings as they stand and hears the plugins are ready, as a restart does.
fn restarted(r: &Rig) -> Rig {
    let saved: Value = serde_json::from_str(&r.plugin.get_config().to_string()).unwrap();
    let mut after = Rig::new();
    after.host.edit_by_hand("grading", r.config());
    after.plugin.set_config(&saved).unwrap();
    after.plugin.on_plugins_ready(&mut after.host);
    after
}

#[test]
fn journal_persists_across_restart_and_loads_with_broken_entries() {
    // Case 1: saved journal survives restart, isolates new sessions, preserves seq order, saves on undo
    {
        let mut r = Rig::new();
        r.ask("set", json!({"changes": {"grading.contrast": 1.4, "grading.masters.gain": 0.5}})).unwrap();
        let saved: Value = serde_json::from_str(&r.plugin.get_config().to_string()).unwrap();
        assert_eq!((saved["access"].clone(), saved["journal"].as_array().unwrap().len()), (json!("read_and_change"), 2));
        let mut after = Rig::new();
        after.host.edit_by_hand("grading", r.config());
        after.plugin.set_config(&saved).unwrap();
        assert!(after.plugin.can_undo());
        assert_eq!(after.ask_as(1, "revert", json!({})).unwrap()["reverted"], json!([]));
        after.ask_as(1, "set", json!({"changes": {"grading.contrast": 1.2}})).unwrap();
        let seqs: Vec<u64> = after.plugin.journal.iter().map(|c| c.seq).collect();
        assert!(seqs.windows(2).all(|w| w[0] < w[1]), "{seqs:?}");
        after.plugin.undo_all(&mut after.host);
        assert_eq!((after.config()["contrast"].clone(), after.config()["masters"]["gain"].clone()), (json!(1.0), json!(1.0)));
        assert!(after.host.calls.iter().any(|c| c == "schedule_save"));
    }

    // Case 2: broken journal entries are skipped and config without journal preserves existing journal
    {
        let mut r = Rig::new();
        r.plugin.set_config(&json!({"journal": [{"seq": 3, "plugin": "grading", "key": "contrast", "source": "phone", "was": 1.0, "now": 1.4}, {"nonsense": true}, 7]})).unwrap();
        assert_eq!((r.plugin.journal.len(), r.plugin.journal[0].session), (1, PREVIOUS_RUN));
        r.plugin.set_config(&json!({"access": "read_only"})).unwrap();
        assert_eq!(r.plugin.journal.len(), 1);
    }
}

#[test]
fn restart_preserves_hand_edit_boundaries_and_cuts_chains_across_restarts() {
    // Case 1: hand edit after restart landing on same value blocks undo; untouched reverts
    {
        let mut r = Rig::new();
        set_contrast(&mut r, 0, 1.4);
        let mut after = restarted(&r);
        by_hand(&mut after, 1.7);
        by_hand(&mut after, 1.4);
        after.plugin.undo_all(&mut after.host);
        assert_eq!(after.config()["contrast"], json!(1.4), "edited_after_restart");
        let mut untouched = restarted(&r);
        untouched.plugin.undo_all(&mut untouched.host);
        assert_eq!(untouched.config()["contrast"], json!(1.0), "untouched_after_restart");
    }

    // Case 2: hand edit before restart landing on AI value survives StreamStopped & restart
    {
        let mut r = Rig::new();
        set_contrast(&mut r, 0, 1.4);
        by_hand(&mut r, 1.7);
        by_hand(&mut r, 1.4);
        r.plugin.on_event(&mut r.host, &Event::StreamStopped);
        let mut after = restarted(&r);
        after.plugin.undo_all(&mut after.host);
        assert_eq!(after.config()["contrast"], json!(1.4), "edited_before_restart");
    }

    // Case 3: hand edit between two steps blocks older step across one and two restarts
    {
        let mut r = Rig::new();
        let (a, b) = (r.handle.open_client().unwrap(), r.handle.open_client().unwrap());
        r.deliver();
        set_contrast(&mut r, a.session(), 1.4);
        by_hand(&mut r, 1.7);
        by_hand(&mut r, 1.4);
        set_contrast(&mut r, b.session(), 1.8);
        let mut once = restarted(&r);
        let mut twice = restarted(&once);
        once.plugin.undo_all(&mut once.host);
        assert_eq!(once.config()["contrast"], json!(1.4), "cut_chain_once");
        twice.plugin.undo_all(&mut twice.host);
        assert_eq!(twice.config()["contrast"], json!(1.4), "cut_chain_twice");
    }

    // Case 4: unedited two-step chain reverts both after restart
    {
        let mut r = Rig::new();
        let (a, b) = (r.handle.open_client().unwrap(), r.handle.open_client().unwrap());
        r.deliver();
        set_contrast(&mut r, a.session(), 1.4);
        set_contrast(&mut r, b.session(), 1.8);
        let mut after = restarted(&r);
        after.plugin.undo_all(&mut after.host);
        assert_eq!(after.config()["contrast"], json!(1.0), "intact_chain_after_restart");
    }
}

#[test]
fn legacy_journal_without_chains_and_cross_app_revert_chain_validity() {
    // Case 1: legacy journal without chain ids only undoes newest step
    {
        let mut r = Rig::new();
        r.plugin.set_config(&json!({"journal": [
            {"seq": 1, "plugin": "grading", "key": "contrast", "source": "phone", "was": 1.0, "now": 1.4},
            {"seq": 2, "plugin": "grading", "key": "contrast", "source": "phone", "was": 1.4, "now": 1.8},
        ]})).unwrap();
        by_hand(&mut r, 1.8);
        r.plugin.on_plugins_ready(&mut r.host);
        r.plugin.undo_all(&mut r.host);
        assert_eq!(r.config()["contrast"], json!(1.4), "legacy_no_chains");
    }

    // Case 2: B reverting after human edit between A and B does not re-validate A
    {
        let mut r = Rig::new();
        let (a, b) = (r.handle.open_client().unwrap(), r.handle.open_client().unwrap());
        r.deliver();
        set_contrast(&mut r, a.session(), 1.4);
        by_hand(&mut r, 1.7);
        by_hand(&mut r, 1.4);
        set_contrast(&mut r, b.session(), 1.8);
        r.ask_as(b.session(), "revert", json!({})).unwrap();
        assert_eq!(r.config()["contrast"], json!(1.4));
        let back = r.ask_as(a.session(), "revert", json!({})).unwrap();
        assert_eq!((r.config()["contrast"].clone(), back["reverted"].clone()), (json!(1.4), json!([])), "cut_cross_app");
    }

    // Case 3: B reverting with no human edit between A and B still lets A revert to start
    {
        let mut r = Rig::new();
        let (a, b) = (r.handle.open_client().unwrap(), r.handle.open_client().unwrap());
        r.deliver();
        set_contrast(&mut r, a.session(), 1.4);
        set_contrast(&mut r, b.session(), 1.8);
        r.ask_as(b.session(), "revert", json!({})).unwrap();
        let back = r.ask_as(a.session(), "revert", json!({})).unwrap();
        assert_eq!(r.config()["contrast"], json!(1.0), "intact_cross_app: {back}");
    }
}

#[test]
fn kept_changes_for_other_camera_or_disabled_plugin_revert_when_available() {
    // Case 1: unfocused camera change stays in journal across revert/undo until refocused
    {
        let mut r = Rig::new();
        set_contrast(&mut r, 0, 1.4);
        r.host.focused = Some("other phone".into());
        let back = r.ask("revert", json!({})).unwrap();
        assert_eq!(back["reverted"], json!([]));
        assert!(back["left"][0]["why"].as_str().unwrap().contains("kept"));
        assert!(r.plugin.can_undo() && r.props(HEADER)["can-undo"] == json!(true));
        r.ui(HEADER, "undo", vec![]);
        assert!(r.plugin.can_undo() && r.config()["contrast"] == json!(1.4));
        r.host.focused = Some("phone".into());
        let back = r.ask("revert", json!({})).unwrap();
        assert_eq!(back["reverted"], json!([{"id": "grading.contrast", "back_to": 1.0}]));
        assert!(!r.plugin.can_undo());
    }

    // Case 2: kept change stays in order beside undone change
    {
        let mut r = Rig::new();
        set_contrast(&mut r, 0, 1.4);
        r.host.focused = Some("other phone".into());
        r.ask("set", json!({"changes": {"grading.masters.gain": 0.5}})).unwrap();
        r.host.focused = Some("phone".into());
        r.ask("revert", json!({})).unwrap();
        assert_eq!((r.config()["contrast"].clone(), r.config()["masters"]["gain"].clone()), (json!(1.0), json!(0.5)));
        let kept: Vec<&str> = r.plugin.journal.iter().map(|c| c.key.as_str()).collect();
        assert_eq!(kept, ["masters.gain"]);
    }

    // Case 3: switched-off plugin change stays until plugin returns
    {
        let mut r = Rig::new();
        set_contrast(&mut r, 0, 1.4);
        let config = r.host.plugin_configs.remove("grading").unwrap();
        let back = r.ask("revert", json!({})).unwrap();
        assert!(back["left"][0]["why"].as_str().unwrap().contains("switched off"));
        assert!(r.plugin.can_undo());
        r.host.plugin_configs.insert("grading".into(), config);
        r.ask("revert", json!({})).unwrap();
        assert_eq!(r.config()["contrast"], json!(1.0));
    }
}

#[test]
fn reset_puts_access_back_and_keeps_the_journal() {
    let mut r = Rig::new();
    set_contrast(&mut r, 0, 1.4);
    r.read_only();
    assert!(r.plugin.reset_shown());
    let journal = r.plugin.get_config()["journal"].clone();
    assert!(!journal.as_array().unwrap().is_empty());
    r.ui(TAB, "reset-clicked", vec![]);
    assert_eq!(r.plugin.access(), Access::ReadAndChange);
    assert_eq!(r.plugin.get_config()["journal"], journal);
    assert!(!r.plugin.reset_shown());
    assert_eq!(r.props(TAB)["reset-shown"], json!(false));
    assert!(r.host.calls.iter().any(|c| c == "schedule_save"));
}
