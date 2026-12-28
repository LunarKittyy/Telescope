// Settings changed from outside the card (over MCP, by a preset, by a keyboard shortcut): the picture and the card follow at once, whichever plugin's they are.
use serde_json::{json, Map, Value};
use telescope_core::config::{ConfigFile, CONFIG_FILENAME};
use telescope_core::event::Event;
use telescope_core::host::{HostSettings, HostShell};
use telescope_core::settings::{SettingKind, SettingSpec};
use telescope_shell::host::Ctx;
use telescope_shell::shell::{Effect, State};

/// Those with no step in the picture, or one that reads the settings itself on every frame (Privacy blur, 3D and One picture).
const NO_STEP_TO_SWAP: [&str; 7] = ["privacy_blur", "stream_output", "preview", "notes", "microphone", "stereo", "composite"];

/// Every built-in plugin, set up and with nothing left to do.
fn everything(name: &str) -> State {
    let mut st = State::new(ConfigFile::at(telescope_core::testing::scratch_dir(name).join(CONFIG_FILENAME)));
    for plugin in crate::appearance_render::every_plugin(&st.bus.sender()) {
        st.register(plugin).unwrap();
    }
    for i in 0..st.slots.len() {
        st.call(i, |p, host| {
            p.on_plugins_ready(host);
            p.settings_sections(); // some tell a section only once it's there
        });
    }
    st.deliver_events();
    st
}

/// A value the setting doesn't have now.
fn another(spec: &SettingSpec, now: &Value) -> Value {
    match &spec.kind {
        SettingKind::Switch => json!(*now != json!(true)),
        SettingKind::Number { min, max, .. } => json!(if now.as_f64() == Some(*max) { *min } else { *max }),
        SettingKind::Choice(choices) => choices.iter().map(|(key, _)| json!(key)).find(|key| key != now).unwrap(),
    }
}

fn hears(st: &State, name: &str) -> (bool, bool) {
    let step = st.effects.iter().any(|e| matches!(e, Effect::FrameStep(plugin) if plugin == name));
    let shown = st.effects.iter().any(|e| matches!(e, Effect::Props { plugin, .. } if plugin == name));
    (step, shown)
}

#[test]
fn every_setting_changed_from_outside_reaches_the_picture_and_the_card() {
    let mut st = everything("outside-settings");
    let groups = Ctx { state: &mut st, me: "mcp".into() }.plugin_settings();
    assert!(groups.iter().any(|g| g.name == "chroma_key"));
    let (mut tried, mut missed) = (0, Vec::new());
    for group in groups {
        for spec in &group.settings {
            let now = spec.read(&st.plugin_config(&group.name).unwrap());
            let changes = Map::from_iter([(spec.key.clone(), another(spec, &now))]);
            st.effects.clear();
            let done = Ctx { state: &mut st, me: "mcp".into() }.change_plugin_settings(&group.name, &changes);
            if done.is_err() || spec.read(&st.plugin_config(&group.name).unwrap()) == now {
                continue; // one it can't have here (vision isn't there, a phone isn't)
            }
            tried += 1;
            let (step, shown) = hears(&st, &group.name);
            if !step || !shown {
                missed.push(format!("{}.{}: step {step}, card {shown}", group.name, spec.key));
            }
        }
    }
    assert!(tried > 80, "{tried}");
    assert!(missed.is_empty(), "{missed:#?}");
}

#[test]
fn every_action_that_changes_a_setting_of_a_picture_effect_reaches_the_picture() {
    let mut st = everything("outside-actions");
    st.streams.streaming = true;
    st.streams.source_id = Some("phone".into());
    st.bus.emit(Event::StreamStarted { url: "http://phone".into() });
    st.deliver_events();
    let actions = Ctx { state: &mut st, me: "shortcuts".into() }.shortcut_actions();
    let (mut tried, mut missed) = (0, Vec::new());
    for (plugin, action) in actions {
        let defaults: Map<String, Value> = action.params.iter().filter_map(|p| Some((p["name"].as_str()?.to_string(), p.get("default")?.clone()))).collect();
        // As it comes, then with every choice of every pick
        let picks = action.params.iter().filter_map(|p| Some((p["name"].as_str()?, p.get("choices")?.as_array()?)))
            .flat_map(|(name, choices)| choices.iter().map(move |c| (name.to_string(), c[0].clone())));
        let tries: Vec<Map<String, Value>> = std::iter::once(defaults.clone()).chain(picks.map(|(name, pick)| {
            let mut params = defaults.clone();
            if name == "option" {
                params.insert("op".into(), json!("set"));
            }
            params.insert(name, pick);
            params
        })).collect();
        for params in tries {
            let before = st.plugin_config(&plugin);
            st.effects.clear();
            Ctx { state: &mut st, me: "shortcuts".into() }.run_action(&plugin, &action.id, &Value::Object(params.clone()));
            if st.plugin_config(&plugin) == before {
                continue;
            }
            tried += 1;
            let (step, shown) = hears(&st, &plugin);
            if !shown || !step && !NO_STEP_TO_SWAP.contains(&plugin.as_str()) {
                missed.push(format!("{plugin} {} {}: step {step}, card {shown}", action.id, Value::Object(params)));
            }
        }
    }
    assert!(tried > 40, "{tried}");
    assert!(missed.is_empty(), "{missed:#?}");
}
