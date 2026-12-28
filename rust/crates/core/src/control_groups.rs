//! The phone's camera-control groups: what a control belongs to, plus what the phone's state says about them (revisions,
//! and who changed a group last). The link and the Camera card read the same fields through this.

use serde_json::Value;
use std::collections::BTreeMap;

/// The groups a control can belong to. Every other control is the computer's alone with no revision.
pub const GROUPS: [&str; 5] = ["exposure", "wb", "focus", "zoom", "lens"];

/// The watcher's notification that the phone refused a control: `{"action": ..., "error": ...}`.
pub const REFUSED: &str = "refused";

/// The key of a watcher's notice that the phone answered a lens switch, holding its number.
pub const SWITCHED: &str = "switched";

/// The desktop's read ticket on a /v1/state response, kept through dispatch to the window.
pub const STATE_READ_TICKET: &str = "state_read_ticket";

/// A group's revision, by group name.
pub type Revs = BTreeMap<String, u64>;

/// The group a control action belongs to, or None for one only the computer has.
pub fn group_of(action: &str) -> Option<&'static str> {
    Some(match action {
        "auto" | "iso" | "shutter" | "exposure" | "exposure_hold" | "ae_comp" | "meter_point" | "ae_lock" => "exposure",
        // A point also meters, yet the focus is what the person asked for
        "focus_mode" | "focus_distance" | "focus_point" | "af_lock" => "focus",
        "wb_auto" | "wb_kelvin" | "wb_hold" | "awb_lock" => "wb",
        "zoom" => "zoom",
        "camera" => "lens",
        _ => return None,
    })
}

/// The `revs` of a phone's state; empty from a camera that has none.
pub fn revs_of(state: &Value) -> Revs {
    let Some(revs) = state.get("revs").and_then(Value::as_object) else { return Revs::new() };
    GROUPS.iter().filter_map(|g| Some((g.to_string(), revs.get(*g)?.as_u64()?))).collect()
}

/// Who changed a group last: "phone" or "computer".
pub fn origin_of<'a>(state: &'a Value, group: &str) -> Option<&'a str> {
    state.get("origin")?.get(group)?.as_str()
}

/// Lens and zoom commands to a phone carry this client's session and a rising number, and its state echoes the pair of the last
/// one it applied (`applied_session`, `applied_seq`). A state that doesn't echo the last one sent was read before it, so its
/// lens and zoom are old news.
#[derive(Default)]
pub struct CommandOrder {
    /// Random per client, so another computer's numbers are never taken for this one's.
    session: String,
    sent: u64,
    /// The last one the phone answered.
    acked: u64,
    /// The lens as last picked here or shown by a state that counts.
    lens: Option<String>,
    /// The lens and zoom revisions of the last state that counted.
    revs: [u64; 2],
}

impl CommandOrder {
    pub fn new(session: String) -> CommandOrder {
        CommandOrder { session, ..CommandOrder::default() }
    }

    pub fn session(&self) -> &str {
        &self.session
    }

    /// Whether this is the lens the phone is on, or on its way to.
    pub fn is_on(&self, id: &str) -> bool {
        self.lens.as_deref() == Some(id)
    }

    /// The command numbered `seq` is queued, with the lens it picks if it is a lens switch. True when that is another lens than the one known.
    pub fn sent(&mut self, seq: u64, lens: Option<&str>) -> bool {
        self.sent = seq;
        let Some(id) = lens.filter(|id| self.lens.as_deref() != Some(*id)) else { return false };
        self.lens = Some(id.to_string());
        true
    }

    /// The phone took the command numbered `seq`.
    pub fn delivered(&mut self, seq: u64) {
        self.acked = seq;
    }

    /// The command numbered `seq` never got there, or was turned down: no state has to echo it.
    pub fn gave_up(&mut self, seq: u64) {
        // Whichever lens it was meant for, the next pick goes out
        self.lens = None;
        if self.sent == seq {
            self.sent = self.acked;
        }
    }

    /// Takes the lens and zoom of a state read before the last command out of it: they stay as the last state that counted had them.
    pub fn screen(&mut self, state: &mut Value) {
        if let Some(applied) = state.get("applied_seq").and_then(Value::as_u64) {
            let ours = state.get("applied_session").and_then(Value::as_str) == Some(self.session.as_str());
            if self.sent > if ours { applied } else { 0 } {
                return self.take_out(state);
            }
        }
        let current = state.get("cameras").and_then(Value::as_array)
            .and_then(|c| c.iter().find(|c| c.get("current") == Some(&Value::Bool(true))))
            .and_then(|c| c.get("id")).and_then(Value::as_str);
        if let Some(id) = current {
            self.lens = Some(id.to_string());
        }
        let revs = revs_of(state);
        self.revs = ["lens", "zoom"].map(|group| revs.get(group).copied().unwrap_or(0));
    }

    fn take_out(&self, state: &mut Value) {
        for (group, rev) in ["lens", "zoom"].into_iter().zip(self.revs) {
            if state.get("revs").and_then(|r| r.get(group)).is_some() {
                state["revs"][group] = rev.into();
            }
            if origin_of(state, group).is_some() {
                state["origin"][group] = "computer".into();
            }
        }
        let Some(lens) = self.lens.as_deref() else { return };
        let Some(cameras) = state.get_mut("cameras").and_then(Value::as_array_mut) else { return };
        if cameras.iter().any(|c| c.get("id").and_then(Value::as_str) == Some(lens)) {
            for camera in cameras.iter_mut().filter_map(Value::as_object_mut) {
                let current = camera.get("id").and_then(Value::as_str) == Some(lens);
                camera.insert("current".into(), current.into());
            }
        }
    }
}

/// The groups whose revision rose since `before` with the phone as the last to change them, in GROUPS' order.
pub fn phone_moved(before: &Revs, state: &Value) -> Vec<&'static str> {
    let now = revs_of(state);
    GROUPS.iter().copied()
        .filter(|g| now.get(*g).copied().unwrap_or(0) > before.get(*g).copied().unwrap_or(0) && origin_of(state, g) == Some("phone"))
        .collect()
}

/// A changed zoom group can be entirely absent from the JSON when the phone returns to 1x.
pub fn phone_zoom_of(state: &Value) -> Option<(crate::view::PhoneZoom, f64)> {
    let num = |key: &str, default| state.get(key).map_or(Some(default), Value::as_f64);
    let zoom = crate::view::PhoneZoom {
        ratio: num("zoom_ratio", 1.0)?,
        crop: num("zoom_crop", 1.0)?,
        x: num("zoom_x", 0.5)?,
        y: num("zoom_y", 0.5)?,
    };
    Some((zoom, num("preview_crop", 1.0)?))
}

/// What a frame says about the camera right now, which a poll brings up to date in the shown stream's state without the rest of it.
const LIVE_FIELDS: [&str; 5] = ["lens_focus", "frame_iso", "frame_shutter_ns", "af_state", "ae_state"];

/// Copies a poll's live readings into the state plugins read (host.phone_state); one the poll left out is gone from it too.
pub fn refresh_live(kept: &mut Option<Value>, polled: &Value) {
    let Some(Value::Object(kept)) = kept else { return };
    for field in LIVE_FIELDS {
        match polled.get(field) {
            Some(v) => { kept.insert(field.into(), v.clone()); }
            None => { kept.remove(field); }
        }
    }
}

/// Puts a control that was just sent into the kept state of its camera, so what comes next before the phone answers starts from there.
pub fn note_sent(kept: &mut Option<Value>, body: &Value) {
    use serde_json::json;
    let Some(Value::Object(kept)) = kept else { return };
    let value = &body["value"];
    let number = value.as_f64().or_else(|| value.as_str()?.parse().ok());
    let mut put = |fields: &[(&str, Value)]| fields.iter().filter(|(_, v)| !v.is_null()).for_each(|(k, v)| { kept.insert(k.to_string(), v.clone()); });
    match body["action"].as_str().unwrap_or_default() {
        name @ ("torch" | "ois" | "black_level_lock" | "low_light" | "ae_lock" | "awb_lock" | "af_lock") => put(&[(name, json!(number == Some(1.0)))]),
        name @ ("ae_comp" | "nr_mode" | "edge_mode" | "focus_distance") => put(&[(name, json!(number))]),
        name @ ("stabilization" | "anti_flicker" | "aperture") => put(&[(name, value.clone())]),
        "focus_mode" => put(&[("focus_mode", value.clone()), ("af_lock", json!(false))]),
        "focus_point" => put(&[("focus_mode", json!("point"))]),
        "auto" => put(&[("auto", json!(true)), ("ae_lock", json!(false)), ("exposure_half", json!(""))]),
        "exposure_hold" => put(&[("auto", json!(false))]),
        "exposure" => put(&[("auto", json!(false)), ("iso", body["iso"].clone()), ("shutter_ns", body["shutter"].clone()), ("exposure_half", json!(body["half"].as_str().unwrap_or("")))]),
        "wb_auto" => put(&[("wb_manual", json!(false)), ("wb_mode", json!("auto")), ("awb_lock", json!(false))]),
        "wb_hold" => put(&[("wb_manual", json!(true)), ("wb_mode", json!("hold"))]),
        "wb_kelvin" => put(&[("wb_manual", json!(true)), ("wb_mode", json!("kelvin")), ("wb_kelvin", body["kelvin"].clone()), ("wb_tint", body["tint"].clone())]),
        "camera" => {
            for camera in kept.get_mut("cameras").and_then(Value::as_array_mut).into_iter().flatten().filter(|c| c.is_object()) {
                camera["current"] = json!(camera["id"] == body["id"]);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_state_from_before_the_last_command_keeps_its_lens_and_zoom_to_itself() {
        let state = |lens: &str, rev: u64, applied: u64| {
            json!({"cameras": [{"id": "0", "current": lens == "0"}, {"id": "2", "current": lens == "2"}],
                   "revs": {"lens": rev, "zoom": rev}, "origin": {"lens": "phone", "zoom": "phone"},
                   "applied_seq": applied, "applied_session": "me"})
        };
        let screened = |order: &mut CommandOrder, mut s: Value| {
            let was = s.clone();
            order.screen(&mut s);
            s != was
        };
        let mut order = CommandOrder::new("me".into());
        assert!(!screened(&mut order, state("0", 0, 0)));
        assert!(order.sent(5, Some("2")));
        assert!(!order.sent(6, Some("2")), "the lens it is going to anyway");
        assert!(screened(&mut order, state("0", 1, 5)), "one command short");
        let mut theirs = state("0", 1, 100);
        theirs["applied_session"] = "them".into();
        assert!(screened(&mut order, theirs), "another computer's number");
        assert!(!screened(&mut order, state("2", 2, 6)));
        assert!(!screened(&mut order, state("0", 3, 6)), "switched on the phone since");
        order.delivered(6);
        order.sent(7, None);
        order.gave_up(7);
        assert!(!screened(&mut order, state("0", 4, 6)), "it never got there");
        assert!(screened(&mut order, state("2", 5, 5)), "the one that did still counts");
    }

    #[test]
    fn only_a_phone_change_that_raised_a_revision_counts() {
        let before: Revs = [("exposure".to_string(), 2), ("wb".to_string(), 1)].into();
        let state = json!({"revs": {"exposure": 3, "wb": 1, "focus": 4, "zoom": 0, "lens": 0},
                           "origin": {"exposure": "phone", "wb": "phone", "focus": "computer", "zoom": "phone", "lens": "phone"}});
        assert_eq!(phone_moved(&before, &state), ["exposure"]);
        assert!(phone_moved(&before, &json!({"battery": 50})).is_empty());
    }
}
