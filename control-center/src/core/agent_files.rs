//! The team agent's state folder as the UI sees it: role heartbeats, per-role pauses,
//! coder history and discovered repos (all re-exported from the shared contract in
//! `team_core::state`), plus recent problems in agent.log.

use chrono::{DateTime, Duration, Local, NaiveDateTime, TimeZone};
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

const LOG_TAIL_BYTES: u64 = 768 * 1024;

/// The agent's files themselves are read through `team_core::state`, the shared contract.
pub use team_core::state::{read_discovered_repos as read_discovered, read_history, read_pauses, read_role_statuses as read_heartbeats, set_pause, HistoryRecord as HistoryEntry, RoleStatus as Heartbeat};

/// Problems found at the end of agent.log (all roles log there).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LogFindings {
    /// Last "not logged in" / authentication error of Claude.
    pub not_logged_in: Option<DateTime<Local>>,
    /// Claude sessions that crashed or hung.
    pub claude_failures: Vec<DateTime<Local>>,
    /// Panics caught by the daemon.
    pub panics: Vec<DateTime<Local>>,
    /// Newest `[ERROR]` line: (time, message without timestamp).
    pub last_error: Option<(DateTime<Local>, String)>,
    pub log_bytes: u64,
}

impl LogFindings {
    pub fn count_since(times: &[DateTime<Local>], now: DateTime<Local>, hours: i64) -> usize {
        times.iter().filter(|t| now - **t < Duration::hours(hours)).count()
    }
}

fn tail_text(path: &Path, bytes: u64) -> (String, u64) {
    let Ok(mut f) = std::fs::File::open(path) else {
        return (String::new(), 0);
    };
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    let _ = f.seek(SeekFrom::Start(len.saturating_sub(bytes)));
    let mut buf = Vec::new();
    let _ = f.read_to_end(&mut buf);
    (String::from_utf8_lossy(&buf).into_owned(), len)
}

/// agent.log lines start with local "YYYY-MM-DD HH:MM:SS".
fn line_time(line: &str) -> Option<DateTime<Local>> {
    let naive = NaiveDateTime::parse_from_str(line.get(..19)?, "%Y-%m-%d %H:%M:%S").ok()?;
    Local.from_local_datetime(&naive).earliest()
}

/// Scans the end of agent.log (and agent.log.1 right after a rotation) for the failure
/// patterns that need a human: Claude logged out, crashing sessions, panics.
pub fn scan_log(logs: &Path) -> LogFindings {
    let (current, len) = tail_text(&logs.join("agent.log"), LOG_TAIL_BYTES);
    let text = if len < LOG_TAIL_BYTES {
        let (previous, _) = tail_text(&logs.join("agent.log.1"), LOG_TAIL_BYTES - len);
        previous + &current
    } else {
        current
    };
    let mut f = LogFindings { log_bytes: len, ..Default::default() };
    for line in text.lines() {
        let Some(t) = line_time(line) else { continue };
        let lower = line.to_lowercase();
        if lower.contains("not logged in") || lower.contains("authentication_failed") || lower.contains("please run /login") {
            f.not_logged_in = Some(t);
        }
        if line.contains("Codex beendet ohne Ergebnis") || line.contains("Codex hing") || line.contains("Codex konnte nicht gestartet") || line.contains("Claude beendet ohne Ergebnis") || line.contains("Claude hing") || line.contains("Claude konnte nicht gestartet") {
            f.claude_failures.push(t);
        }
        if line.contains("(panic)") {
            f.panics.push(t);
        }
        if line.contains("[ERROR]") {
            f.last_error = Some((t, line.get(20..).unwrap_or("").to_string()));
        }
    }
    f
}

#[cfg(test)]
#[path = "agent_files_tests.rs"]
mod tests;
