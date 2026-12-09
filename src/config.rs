// Remembered choices, in ~/.config/meeting-invite/config.json (best effort: failures are ignored).
use serde_json::Value;
use std::path::PathBuf;

fn path() -> PathBuf {
    PathBuf::from(std::env::var("HOME").unwrap_or_default()).join(".config/meeting-invite/config.json")
}

fn load() -> Value {
    std::fs::read_to_string(path()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or(Value::Null)
}

/// Name of the room list used for room booking.
pub fn room_list() -> Option<String> {
    load()["room_list"].as_str().map(String::from)
}

/// Preferred floor (None = any).
pub fn floor() -> Option<i64> {
    load()["floor"].as_i64()
}

pub fn set_room_list(name: &str) { set("room_list", name.into()) }

pub fn set_floor(f: Option<i64>) { set("floor", f.map_or(Value::Null, Value::from)) }

fn set(key: &str, val: Value) {
    let mut v = load();
    if !v.is_object() { v = serde_json::json!({}); }
    v[key] = val;
    let p = path();
    let _ = std::fs::create_dir_all(p.parent().unwrap());
    let _ = std::fs::write(p, v.to_string());
}
