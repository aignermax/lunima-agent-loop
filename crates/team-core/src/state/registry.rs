//! `discovered-repos.json`: `{"o/r": {"first_seen": "…", "last_seen": "…"}}`, local times
//! as `STAMP_FORMAT`. The agent records repos it was asked to work on; a repo counts as
//! active for `expiry_days` after it was last seen.

use chrono::{Duration, NaiveDateTime};
use serde_json::{Map, Value};
use std::path::Path;

pub const DISCOVERED_REPOS_FILE: &str = "discovered-repos.json";
pub const STAMP_FORMAT: &str = "%Y-%m-%d %H:%M:%S";

/// The registry as stored (empty when missing or unreadable).
pub fn read_registry(state_dir: &Path) -> Map<String, Value> {
    std::fs::read_to_string(state_dir.join(DISCOVERED_REPOS_FILE)).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok()).and_then(|v| v.as_object().cloned()).unwrap_or_default()
}

/// Repos seen within `expiry_days` before `now` (local), sorted.
pub fn read_discovered_repos(state_dir: &Path, expiry_days: i64, now: NaiveDateTime) -> Vec<String> {
    let cutoff = now - Duration::days(expiry_days);
    let mut repos: Vec<String> = read_registry(state_dir)
        .into_iter()
        .filter(|(_, v)| v.get("last_seen").and_then(Value::as_str).and_then(|s| NaiveDateTime::parse_from_str(s, STAMP_FORMAT).ok()).is_some_and(|t| t >= cutoff))
        .map(|(k, _)| k)
        .collect();
    repos.sort();
    repos
}
