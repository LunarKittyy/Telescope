//! The phone's camera-control groups: what a control belongs to, plus what the phone's state says about them (revisions,
//! and who changed a group last). The link and the Camera card read the same fields through this.

use serde_json::Value;
use std::collections::BTreeMap;

/// The groups a control can belong to. Every other control is the computer's alone with no revision.
pub const GROUPS: [&str; 5] = ["exposure", "wb", "focus", "zoom", "lens"];

/// The watcher's notification that the phone refused a control: `{"action": ..., "error": ...}`.
pub const REFUSED: &str = "refused";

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
        "wb_auto" | "wb_gains" | "wb_kelvin" | "wb_hold" | "awb_lock" => "wb",
        "zoom" => "zoom",
        "camera" => "lens",
        _ => return None,
    })
}

/// The `revs` of a phone's state; empty from a phone that has none.
pub fn revs_of(state: &Value) -> Revs {
    let Some(revs) = state.get("revs").and_then(Value::as_object) else { return Revs::new() };
    GROUPS.iter().filter_map(|g| Some((g.to_string(), revs.get(*g)?.as_u64()?))).collect()
}

/// Who changed a group last: "phone" or "computer".
pub fn origin_of<'a>(state: &'a Value, group: &str) -> Option<&'a str> {
    state.get("origin")?.get(group)?.as_str()
}

/// The lens the computer last picked on a phone. A state read before the pick got there still shows what was done on the lens
/// before, which mustn't take the pick back.
#[derive(Default)]
pub struct LensPick {
    lens: Option<String>,
    /// The lens revision of the newest state let through, and the first one that can hold the pick.
    rev: u64,
    floor: u64,
}

impl LensPick {
    /// A "camera" control for `id` is going out.
    pub fn sent(&mut self, id: &str) {
        if self.lens.as_deref() != Some(id) {
            self.floor = self.floor.max(self.rev) + 1;
            self.lens = Some(id.to_string());
        }
    }

    /// The pick never got there.
    pub fn failed(&mut self) {
        (self.lens, self.floor) = (None, 0);
    }

    /// Marks the lens and zoom of a state from before the pick as the computer's, so nothing takes them over.
    pub fn screen(&mut self, state: &mut Value) {
        let Some(&rev) = revs_of(state).get("lens") else { return };
        let current = state.get("cameras").and_then(Value::as_array)
            .and_then(|c| c.iter().find(|c| c.get("current") == Some(&Value::Bool(true))))
            .and_then(|c| c.get("id")).and_then(Value::as_str).map(str::to_string);
        // A count that went back is a phone that started again
        if rev < self.rev {
            self.floor = 0;
        } else if (rev < self.floor || (rev == self.floor && origin_of(state, "lens") == Some("phone"))) && current.is_some() && current != self.lens {
            for group in ["lens", "zoom"] {
                if origin_of(state, group).is_some() {
                    state["origin"][group] = "computer".into();
                }
            }
            return;
        }
        self.rev = rev;
        if current.is_some() {
            self.lens = current;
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_state_from_before_the_pick_keeps_its_lens_and_zoom_to_itself() {
        let state = |lens: &str, rev: u64, origin: &str| {
            json!({"cameras": [{"id": lens, "current": true}], "revs": {"lens": rev}, "origin": {"lens": origin, "zoom": "phone"}})
        };
        let screened = |pick: &mut LensPick, mut s: Value| {
            pick.screen(&mut s);
            s["origin"]["zoom"] == "computer"
        };
        let mut pick = LensPick::default();
        assert!(!screened(&mut pick, state("0", 0, "computer")));
        pick.sent("2");
        assert!(screened(&mut pick, state("0", 0, "computer")), "zoomed before the pick got there");
        assert!(screened(&mut pick, state("4", 1, "phone")), "switched before the pick got there");
        assert!(!screened(&mut pick, state("2", 2, "computer")), "the pick is there");
        assert!(!screened(&mut pick, state("0", 3, "phone")), "switched on the phone since");
        // Picking the lens the phone is on moves nothing, so its next switch still counts
        pick.sent("0");
        assert!(!screened(&mut pick, state("4", 4, "phone")));
        pick.sent("2");
        pick.failed();
        assert!(!screened(&mut pick, state("4", 4, "phone")), "the pick never got there");
        pick.sent("2");
        assert!(!screened(&mut pick, state("0", 0, "phone")), "the phone started again");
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
