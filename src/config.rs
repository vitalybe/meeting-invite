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

pub fn set_room_list(name: &str) {
    let mut v = load();
    if !v.is_object() { v = serde_json::json!({}); }
    v["room_list"] = name.into();
    let p = path();
    let _ = std::fs::create_dir_all(p.parent().unwrap());
    let _ = std::fs::write(p, v.to_string());
}
