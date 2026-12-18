//! `status-<role>.json` (each role's heartbeat) and `agent.pid` (the running daemon).

use super::{lenient, parse_time, write_atomic};
use chrono::{DateTime, Local};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// Held by the running daemon (OS file lock); the update helper takes it while installing.
pub const AGENT_LOCK_FILE: &str = "agent.lock";
/// The daemon's pid, written after it took the lock: probing the lock itself would briefly
/// hold it and make a just-starting daemon exit.
pub const AGENT_PID_FILE: &str = "agent.pid";

pub fn status_file(role: &str) -> String {
    format!("status-{role}.json")
}

/// The file as written: `{role, pid, state, detail, since, updated}`, times RFC 3339.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct StatusFile {
    #[serde(default, deserialize_with = "lenient")]
    role: String,
    #[serde(default, deserialize_with = "lenient")]
    pid: u32,
    /// idle | working | paused
    #[serde(default, deserialize_with = "lenient")]
    state: String,
    #[serde(default, deserialize_with = "lenient")]
    detail: Map<String, Value>,
    #[serde(default, deserialize_with = "lenient")]
    since: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    updated: Option<String>,
}

/// What a role last reported, as the Control Center reads it.
#[derive(Debug, Clone, Default)]
pub struct RoleStatus {
    /// idle | working | paused
    pub state: String,
    pub detail: Map<String, Value>,
    pub since: Option<DateTime<Local>>,
    pub updated: Option<DateTime<Local>>,
}

impl RoleStatus {
    /// `detail.reason` of a paused role (usage limit, switched off, control.json).
    pub fn reason(&self) -> Option<&str> {
        self.detail.get("reason").and_then(Value::as_str)
    }
}

/// Every `status-<role>.json` (role → status); unreadable files are skipped.
pub fn read_role_statuses(state_dir: &Path) -> BTreeMap<String, RoleStatus> {
    let Ok(entries) = std::fs::read_dir(state_dir) else { return BTreeMap::new() };
    entries
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let role = name.strip_prefix("status-")?.strip_suffix(".json")?.to_string();
            let file: StatusFile = serde_json::from_str(&std::fs::read_to_string(e.path()).ok()?).ok()?;
            let time = |t: &Option<String>| t.as_deref().and_then(parse_time);
            Some((role, RoleStatus { since: time(&file.since), updated: time(&file.updated), state: file.state, detail: file.detail }))
        })
        .collect()
}

/// Heartbeat writer for one role (`status-<role>.json`), written atomically.
pub struct Heartbeat {
    path: PathBuf,
    role: String,
    last: Mutex<Option<(String, String, String)>>, // (state, detail json, since)
}

impl Heartbeat {
    pub fn new(state_dir: &Path, role: &str) -> Self {
        Self { path: state_dir.join(status_file(role)), role: role.to_string(), last: Mutex::new(None) }
    }

    /// Reports a state; `since` only changes when state or detail change.
    pub fn report(&self, state: &str, detail: Map<String, Value>) {
        let now = Local::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, false);
        let detail_json = Value::Object(detail.clone()).to_string();
        let mut last = self.last.lock().unwrap_or_else(|p| p.into_inner());
        let since = match last.as_ref() {
            Some((s, d, since)) if s == state && *d == detail_json => since.clone(),
            _ => now.clone(),
        };
        *last = Some((state.to_string(), detail_json, since.clone()));
        drop(last);
        let file = StatusFile { role: self.role.clone(), pid: std::process::id(), state: state.to_string(), detail, since: Some(since), updated: Some(now) };
        let _ = write_atomic(&self.path, serde_json::to_string(&file).unwrap_or_default().as_bytes());
    }

    /// Re-writes the current state with a fresh `updated` (long work stays visibly alive).
    pub fn touch(&self) {
        let current = self.last.lock().unwrap_or_else(|p| p.into_inner()).clone();
        if let Some((state, detail, _)) = current {
            let detail = serde_json::from_str::<Map<String, Value>>(&detail).unwrap_or_default();
            self.report(&state, detail);
        }
    }

    pub fn idle(&self) {
        self.report("idle", Map::new());
    }
}

pub fn write_agent_pid(state_dir: &Path, pid: u32) -> std::io::Result<()> {
    std::fs::write(state_dir.join(AGENT_PID_FILE), pid.to_string())
}

/// The pid the daemon wrote (it may have ended since: check the process before trusting it).
pub fn read_agent_pid(state_dir: &Path) -> Option<u32> {
    std::fs::read_to_string(state_dir.join(AGENT_PID_FILE)).ok()?.trim().parse().ok()
}

