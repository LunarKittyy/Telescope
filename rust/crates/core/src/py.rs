//! What Python's int(), float(), bool() and isinstance(v, int) make of a JSON value, for settings and phone states read the
//! way the Python plugins read them.

use serde_json::Value;

/// isinstance(v, int) and not isinstance(v, bool): a whole number written as one.
pub fn whole(v: &Value) -> Option<i64> {
    match v {
        Value::Number(n) if n.is_i64() => n.as_i64(),
        Value::Number(n) if n.is_u64() => Some(i64::MAX),
        _ => None,
    }
}

/// bool(v): false for null, false, 0, "", [], {} and a value that's missing.
pub fn truthy<'a>(v: impl Into<Option<&'a Value>>) -> bool {
    match v.into().unwrap_or(&Value::Null) {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

/// The text int() and float() read: surrounding whitespace dropped, and lone underscores allowed between digits.
fn number_text(s: &str) -> Option<String> {
    let t = s.trim();
    let b = t.as_bytes();
    let digit = |i: usize| b.get(i).is_some_and(u8::is_ascii_digit);
    (0..b.len()).filter(|&i| b[i] == b'_').all(|i| i > 0 && digit(i - 1) && digit(i + 1)).then(|| t.replace('_', ""))
}

/// int(v), or None where Python raises (a list, null, "1.5", a float that isn't finite).
pub fn int<'a>(v: impl Into<Option<&'a Value>>) -> Option<i64> {
    match v.into()? {
        Value::Bool(b) => Some(*b as i64),
        Value::Number(n) => match n.as_i64() {
            Some(i) => Some(i),
            None => n.as_f64().filter(|f| f.is_finite()).map(|f| f.trunc().clamp(i64::MIN as f64, i64::MAX as f64) as i64),
        },
        Value::String(s) => {
            let t = number_text(s)?;
            let digits = t.strip_prefix(['+', '-']).unwrap_or(&t);
            if digits.is_empty() || !digits.chars().all(|c| c.is_ascii_digit()) {
                return None;
            }
            Some(t.parse::<i64>().unwrap_or(if t.starts_with('-') { i64::MIN } else { i64::MAX }))
        }
        _ => None,
    }
}

/// float(v), or None where Python raises.
pub fn float<'a>(v: impl Into<Option<&'a Value>>) -> Option<f64> {
    match v.into()? {
        Value::Bool(b) => Some(*b as i64 as f64),
        Value::Number(n) => n.as_f64(),
        Value::String(s) => {
            let t = number_text(s)?.to_ascii_lowercase();
            let bare = t.strip_prefix(['+', '-']).unwrap_or(&t);
            let digits = || !bare.is_empty() && bare.chars().all(|c| c.is_ascii_digit() || matches!(c, '.' | 'e' | '+' | '-'));
            if matches!(bare, "inf" | "infinity" | "nan") || digits() { t.parse().ok() } else { None }
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn conversions_follow_python() {
        assert_eq!(int(&json!("  30 ")), Some(30));
        assert_eq!(int(&json!("1_000")), Some(1000));
        assert_eq!(int(&json!("1.5")), None);
        assert_eq!(int(&json!(30.9)), Some(30));
        assert_eq!(int(&json!(true)), Some(1));
        assert_eq!(int(&json!(null)), None);
        assert_eq!(whole(&json!(true)), None);
        assert_eq!(whole(&json!(12.0)), None);
        assert!(!truthy(&json!(0)) && truthy(&json!("x")) && !truthy(None));
    }

    #[test]
    fn floats_are_read_as_python_reads_them() {
        assert_eq!(float(&json!(3)), Some(3.0));
        assert_eq!(float(&json!(true)), Some(1.0));
        assert_eq!(float(&json!(" 1.5 ")), Some(1.5));
        assert_eq!(float(&json!("hot")), None);
        // underscores only between digits, as float() takes them
        assert_eq!((float(&json!("1_0")), float(&json!("1.5_5")), float(&json!("1e1_0"))), (Some(10.0), Some(1.55), Some(1e10)));
        for bad in ["1__0", "_1", "1_", "1_.5", "1._5", "1_e5", "1e_5", "1e5_"] {
            assert_eq!(float(&json!(bad)), None, "{bad}");
        }
        assert_eq!(float(&json!(null)), None);
        assert_eq!(float(&json!([1])), None);
        assert!(float(&json!("nan")).unwrap().is_nan());
        assert_eq!(float(&json!("inf")), Some(f64::INFINITY));
    }
}
