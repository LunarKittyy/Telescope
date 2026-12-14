//! The phone's camera-control groups: what a control belongs to, plus what the phone's state says about them (revisions,
//! who changed a group last, which are locked on the phone). The link and the Camera card read the same fields through this.

use serde_json::Value;
use std::collections::BTreeMap;

/// The groups a control can belong to. Every other control is the computer's alone with no revision.
pub const GROUPS: [&str; 5] = ["exposure", "wb", "focus", "zoom", "lens"];

/// A group's revision, by group name.
pub type Revs = BTreeMap<String, u64>;

/// The group a control action belongs to, or None for one only the computer has.
pub fn group_of(action: &str) -> Option<&'static str> {
    Some(match action {
        "auto" | "iso" | "shutter" | "exposure" | "ae_comp" | "meter_point" => "exposure",
        // A point also meters, yet the focus is what the person asked for
        "focus_mode" | "focus_distance" | "focus_point" => "focus",
        "wb_auto" | "wb_gains" | "wb_kelvin" | "wb_hold" => "wb",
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

/// The groups locked on the phone.
pub fn locked_in(state: &Value) -> Vec<String> {
    state.get("locked").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(String::from).collect()
}

pub fn is_locked(state: &Value, group: &str) -> bool {
    state.get("locked").and_then(Value::as_array).is_some_and(|l| l.iter().any(|g| g.as_str() == Some(group)))
}

/// The groups whose revision rose since `before` with the phone as the last to change them, in GROUPS' order.
pub fn phone_moved(before: &Revs, state: &Value) -> Vec<&'static str> {
    let now = revs_of(state);
    GROUPS.iter().copied()
        .filter(|g| now.get(*g).copied().unwrap_or(0) > before.get(*g).copied().unwrap_or(0) && origin_of(state, g) == Some("phone"))
        .collect()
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

    #[test]
    fn controls_belong_to_their_group() {
        assert_eq!(group_of("shutter"), Some("exposure"));
        assert_eq!(group_of("wb_kelvin"), Some("wb"));
        assert_eq!(group_of("focus_point"), Some("focus"));
        assert_eq!(group_of("camera"), Some("lens"));
        assert_eq!(group_of("bitrate"), None);
        assert_eq!(group_of("ois"), None);
    }

    #[test]
    fn locks_are_read_from_the_state() {
        let state = json!({"locked": ["wb", "zoom"]});
        assert_eq!(locked_in(&state), ["wb", "zoom"]);
        assert!(is_locked(&state, "wb") && !is_locked(&state, "focus"));
    }
}
