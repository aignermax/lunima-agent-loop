//! The contract between the team agent and the Control Center: every file in the data
//! folder's `state/` that one of them writes and the other reads, with its format and the
//! only functions that read or write it. Both programs use these, so a format change reaches
//! both at once and a mismatch breaks the build, not the running team. A file name or a
//! field written by hand anywhere else is a bug.
//!
//! | file in `state/` | written by | read by | here |
//! |---|---|---|---|
//! | `agent.lock` | agent (OS lock), update helper | — | `AGENT_LOCK_FILE` |
//! | `agent.pid` | agent | Control Center, updater | `write_agent_pid`, `read_agent_pid` |
//! | `status-<role>.json` | agent | Control Center | `Heartbeat` → `RoleStatus`, `read_role_statuses` |
//! | `control.json` | Control Center | agent | `set_pause` → `pause_reason`, `read_pauses` |
//! | `issue-history.jsonl` | agent (coder) | Control Center | `HistoryRecord`, `append_history`, `read_history` |
//! | `discovered-repos.json` | agent | agent, Control Center | `DISCOVERED_REPOS_FILE`, `discovered_repos` |
//! | `update-drain.json` | updater | agent | `DrainRequest`, `request_drain`, `withdraw_drain`, `pending_drain` |
//! | `update-drained.json` | agent | updater | `DrainAck`, `acknowledge_drain`, `drain_acknowledged` |
//! | `po-state.json`, `ux-state.json`, `discovery/…` | agent roles | Control Center | `PoState`, `UxState`, `DiscoveryState`, `LedgerRecord` |
//! | `children.json` | agent | Control Center | `crate::children` |
//! | `limits.json` | agent | Control Center | `crate::usage` |
//!
//! Chat files live in `team/chat/` (`crate::chat`), logs in `logs/`.

use chrono::{DateTime, Local, NaiveDateTime, TimeZone};
use std::path::Path;

mod control;
mod drain;
mod history;
mod registry;
mod roles;
mod status;

pub use control::*;
pub use drain::*;
pub use history::*;
pub use registry::*;
pub use roles::*;
pub use status::*;

/// RFC 3339, or naive local `YYYY-MM-DD[T ]HH:MM:SS[.fff]` (the Control Center writes both).
/// Ambiguous local times (DST fall-back) take the earlier instant, times in the spring-forward
/// gap the hour after.
pub fn parse_time(raw: &str) -> Option<DateTime<Local>> {
    let raw = raw.trim();
    if let Ok(t) = DateTime::parse_from_rfc3339(raw) {
        return Some(t.with_timezone(&Local));
    }
    let trimmed = raw.split('.').next().unwrap_or(raw);
    let naive = ["%Y-%m-%dT%H:%M:%S", "%Y-%m-%d %H:%M:%S"].iter().find_map(|f| NaiveDateTime::parse_from_str(trimmed, f).ok())?;
    Local.from_local_datetime(&naive).earliest().or_else(|| Local.from_local_datetime(&(naive + chrono::Duration::hours(1))).earliest())
}

/// For fields of files the other program (or an older version of it) wrote: a value of
/// the wrong type or `null` reads as the default instead of making the whole file
/// unreadable. Use with `#[serde(default, deserialize_with = "lenient")]`.
pub(crate) fn lenient<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::de::DeserializeOwned + Default,
{
    let value = <serde_json::Value as serde::Deserialize>::deserialize(deserializer)?;
    Ok(T::deserialize(value).unwrap_or_default())
}

/// Helper for `detail` maps: `detail!["issue" => 7, "repo" => "o/r"]`.
#[macro_export]
macro_rules! detail {
    ($($k:expr => $v:expr),* $(,)?) => {{
        let mut m = serde_json::Map::new();
        $( m.insert($k.to_string(), serde_json::json!($v)); )*
        m
    }};
}

pub fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path)
}

#[cfg(test)]
#[path = "state_tests.rs"]
mod tests;
