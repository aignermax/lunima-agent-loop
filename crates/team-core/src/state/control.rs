//! `control.json`: `{"paused": {"<role>": {"until": iso|null, "reason": str}}}`. The Control
//! Center pauses and resumes roles, the agent reads it before every cycle.

use super::{parse_time, write_atomic};
use chrono::{DateTime, Local};
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::path::Path;

pub const CONTROL_FILE: &str = "control.json";

fn read_control(state_dir: &Path) -> Map<String, Value> {
    std::fs::read_to_string(state_dir.join(CONTROL_FILE)).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

/// Roles paused right now (role → reason). Never fails: a malformed file means "nothing
/// paused" (the Control Center may be writing it this very moment); an unreadable `until`
/// means paused without end, an elapsed one not paused.
pub fn read_pauses(state_dir: &Path, now: DateTime<Local>) -> BTreeMap<String, String> {
    let doc = read_control(state_dir);
    let Some(paused) = doc.get("paused").and_then(Value::as_object) else { return BTreeMap::new() };
    paused
        .iter()
        .filter_map(|(role, entry)| {
            let entry = entry.as_object()?;
            let until = entry.get("until").and_then(Value::as_str).filter(|u| !u.is_empty()).and_then(parse_time);
            if until.is_some_and(|end| end <= now) {
                return None;
            }
            let reason = entry.get("reason").and_then(Value::as_str).filter(|r| !r.is_empty()).unwrap_or("pausiert");
            Some((role.clone(), reason.to_string()))
        })
        .collect()
}

/// The pause reason when `role` is paused right now.
pub fn pause_reason(state_dir: &Path, role: &str, now: DateTime<Local>) -> Option<String> {
    read_pauses(state_dir, now).remove(role)
}

/// Pauses (`Some(reason)`, without end) or resumes (`None`) one role; other keys are kept.
pub fn set_pause(state_dir: &Path, role: &str, reason: Option<&str>) -> Result<(), String> {
    let mut doc = read_control(state_dir);
    let paused = doc.entry("paused").or_insert_with(|| Value::Object(Map::new()));
    let Some(map) = paused.as_object_mut() else {
        return Err("control.json: 'paused' ist kein Objekt".into());
    };
    match reason {
        Some(r) => {
            map.insert(role.to_string(), serde_json::json!({ "until": null, "reason": r }));
        }
        None => {
            map.remove(role);
        }
    }
    let text = serde_json::to_string_pretty(&doc).map_err(|e| e.to_string())?;
    write_atomic(&state_dir.join(CONTROL_FILE), text.as_bytes()).map_err(|e| e.to_string())
}
