//! Setting a property only when its value really changes. Slint never repaints for a property set to what it already
//! holds, except for lists, which it can only compare by identity: a list set again every second repaints the window every
//! second whether or not a row changed. Everything the shell sets on a timer or in a loop goes through here.

use slint::{ComponentHandle, Model, VecModel};
use slint_interpreter::{ComponentInstance, Value};
use std::cell::RefCell;
use std::time::Duration;

thread_local! {
    /// The plugin whose control was used last and the value it was given, until that plugin states another one.
    static ASKED: RefCell<Option<(String, Value)>> = const { RefCell::new(None) };
    /// Runs out once no control has been used for a moment, and the windows where one was.
    static QUIET: (slint::Timer, RefCell<Vec<slint::Weak<ComponentInstance>>>) = (slint::Timer::default(), RefCell::default());
}

/// Longer than a held key takes to repeat, so a value smaller than what the card rounds to can add up.
const QUIET_AFTER: Duration = Duration::from_millis(700);

/// Whether two values hold the same thing, looking inside lists and structs.
pub fn equal(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Model(x), Value::Model(y)) => {
            x.row_count() == y.row_count() && (0..x.row_count()).all(|i| match (x.row_data(i), y.row_data(i)) {
                (Some(p), Some(q)) => equal(&p, &q),
                (None, None) => true,
                _ => false,
            })
        }
        (Value::Struct(x), Value::Struct(y)) => {
            let (mut xs, mut ys) = (x.iter().collect::<Vec<_>>(), y.iter().collect::<Vec<_>>());
            xs.sort_by(|p, q| p.0.cmp(q.0));
            ys.sort_by(|p, q| p.0.cmp(q.0));
            xs.len() == ys.len() && xs.iter().zip(&ys).all(|(p, q)| p.0 == q.0 && equal(p.1, q.1))
        }
        _ => a == b,
    }
}

/// `set_property`, skipped when the property already holds `value`. Returns whether the value was set (or failed to).
pub fn set(ui: &ComponentInstance, name: &str, value: Value) -> Result<bool, slint_interpreter::SetPropertyError> {
    if ui.get_property(name).is_ok_and(|now| equal(&now, &value)) {
        return Ok(false);
    }
    ui.set_property(name, value).map(|()| true)
}

/// What names a row of a list: its `key`, its `id`, a phone's `serial`, or the row itself where it is a text.
fn key_of(row: &Value) -> Option<Value> {
    match row {
        Value::Struct(row) => ["key", "id", "serial"].iter().find_map(|name| row.get_field(name)).cloned(),
        Value::String(_) => Some(row.clone()),
        _ => None,
    }
}

/// Brings a list whose rows have a name (`key_of`) up to date row by row, so the ones that stay keep the focus, an open tip, a move under way and the
/// pointer (steady.rs). False when it has no such rows, two of the same name, or they changed places.
pub fn keyed_rows(ui: &ComponentInstance, name: &str, value: &Value) -> bool {
    let (Ok(Value::Model(now)), Value::Model(next)) = (ui.get_property(name), value) else { return false };
    // A list of texts often has others that go with it row by row, set a moment apart: only worth it under the pointer
    if matches!(next.row_data(0), Some(Value::String(_))) && !crate::steady::of(ui).in_a_list() {
        return false;
    }
    now.as_any().downcast_ref::<VecModel<Value>>().is_some_and(|now| keyed(now, next))
}

/// `keyed_rows` for a list the shell holds itself.
pub fn keyed(now: &VecModel<Value>, next: &slint::ModelRc<Value>) -> bool {
    let keys = |rows: &mut dyn Iterator<Item = Value>| rows.map(|r| key_of(&r)).collect::<Option<Vec<_>>>();
    let (Some(had), Some(has)) = (keys(&mut now.iter()), keys(&mut next.iter())) else { return false };
    let stay = |a: &[Value], b: &[Value]| a.iter().filter(|k| b.contains(k)).cloned().collect::<Vec<_>>();
    let twice = |rows: &[Value]| rows.iter().enumerate().any(|(i, k)| rows[..i].contains(k));
    if had.is_empty() || twice(&had) || twice(&has) || stay(&had, &has) != stay(&has, &had) {
        return false;
    }
    (0..had.len()).rev().filter(|i| !has.contains(&had[*i])).for_each(|i| { now.remove(i); });
    for (i, row) in next.iter().enumerate() {
        match now.row_data(i) {
            Some(old) if key_of(&old).as_ref() == Some(&has[i]) => if !equal(&old, &row) { now.set_row_data(i, row) },
            _ => now.insert(i, row),
        }
    }
    true
}

/// The rows of a list by their ids, None when it isn't one of rows with ids.
fn ids(list: &Value) -> Option<Vec<Value>> {
    let Value::Model(rows) = list else { return None };
    rows.iter().map(|row| match row { Value::Struct(row) => row.get_field("id").cloned(), _ => None }).collect()
}

/// Changes a list that still has the same rows by their ids in place, so the row with the focus, an open menu or a bubble stays. False when it isn't one.
pub fn rows_in_place(ui: &ComponentInstance, name: &str, value: &Value) -> bool {
    let (Ok(had), Value::Model(next)) = (ui.get_property(name), value) else { return false };
    let Value::Model(now) = &had else { return false };
    if now.row_count() == 0 || ids(&had).is_none() || ids(&had) != ids(value) {
        return false;
    }
    let changed: Vec<_> = next.iter().enumerate().filter(|(i, row)| now.row_data(*i).is_none_or(|old| !equal(&old, row))).collect();
    changed.into_iter().for_each(|(i, row)| now.set_row_data(i, row));
    true
}

/// A control of `plugin` was used: it shows what was picked until the plugin says what it holds.
pub fn asked(ui: &ComponentInstance, plugin: &str, args: &[Value]) {
    let picked = args.first().filter(|v| matches!(v, Value::Bool(_) | Value::Number(_)));
    ASKED.with(|a| *a.borrow_mut() = picked.map(|v| (plugin.to_string(), v.clone())));
    QUIET.with(|(timer, windows)| {
        let mut windows = windows.borrow_mut();
        if !windows.iter().any(|w| w.upgrade().is_some_and(|w| std::ptr::eq(w.window(), ui.window()))) {
            windows.push(ui.as_weak());
        }
        timer.start(slint::TimerMode::Repeated, QUIET_AFTER, quiet);
    });
}

/// The controls look again, once the pointer has let go of the one it holds.
fn quiet() {
    QUIET.with(|(timer, windows)| {
        let open: Vec<_> = windows.borrow().iter().filter_map(slint::Weak::upgrade).collect();
        if open.iter().any(|ui| crate::steady::of(ui).is_pressed()) {
            return;
        }
        timer.stop();
        windows.take();
        open.iter().for_each(|ui| ["count", "quiet"].iter().for_each(|which| look_again(ui, which)));
    });
}

/// The controls of a window show what their card holds, whatever was picked.
fn look_again(ui: &ComponentInstance, which: &str) {
    count_up(ui, "Answers", which);
}

/// One more on a global's counter, which its controls watch.
pub(crate) fn count_up(ui: &ComponentInstance, global: &str, which: &str) {
    if let Ok(Value::Number(count)) = ui.get_global_property(global, which) {
        let _ = ui.set_global_property(global, which, Value::Number(count + 1.0));
    }
}

/// A plugin that keeps what it had says the same value again, which changes nothing in Slint: the controls are told to look.
fn answered(ui: &ComponentInstance, plugin: &str, value: &Value) {
    let other = |asked: &Value| asked != value && std::mem::discriminant(asked) == std::mem::discriminant(value);
    if ASKED.with(|a| a.borrow_mut().take_if(|(p, asked)| p == plugin && other(asked))).is_some() {
        look_again(ui, "count");
    }
}

/// A property a plugin set on something of its own. A name that isn't there is a mistake in the plugin: tests and builds from source stop at it.
pub fn set_for(ui: &ComponentInstance, name: &str, value: Value, plugin: &str, id: &str) {
    answered(ui, plugin, &value);
    if keyed_rows(ui, name, &value) {
        return;
    }
    if let Err(e) = set(ui, name, value) {
        log::error!("{plugin} set {name} on its {id}: {e:?}");
        debug_assert!(false, "{plugin} set {name} on its {id}: {e:?}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use slint::ModelRc;
    use slint_interpreter::Struct;

    fn list(rows: &[&str]) -> Value {
        let rows = rows.iter().map(|r| Value::Struct(Struct::from_iter([("text".to_string(), Value::String((*r).into()))]))).collect::<Vec<_>>();
        Value::Model(ModelRc::new(VecModel::from(rows)))
    }

    #[test]
    fn two_lists_with_the_same_rows_are_equal() {
        assert!(equal(&list(&["a", "b"]), &list(&["a", "b"])));
        assert!(equal(&list(&[]), &list(&[])));
    }

    #[test]
    fn a_different_row_or_length_is_not() {
        assert!(!equal(&list(&["a", "b"]), &list(&["a", "c"])));
        assert!(!equal(&list(&["a"]), &list(&["a", "b"])));
    }

    #[test]
    fn rows_with_a_key_come_and_go_without_replacing_the_held() {
        crate::offscreen::install();
        let source = "export struct Row { key: string, text: string } export component T inherits Window { in property <[Row]> rows; }";
        let made = crate::compile::spin_on(slint_interpreter::Compiler::default().build_from_source(source.into(), "t.slint".into()));
        let ui = made.component("T").expect("it compiles").create().unwrap();
        let rows = |rows: &[(&str, &str)]| Value::Model(ModelRc::new(VecModel::from(rows.iter().map(|(key, says)| Value::Struct(Struct::from_iter([
            ("key".to_string(), Value::String((*key).into())), ("text".to_string(), Value::String((*says).into()))]))).collect::<Vec<_>>())));
        let held = || match ui.get_property("rows") { Ok(Value::Model(list)) => list, other => panic!("{other:?}") };
        assert!(!keyed_rows(&ui, "rows", &rows(&[("a", "1")])), "an empty list is set whole");
        set(&ui, "rows", rows(&[("a", "1"), ("b", "2"), ("c", "3")])).unwrap();
        let before = held();
        let next = rows(&[("new", "0"), ("a", "1"), ("c", "changed"), ("d", "4")]);
        assert!(keyed_rows(&ui, "rows", &next));
        assert!(held() == before && equal(&Value::Model(held()), &next), "the same list with other rows");
        assert!(!keyed_rows(&ui, "rows", &rows(&[("c", "changed"), ("a", "1")])), "changed places");
        assert!(!keyed_rows(&ui, "rows", &list(&["x"])), "no keys");
    }
}
