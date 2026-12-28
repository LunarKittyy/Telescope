//! What `telescope --action` and the MCP server's run_action share: the actions' params and how they are checked, the app's own actions and the
//! request `--action` sends. Not a plugin, so Shortcuts and MCP use it without knowing each other.

use serde_json::{json, Map, Value};
use telescope_core::actions;
use telescope_core::host::Host;
use telescope_core::i18n::{n_, tr, trn_open, Fields};
use telescope_core::ui::ActionSpec;

/// Set on a request whose answer is read in a terminal, so the window needn't say it too.
pub const IN_TERMINAL: &str = "in_terminal";

pub(crate) const WINDOW_SHOWN: &str = n_("Telescope: shown");

pub(crate) fn choice(name: &str, label: &str, default: &str, choices: &[(&str, String)]) -> Value {
    json!({"name": name, "label": label, "kind": "choice", "default": default,
           "choices": choices.iter().map(|(v, l)| json!([v, l])).collect::<Vec<_>>()})
}

/// The param that names the camera an action is for, by its source's id. It is no param of the action's own: about_one_camera() says which take it.
pub(crate) const CAMERA: &str = "camera";

/// The camera these params name, "" for the one in the preview.
pub(crate) fn camera_in(params: &Map<String, Value>) -> &str {
    params.get(CAMERA).and_then(Value::as_str).unwrap_or("")
}

/// Every camera an action could be for, as (id, name), those the person uses first.
pub(crate) fn cameras(host: &dyn Host) -> Vec<(String, String)> {
    let mut all: Vec<(String, String)> = host.cameras().into_iter().map(|c| (c.id, c.name)).collect();
    for c in host.running_cameras() {
        if !all.iter().any(|(id, _)| *id == c.source_id) {
            all.push((c.source_id, c.name));
        }
    }
    all
}

/// The id of the camera called `name` (its id will do too), or which there are.
pub(crate) fn camera_called(host: &dyn Host, name: &str) -> Result<String, String> {
    let all = cameras(host);
    let same = |text: &str| text.trim().to_lowercase() == name.trim().to_lowercase();
    let named: Vec<&String> = all.iter().filter(|(id, _)| id == name).chain(all.iter().filter(|(id, n)| id != name && same(n))).map(|(id, _)| id).collect();
    match named.as_slice() {
        [id] => Ok(id.to_string()),
        [id, ..] if *id == name => Ok(id.to_string()),
        [] => {
            let options = if all.is_empty() { tr("nothing right now") } else { all.iter().map(|(_, n)| n.as_str()).collect::<Vec<_>>().join(" | ") };
            Err(tr("{name} can be {options}, not {value}.").field("name", CAMERA).field("options", options).field("value", format!("'{name}'")))
        }
        ids => Err(tr("More than one camera is called {name}. Use one of these ids: {ids}").field("name", format!("'{name}'")).field("ids", ids.iter().map(|id| id.as_str()).collect::<Vec<_>>().join(" | "))),
    }
}

/// An action where it is going to run.
#[derive(Clone)]
pub(crate) struct Place {
    pub owner: Option<String>,
    pub action: ActionSpec,
    /// The camera it was asked for, by id and name. None: whichever is in the preview.
    camera: Option<(String, String)>,
    /// The one that was asked for and isn't on, when that is another.
    missed: Option<String>,
}

impl Place {
    /// The params it runs with, the camera among them.
    pub fn with(&self, params: Map<String, Value>) -> Value {
        let mut params = params;
        match &self.camera {
            Some((id, _)) => params.insert(CAMERA.into(), json!(id)),
            None => params.remove(CAMERA),
        };
        Value::Object(params)
    }

    pub fn camera_id(&self) -> Option<&str> {
        self.camera.as_ref().map(|(id, _)| id.as_str())
    }

    /// "Torch: on (Pixel 8)", so an answer says which camera it was.
    pub fn said(&self, text: String) -> String {
        match (&self.camera, &self.missed) {
            (Some((_, name)), Some(missed)) => tr("{what} ({camera}). {missed} isn't on.").field("what", text).field("camera", name).field("missed", missed),
            (Some((_, name)), None) => tr("{what} ({camera})").field("what", text).field("camera", name),
            _ => text,
        }
    }
}

/// Where action `id` runs with these params, or why it can't. `found` is the action as the camera in the preview has it, `called` what the camera was
/// called when the params were made.
pub(crate) fn place(host: &mut dyn Host, found: Option<(Option<String>, ActionSpec)>, id: &str, params: &Map<String, Value>, called: &str) -> Option<Result<Place, String>> {
    let wanted = camera_in(params).to_string();
    if wanted.is_empty() || !actions::about_one_camera(id) {
        return found.map(|(owner, action)| Ok(Place { owner, action, camera: None, missed: None }));
    }
    let running = host.running_cameras();
    let ids: Vec<&str> = running.iter().map(|c| c.source_id.as_str()).collect();
    let owner = found.as_ref().and_then(|(owner, _)| owner.clone()).unwrap_or_else(|| actions::owner_of(id).to_string());
    let label = found.as_ref().map(|(_, a)| a.label.clone()).or_else(|| actions::PHONE_ACTIONS.iter().find(|a| a.id == id).map(|a| tr(a.label)));
    let label = label.unwrap_or_else(|| id.to_string());
    let name = host.camera_name(&wanted).or_else(|| Some(called.to_string()).filter(|n| !n.is_empty())).unwrap_or_else(|| wanted.clone());
    let Some(target) = actions::camera_for(id, &wanted, &ids, host.has_streamed(&wanted)) else {
        return Some(Err(actions::slider_text(&label, &tr("{camera} isn't on").field("camera", &name))));
    };
    let its_name = running.iter().find(|c| c.source_id == target).map_or_else(|| target.to_string(), |c| c.name.clone());
    let missed = (target != wanted).then_some(name);
    let Some(action) = host.actions_at(&owner, target).into_iter().find(|a| a.id == id) else {
        let why = host.plugin_off(&owner).map(|p| trn_open("{plugins} is turned off", "{plugins} are turned off", 1).field("plugins", p))
            .or_else(|| host.why_not(&owner, id, &json!({CAMERA: target}))).unwrap_or_else(|| tr("This camera doesn't have this control"));
        return Some(Err(tr("{what} ({camera})").field("what", actions::slider_text(&label, &why)).field("camera", its_name)));
    };
    Some(Ok(Place { owner: Some(owner), action, camera: Some((target.to_string(), its_name)), missed }))
}

/// Runs it: what to say about it, or None when it can't right now.
pub(crate) fn run(host: &mut dyn Host, place: &Place, params: &Value) -> Option<String> {
    let said = match &place.owner {
        None => run_own(host, &place.action.id, params),
        Some(owner) => host.run_action(owner, &place.action.id, params),
    };
    said.map(|text| place.said(text))
}

/// The app's own actions, which belong to no card (create_actions).
pub(crate) fn own_actions() -> Vec<ActionSpec> {
    let streaming = [("toggle", tr("Start or stop")), ("start", tr("Start")), ("stop", tr("Stop"))];
    let camera = [("toggle", tr("Switch on or off")), ("on", tr("Turn on")), ("off", tr("Turn off"))];
    let spec = |id: &str, label: String, params: Vec<Value>| ActionSpec {
        id: id.into(), label, group: "Telescope".into(), params, repeats: false, on_release: false, current: None,
        keywords: String::new(),
    };
    vec![
        spec("streaming.start_stop", tr("Streaming"), vec![choice("mode", &tr("Does"), "toggle", &streaming)]),
        spec("streaming.camera", tr("Phone camera"), vec![choice("mode", &tr("Does"), "toggle", &camera)]),
        spec("window.show_hide", tr("Show or hide Telescope"), Vec::new()),
    ]
}

pub(crate) fn run_own(host: &mut dyn Host, id: &str, p: &Value) -> Option<String> {
    let mode = p["mode"].as_str().unwrap_or("toggle");
    match id {
        "streaming.start_stop" => {
            let running = host.is_streaming() || host.is_starting();
            if mode == "start" || (mode == "toggle" && !running) {
                if running {
                    return Some(tr("Already streaming"));
                }
                // A key or --action from another app: not a click in the window, so no questions in dialogs
                host.start_stream(false);
                return Some(tr("Streaming: starting"));
            }
            host.stop_all_streams(); // with nothing streaming, a camera can still be waiting for its virtual camera
            Some(if running { tr("Streaming: stopped") } else { tr("Not streaming") })
        }
        "streaming.camera" => {
            let on = host.is_camera_on();
            let want = match mode {
                "on" => true,
                "off" => false,
                _ => !on,
            };
            if want != on {
                if !want && !host.can_turn_camera_off().0 {
                    return None;
                }
                host.set_camera_on(want, false);
            }
            Some(if host.is_camera_on() { tr("Phone camera: on") } else { tr("Phone camera: off") })
        }
        "window.show_hide" => Some(if host.toggle_window() { tr(WINDOW_SHOWN) } else { tr("Telescope: hidden") }),
        _ => None,
    }
}

/// Why run_own() refused.
pub(crate) fn why_own(host: &dyn Host, id: &str) -> Option<String> {
    Some(host.can_turn_camera_off().1).filter(|why| id == "streaming.camera" && !why.is_empty())
}

/// Every action by its id in the order the plugins give them, this one's own where it sits (first when the host
/// doesn't list it), then grouped by card with the app's own group first (start()'s grouping); the plugin that runs
/// each, None for this one.
pub(crate) fn all_actions(host: &dyn Host) -> Vec<(Option<String>, ActionSpec)> {
    let listed = host.shortcut_actions();
    let mut out: Vec<(Option<String>, ActionSpec)> = Vec::new();
    if !listed.iter().any(|(plugin, _)| plugin == "shortcuts") {
        out.extend(own_actions().into_iter().map(|a| (None, a)));
    }
    let mut own_added = !out.is_empty();
    for (plugin, action) in listed {
        if plugin == "shortcuts" {
            if !own_added {
                own_added = true;
                out.extend(own_actions().into_iter().filter(|o| !out.iter().any(|(_, a)| a.id == o.id)).map(|a| (None, a)).collect::<Vec<_>>());
            }
        } else if !out.iter().any(|(_, a)| a.id == action.id) {
            out.push((Some(plugin), action));
        }
    }
    let mut groups = vec!["Telescope".to_string()];
    for (_, a) in &out {
        if !groups.contains(&a.group) {
            groups.push(a.group.clone());
        }
    }
    out.sort_by_key(|(_, a)| groups.iter().position(|g| *g == a.group));
    out
}

pub(crate) fn choices(p: &Value) -> Vec<(String, String)> {
    p["choices"].as_array().map(|list| list.iter().filter_map(|c| {
        let value = match &c[0] { Value::String(s) => s.clone(), other => other.to_string() };
        Some((value, c[1].as_str()?.to_string()))
    }).collect()).unwrap_or_default()
}

pub(crate) fn number(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse::<f64>().ok(),
        _ => None,
    }
}

pub(crate) fn shown(p: &Value, full: &Map<String, Value>) -> bool {
    match p.get("shown_if").and_then(Value::as_array) {
        Some(cond) => {
            let value = cond.first().and_then(Value::as_str).and_then(|n| full.get(n)).cloned().unwrap_or(Value::Null);
            cond.get(1).and_then(Value::as_array).is_some_and(|vals| vals.contains(&value))
        }
        None => true,
    }
}

/// A param's value as it takes it, or its default when it can't be (Param.clean).
pub(crate) fn clean_value(p: &Value, given: Option<&Value>) -> Value {
    let default = p["default"].clone();
    let Some(given) = given else { return default };
    if p["kind"] == "number" {
        let Some(n) = (match given { Value::Bool(_) => None, v => number(v) }).filter(|n| n.is_finite()) else { return default };
        let lo = p["minimum"].as_f64().unwrap_or(f64::NEG_INFINITY);
        let hi = p["maximum"].as_f64().unwrap_or(f64::INFINITY).max(lo);
        let n = n.clamp(lo, hi);
        return json!(actions::round_to(n, p["decimals"].as_u64().unwrap_or(0) as usize));
    }
    if choices(p).iter().any(|(v, _)| Value::String(v.clone()) == *given) {
        return given.clone();
    }
    // A choice that's gone from a list that changes (a deleted preset) stays, so the binding still says what it was for
    if p["dynamic"] == true && given.as_str().is_some_and(|s| !s.is_empty()) {
        return given.clone();
    }
    default
}

/// params with every one of the action's settings filled in and cleaned (full_params).
pub(crate) fn full_params(action: &ActionSpec, params: &Map<String, Value>) -> Map<String, Value> {
    let mut out = Map::new();
    for p in &action.params {
        let Some(name) = p["name"].as_str() else { continue };
        out.insert(name.into(), clean_value(p, params.get(name)));
    }
    // Kept even where it isn't offered: the action is never for another camera than it was made for
    if !camera_in(params).is_empty() && actions::about_one_camera(&action.id) {
        out.insert(CAMERA.into(), json!(camera_in(params)));
    }
    out
}

/// An action's params as it runs with them, or why it won't: a name it doesn't have, a value it can't take, a number it needs and wasn't
/// given. A typo must not quietly run the default. `strict_range` turns a number outside its range into a problem where `--action` carries on
/// with the nearest one it takes.
pub fn checked_params(action: &ActionSpec, given: &Map<String, Value>, strict_range: bool) -> Result<Map<String, Value>, String> {
    let mut unknown: Vec<&String> = given.keys().filter(|k| !action.params.iter().any(|p| p["name"] == **k)).collect();
    unknown.sort();
    if let Some(name) = unknown.first() {
        return Err(tr("{action} has no setting {name}.").field("action", &action.id).field("name", format!("'{name}'")));
    }
    match param_problem(action, given, strict_range) {
        Some(problem) => Err(problem),
        None => Ok(full_params(action, given)),
    }
}

/// Why --action's settings won't do, or None (_remote_param_problem): a typo must not quietly run the default.
pub(crate) fn param_problem(action: &ActionSpec, params: &Map<String, Value>, strict_range: bool) -> Option<String> {
    for p in &action.params {
        let Some(name) = p["name"].as_str() else { continue };
        let Some(value) = params.get(name) else { continue };
        let shown_value = match value { Value::String(s) => format!("'{s}'"), other => other.to_string() };
        if p["kind"] == "number" {
            if !number(value).is_some_and(f64::is_finite) {
                return Some(tr("{name} has to be a number, not {value}.").field("name", name).field("value", &shown_value));
            }
            let n = number(value).unwrap_or_default();
            let (lo, hi) = (p["minimum"].as_f64().unwrap_or(f64::NEG_INFINITY), p["maximum"].as_f64().unwrap_or(f64::INFINITY));
            if strict_range && (n < lo || n > hi) {
                return Some(tr("{name} goes from {low} to {high}. {value} is out of range.").field("name", name).field("low", fmt_number(lo))
                    .field("high", fmt_number(hi)).field("value", fmt_number(n)));
            }
        } else {
            let options = choices(p);
            if !options.iter().any(|(v, _)| Value::String(v.clone()) == *value) {
                let listed = if options.is_empty() { tr("nothing right now") } else {
                    options.iter().map(|(v, _)| v.as_str()).collect::<Vec<_>>().join(" | ")
                };
                return Some(tr("{name} can be {options}, not {value}.").field("name", name).field("options", &listed)
                    .field("value", &shown_value));
            }
        }
        if value == "hold" {
            return Some(tr("hold needs a key to let go of; use toggle, on or off with --action."));
        }
    }
    let full = full_params(action, params);
    for p in &action.params {
        let Some(name) = p["name"].as_str() else { continue };
        if shown(p, &full) && p["kind"] == "number" && full.get(name).is_none_or(Value::is_null) {
            return Some(tr("{action} needs {name}=… for that.").field("action", &action.id).field("name", name));
        }
    }
    None
}

/// A number as a person would write it.
pub(crate) fn fmt_number(n: f64) -> String {
    // Six decimals hide what a step like 1/3 or a scale of 0.1 leaves behind
    let text = format!("{n:.6}");
    let text = text.trim_end_matches('0').trim_end_matches('.');
    if text == "-0" { "0".into() } else { text.into() }
}

/// What --list-actions prints (list_text).
pub(crate) fn list_text(actions: &[(Option<String>, ActionSpec)]) -> String {
    let mut lines = Vec::new();
    for (_, a) in actions {
        lines.push(format!("{}  ({}: {})", a.id, a.group, a.label));
        for p in &a.params {
            let name = p["name"].as_str().unwrap_or("");
            if p["kind"] == "number" {
                let (lo, hi) = (p["minimum"].as_f64().unwrap_or(0.0), p["maximum"].as_f64().unwrap_or(0.0));
                lines.push(format!("    {name}=<number {} to {}{}>", fmt_number(lo), fmt_number(hi), p["suffix"].as_str().unwrap_or("")));
            } else {
                let values = choices(p).into_iter().map(|(v, _)| v).collect::<Vec<_>>().join(" | ");
                let values = if values.is_empty() { "…".to_string() } else { values };
                let default = match &p["default"] { Value::String(s) => s.clone(), Value::Null => String::new(), v => v.to_string() };
                lines.push(if default.is_empty() { format!("    {name}={values}") } else { format!("    {name}={values}  (default {default})") });
            }
        }
    }
    lines.join("\n")
}

/// A request's answer; a crash in it is still answered, or the asking copy waits out its time.
pub(crate) fn answered(run: impl FnOnce() -> Value) -> Value {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(run)).unwrap_or_else(|_| {
        log::error!("A --action request failed");
        json!({"ok": false, "text": tr("The action failed. Copy diagnostics has the details.")})
    })
}

/// "Torch: This lens has no flash to use as a torch": an action that didn't run, with the reason its card gives. None without one.
pub(crate) fn why_refused(host: &mut dyn Host, plugin: Option<&str>, action: &ActionSpec, params: &Value) -> Option<String> {
    let why = match plugin {
        Some(plugin) => host.why_not(plugin, &action.id, params),
        None => why_own(host, &action.id),
    };
    why.or_else(|| gone_choice(action, params)).map(|why| actions::slider_text(&action.label, &why))
}

/// why_refused(), or that it can't be used when nothing says why.
pub(crate) fn refusal(host: &mut dyn Host, place: &Place, params: &Value) -> String {
    let why = why_refused(host, place.owner.as_deref(), &place.action, params)
        .unwrap_or_else(|| tr("{action} can't be used right now (no device, or the control is off).").field("action", &place.action.label));
    place.said(why)
}

/// A saved choice that isn't in the list anymore (a deleted preset), as the editor names it.
fn gone_choice(action: &ActionSpec, params: &Value) -> Option<String> {
    let full = params.as_object()?;
    action.params.iter().filter(|p| p["kind"] == "choice" && shown(p, full)).find_map(|p| {
        let value = full.get(p["name"].as_str()?)?.as_str().filter(|v| !v.is_empty())?;
        (!choices(p).iter().any(|(v, _)| v == value)).then(|| tr("{value} (no longer available)").field("value", value))
    })
}

/// Why no plugin offers an action this version has: its plugin is off, or it comes with a camera that isn't there. None for an id it hasn't got.
pub(crate) fn why_missing(host: &mut dyn Host, id: &str) -> Option<String> {
    let owner = actions::owner_of(id);
    if let Some(plugin) = host.plugin_off(owner) {
        return Some(trn_open("{plugins} is turned off", "{plugins} are turned off", 1).field("plugins", plugin));
    }
    let action = actions::PHONE_ACTIONS.iter().find(|a| a.id == id && host.has_plugin(a.plugin))?;
    let why = host.why_not(action.plugin, id, &Value::Null)
        .unwrap_or_else(|| if host.is_streaming() { tr("This camera doesn't have this control") } else { tr("Not streaming") });
    Some(actions::slider_text(&tr(action.label), &why))
}

/// A `telescope --action` request: {"list": true}, or {"action": id, "params": {name: value}} (handle_remote).
pub fn handle_remote(host: &mut dyn Host, request: &Value) -> Value {
    let actions = all_actions(host);
    if request["list"].as_bool() == Some(true) {
        let mut text = list_text(&actions);
        let names: Vec<String> = cameras(host).into_iter().map(|(_, name)| name).collect();
        if names.len() > 1 {
            // Once at the end: it would double the list to say it for each
            let groups = actions.iter().filter(|(_, a)| actions::about_one_camera(&a.id)).fold(Vec::<&str>::new(), |mut groups, (_, a)| {
                if !groups.contains(&a.group.as_str()) {
                    groups.push(&a.group);
                }
                groups
            });
            text.push_str(&format!("\n\n{}\n    {CAMERA}={}", tr("These can also name a camera that isn't in the preview: {cards}").field("cards", groups.join(", ")), names.join(" | ")));
        }
        return json!({"ok": true, "text": text});
    }
    let wanted = request["action"].as_str().unwrap_or("");
    let mut params = request["params"].as_object().cloned().unwrap_or_default();
    let named = match params.get(CAMERA) {
        Some(name) if actions::about_one_camera(wanted) => name.as_str().map_or_else(|| name.to_string(), String::from),
        _ => String::new(),
    };
    if !named.is_empty() {
        match camera_called(host, &named) {
            Ok(id) => params.insert(CAMERA.into(), json!(id)),
            Err(text) => return json!({"ok": false, "text": text}),
        };
    } else if actions::about_one_camera(wanted) {
        params.remove(CAMERA);
    }
    let found = actions.into_iter().find(|(_, a)| a.id == wanted);
    let Some(place) = place(host, found, wanted, &params, &named) else {
        if let Some(why) = why_missing(host, wanted) {
            return json!({"ok": false, "text": why});
        }
        let shown = match &request["action"] { Value::String(s) => format!("'{s}'"), Value::Null => "None".into(), v => v.to_string() };
        return json!({"ok": false, "text": tr("No action called {action}. telescope --list-actions lists them.").field("action", &shown)});
    };
    let checked = place.and_then(|place| {
        if place.camera.is_some() {
            params.remove(CAMERA);
        }
        let full = checked_params(&place.action, &params, false)?;
        Ok((place.with(full), place))
    });
    let (full, place) = match checked {
        Ok(checked) => checked,
        Err(text) => return json!({"ok": false, "text": text}),
    };
    match run(host, &place, &full) {
        Some(text) => json!({"ok": true, "text": text}),
        None => json!({"ok": false, "text": refusal(host, &place, &full)}),
    }
}

#[cfg(test)]
mod tests {
    use super::fmt_number;

    #[test]
    fn numbers_are_listed_without_what_floats_leave_behind() {
        let shown = [0.09999999999999999, 4.0000000799999995, 1000.0, -0.0, 0.5, -12.25, 100.0, 1e-9].map(fmt_number);
        assert_eq!(shown, ["0.1", "4", "1000", "0", "0.5", "-12.25", "100", "0"]);
    }
}
