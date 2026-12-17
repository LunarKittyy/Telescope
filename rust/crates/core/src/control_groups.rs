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
    fn only_a_phone_change_that_raised_a_revision_counts() {
        let before: Revs = [("exposure".to_string(), 2), ("wb".to_string(), 1)].into();
        let state = json!({"revs": {"exposure": 3, "wb": 1, "focus": 4, "zoom": 0, "lens": 0},
                           "origin": {"exposure": "phone", "wb": "phone", "focus": "computer", "zoom": "phone", "lens": "phone"}});
        assert_eq!(phone_moved(&before, &state), ["exposure"]);
        assert!(phone_moved(&before, &json!({"battery": 50})).is_empty());
    }
}
