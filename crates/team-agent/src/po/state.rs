//! `state/po-state.json` — what the Product Owner did last (the Control Center shows it):
//!
//! ```json
//! {"day": "2026-10-14", "runs_today": 1, "last_start": "…", "last_end": "…",
//!  "last_result": "ok", "last_note": "…", "next_due": "…"}
//! ```
//! `last_result`: `ok` | `error` | `timeout` | `usage-limit` | `skipped`.

use chrono::{DateTime, Local};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use team_core::state::write_atomic;

pub const FILE: &str = "po-state.json";

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PoState {
    pub day: String,
    pub runs_today: u32,
    pub last_start: Option<String>,
    pub last_end: Option<String>,
    pub last_result: String,
    pub last_note: String,
    pub next_due: Option<String>,
    /// backlog fingerprint (`change::fingerprint`) right after the last full pass that ended ok
    pub fingerprint: Option<String>,
    /// when that pass ended
    pub fingerprint_at: Option<String>,
    /// merge-only passes today (`merge_passes_per_day`)
    pub merge_runs_today: u32,
    /// PR heads a merge pass already checked, as `number@sha|unix seconds`, newest last
    pub merge_checked: Vec<String>,
}

/// How many checked PR heads the state keeps.
const MERGE_CHECKED_KEEP: usize = 200;
/// A checked head that is still open gets another merge check after this long: CI may have
/// been running, or the pass merged nothing for a reason that went away.
pub const MERGE_RECHECK_SECS: i64 = 90 * 60;

pub fn path(state_dir: &Path) -> PathBuf {
    state_dir.join(FILE)
}

fn stamp(t: DateTime<Local>) -> String {
    t.to_rfc3339_opts(chrono::SecondsFormat::Secs, false)
}

impl PoState {
    /// Missing or unreadable file → empty state.
    pub fn load(state_dir: &Path) -> Self {
        std::fs::read_to_string(path(state_dir)).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
    }

    pub fn save(&self, state_dir: &Path) {
        let text = serde_json::to_string_pretty(self).unwrap_or_default();
        if let Err(e) = write_atomic(&path(state_dir), text.as_bytes()) {
            crate::log::warn(&format!("PO-Status nicht gespeichert: {e}"));
        }
    }

    /// Starts a new day's counter when the date changed.
    pub fn roll_day(&mut self, now: DateTime<Local>) {
        let today = now.format("%Y-%m-%d").to_string();
        if self.day != today {
            self.day = today;
            self.runs_today = 0;
            self.merge_runs_today = 0;
        }
    }

    pub fn last_start_time(&self) -> Option<DateTime<Local>> {
        self.last_start.as_deref().and_then(team_core::state::parse_time)
    }

    pub fn started(&mut self, now: DateTime<Local>) {
        self.roll_day(now);
        self.runs_today += 1;
        self.last_start = Some(stamp(now));
        self.last_end = None;
        self.last_result = "running".into();
        self.last_note.clear();
    }

    pub fn finished(&mut self, now: DateTime<Local>, result: &str, note: &str, next_due: Option<DateTime<Local>>) {
        self.last_end = Some(stamp(now));
        self.result(result, note, next_due);
    }

    /// The backlog after a full pass that ended ok: the next full pass is skipped while it
    /// stays the same (see `unchanged`).
    pub fn remember_backlog(&mut self, fingerprint: String, now: DateTime<Local>) {
        self.fingerprint = Some(fingerprint);
        self.fingerprint_at = Some(stamp(now));
    }

    /// `true` while the backlog equals the one after the last ok pass and that pass is less
    /// than `hours` old (0 = never).
    pub fn unchanged(&self, fingerprint: &str, now: DateTime<Local>, hours: u64) -> bool {
        let Some(at) = self.fingerprint_at.as_deref().and_then(team_core::state::parse_time) else { return false };
        hours > 0 && self.fingerprint.as_deref() == Some(fingerprint) && now - at < chrono::Duration::hours(hours as i64)
    }

    /// Marks PR heads as checked at `now` (Unix seconds).
    pub fn merge_checked(&mut self, keys: impl IntoIterator<Item = String>, now: i64) {
        for key in keys {
            self.merge_checked.retain(|e| e.split('|').next() != Some(key.as_str()));
            self.merge_checked.push(format!("{key}|{now}"));
        }
        let excess = self.merge_checked.len().saturating_sub(MERGE_CHECKED_KEEP);
        self.merge_checked.drain(..excess);
    }

    /// Heads checked within the last [`MERGE_RECHECK_SECS`]; older entries (and entries of
    /// older versions without a time) count as unchecked.
    pub fn recently_checked(&self, now: i64) -> Vec<String> {
        self.merge_checked.iter().filter_map(|e| {
            let (key, at) = e.split_once('|')?;
            (now - at.parse::<i64>().ok()? < MERGE_RECHECK_SECS).then(|| key.to_string())
        }).collect()
    }

    /// Gives keys back after a merge check that did not get to look at them.
    pub fn uncheck(&mut self, keys: &[String]) {
        self.merge_checked.retain(|e| !keys.iter().any(|k| e.split('|').next() == Some(k.as_str())));
    }

    /// Records an outcome without a pass (skipped, waiting for another machine …).
    pub fn result(&mut self, result: &str, note: &str, next_due: Option<DateTime<Local>>) {
        self.last_result = result.into();
        self.last_note = note.chars().take(500).collect();
        self.next_due = next_due.map(stamp);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn roundtrip_and_day_rollover() {
        let t = tempfile::tempdir().unwrap();
        assert_eq!(PoState::load(t.path()), PoState::default());
        let mon = Local.with_ymd_and_hms(2026, 10, 12, 9, 0, 0).unwrap();
        let mut s = PoState::default();
        s.started(mon);
        s.started(mon);
        assert_eq!((s.day.as_str(), s.runs_today), ("2026-10-12", 2));
        s.finished(mon, "ok", "fine", Some(mon + chrono::Duration::hours(4)));
        s.save(t.path());
        let back = PoState::load(t.path());
        assert_eq!(back, s);
        assert_eq!(back.last_start_time(), Some(mon));
        let json: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(path(t.path())).unwrap()).unwrap();
        for key in ["day", "runs_today", "last_start", "last_end", "last_result", "last_note", "next_due"] {
            assert!(json.get(key).is_some(), "contract field {key}");
        }
        let mut next = back;
        next.roll_day(mon + chrono::Duration::days(1));
        assert_eq!(next.runs_today, 0);
    }

    #[test]
    fn an_unchanged_backlog_is_skipped_for_a_limited_time() {
        let mon = Local.with_ymd_and_hms(2026, 10, 12, 9, 0, 0).unwrap();
        let mut s = PoState::default();
        assert!(!s.unchanged("abc", mon, 24), "no pass yet");
        s.remember_backlog("abc".into(), mon);
        assert!(s.unchanged("abc", mon + chrono::Duration::hours(4), 24));
        assert!(!s.unchanged("abd", mon + chrono::Duration::hours(4), 24), "changed");
        assert!(!s.unchanged("abc", mon + chrono::Duration::hours(25), 24), "the daily pass still runs");
        assert!(!s.unchanged("abc", mon + chrono::Duration::hours(1), 0), "0 = never skip");
    }

    #[test]
    fn checked_heads_are_kept_once_and_bounded() {
        let mut s = PoState::default();
        s.merge_checked(["1@a".to_string(), "1@a".to_string()], 100);
        assert_eq!(s.recently_checked(100), vec!["1@a"]);
        assert!(s.recently_checked(100 + MERGE_RECHECK_SECS).is_empty(), "checked long ago: check again");
        s.merge_checked.push("2@b".into());
        assert_eq!(s.recently_checked(100), vec!["1@a"], "an entry without a time counts as unchecked");
        s.uncheck(&["1@a".to_string()]);
        assert!(s.recently_checked(100).is_empty());
        s.merge_checked((0..MERGE_CHECKED_KEEP + 5).map(|i| format!("{i}@x")), 100);
        assert_eq!(s.merge_checked.len(), MERGE_CHECKED_KEEP);
        assert!(!s.merge_checked.iter().any(|e| e.starts_with("0@x|")), "oldest dropped first");
    }
}
