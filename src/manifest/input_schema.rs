//! Local check of a room rule's `inputSchema`, mirror of the engine's
//! `zarpa_realtime::authority::input::InputSchema::parse`, so a deploy
//! fails before any write instead of on the engine's answer. Messages are
//! fixed texts (nothing from the file is echoed).
use serde_json::{Map, Value};

/// Input kinds per rule.
pub const MAX_KINDS: usize = 32;
/// Fields per input kind.
pub const MAX_FIELDS: usize = 16;
/// Longest kind or field name.
pub const MAX_NAME_LEN: usize = 32;
/// Longest string `maxLen`.
pub const MAX_STRING_LEN: u64 = 4096;
/// Values of one `enum`.
pub const MAX_ENUM: usize = 64;
/// Longest cooldown (one hour).
pub const MAX_COOLDOWN_MS: u64 = 3_600_000;
/// Largest `inputSchema`, serialized.
pub const MAX_BYTES: usize = 16 * 1024;

type Check = Result<(), &'static str>;

fn name_ok(s: &str) -> bool {
    !s.is_empty() && s.len() <= MAX_NAME_LEN && s != "t"
}

fn only_keys(o: &Map<String, Value>, allowed: &[&str]) -> Check {
    if o.keys().all(|k| allowed.contains(&k.as_str())) { Ok(()) } else { Err("unknown key in inputSchema") }
}

fn numbers(o: &Map<String, Value>, int: bool) -> Check {
    for k in ["min", "max"] {
        match o.get(k) {
            None => {}
            Some(v) if int && v.as_i64().is_none() => return Err("min and max of an int field must be integers"),
            Some(v) if v.as_f64().is_none() => return Err("min and max must be numbers"),
            Some(_) => {}
        }
    }
    Ok(())
}

/// One field; returns whether it is a required number (usable by `move`).
fn field(v: &Value) -> Result<bool, &'static str> {
    let o = v.as_object().ok_or("an input field must be an object")?;
    let optional = match o.get("optional") {
        None => false,
        Some(Value::Bool(b)) => *b,
        Some(_) => return Err("optional must be a boolean"),
    };
    match o.get("type").and_then(Value::as_str) {
        Some(t @ ("number" | "int")) => {
            only_keys(o, &["type", "optional", "min", "max"])?;
            numbers(o, t == "int")?;
            Ok(!optional)
        }
        Some("string") => {
            only_keys(o, &["type", "optional", "maxLen", "enum"])?;
            if let Some(v) = o.get("maxLen")
                && v.as_u64().is_none_or(|n| !(1..=MAX_STRING_LEN).contains(&n))
            {
                return Err("maxLen must be 1-4096");
            }
            match o.get("enum") {
                None => {}
                Some(Value::Array(items)) if !items.is_empty() && items.len() <= MAX_ENUM => {
                    if !items.iter().all(Value::is_string) {
                        return Err("enum values must be strings");
                    }
                }
                Some(_) => return Err("enum must list 1-64 strings"),
            }
            Ok(false)
        }
        Some("bool") => {
            only_keys(o, &["type", "optional"])?;
            Ok(false)
        }
        _ => Err("a field type must be number, int, string or bool"),
    }
}

fn kind(v: &Value) -> Check {
    let o = v.as_object().ok_or("an input kind must be an object")?;
    only_keys(o, &["fields", "cooldownMs", "move"])?;
    let empty = Map::new();
    let fields = match o.get("fields") {
        None => &empty,
        Some(Value::Object(f)) => f,
        Some(_) => return Err("fields must be an object"),
    };
    if fields.len() > MAX_FIELDS {
        return Err("at most 16 fields per input kind");
    }
    let mut movable = Vec::new();
    for (name, spec) in fields {
        if !name_ok(name) {
            return Err("field names are 1-32 characters and not \"t\"");
        }
        if field(spec)? {
            movable.push(name.as_str());
        }
    }
    if let Some(v) = o.get("cooldownMs")
        && v.as_u64().is_none_or(|ms| ms > MAX_COOLDOWN_MS)
    {
        return Err("cooldownMs must be 0-3600000");
    }
    match o.get("move") {
        None => Ok(()),
        Some(Value::Object(m)) => {
            only_keys(m, &["x", "y", "maxSpeed"])?;
            for axis in ["x", "y"] {
                let name = m.get(axis).and_then(Value::as_str).ok_or("move needs x and y fields")?;
                if !movable.contains(&name) {
                    return Err("move x and y must name required number fields");
                }
            }
            match m.get("maxSpeed").and_then(Value::as_f64) {
                Some(s) if s.is_finite() && s > 0.0 => Ok(()),
                _ => Err("move maxSpeed must be above 0"),
            }
        }
        Some(_) => Err("move must be an object"),
    }
}

/// Why `v` is not a valid `inputSchema` (`{ kind: { fields, cooldownMs?,
/// move? } }`), or `None`.
pub fn problem(v: &Value) -> Option<&'static str> {
    let check = || -> Check {
        let o = v.as_object().ok_or("inputSchema must be an object")?;
        if serde_json::to_vec(v).map_or(usize::MAX, |b| b.len()) > MAX_BYTES {
            return Err("inputSchema must be at most 16 KiB");
        }
        if o.len() > MAX_KINDS {
            return Err("at most 32 input kinds");
        }
        for (name, k) in o {
            if name.is_empty() || name.len() > MAX_NAME_LEN {
                return Err("input kind names are 1-32 characters");
            }
            kind(k)?;
        }
        Ok(())
    };
    check().err()
}
