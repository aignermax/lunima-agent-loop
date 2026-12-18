//! `issue-history.jsonl`: one line per coder run (the agent appends, the Control Center reads).

use super::lenient;
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::Path;

pub const HISTORY_FILE: &str = "issue-history.jsonl";

/// One coder run, as the Control Center's Coder tab expects it.
/// Fields missing in older (Python-era) lines read as their defaults.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct HistoryRecord {
    #[serde(default, deserialize_with = "lenient")]
    pub number: u64,
    #[serde(default, deserialize_with = "lenient")]
    pub title: String,
    #[serde(default, deserialize_with = "lenient")]
    pub repository: String,
    #[serde(default, deserialize_with = "lenient")]
    pub completed: bool,
    #[serde(default, deserialize_with = "lenient")]
    pub pr_url: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    pub total_tokens: u64,
    #[serde(default, deserialize_with = "lenient")]
    pub total_cost_usd: f64,
    #[serde(default, deserialize_with = "lenient")]
    pub session_count: u32,
    /// "YYYY-MM-DD HH:MM:SS" local
    #[serde(default, deserialize_with = "lenient")]
    pub timestamp: String,
    #[serde(default, deserialize_with = "lenient")]
    pub duration_sec: Option<i64>,
    /// machine that did the run (new; absent in Python-era records)
    #[serde(default, deserialize_with = "lenient", skip_serializing_if = "Option::is_none")]
    pub machine: Option<String>,
}

pub fn append_history(state_dir: &Path, record: &HistoryRecord) -> std::io::Result<()> {
    std::fs::create_dir_all(state_dir)?;
    let mut f = std::fs::OpenOptions::new().create(true).append(true).open(state_dir.join(HISTORY_FILE))?;
    writeln!(f, "{}", serde_json::to_string(record).unwrap_or_default())
}

/// Newest first, at most `limit`; corrupt lines and lines without an issue number are
/// skipped, odd values (`null` cost, float tokens) read as their defaults.
pub fn read_history(state_dir: &Path, limit: usize) -> Vec<HistoryRecord> {
    let text = std::fs::read_to_string(state_dir.join(HISTORY_FILE)).unwrap_or_default();
    text.lines().rev().filter_map(|l| serde_json::from_str::<HistoryRecord>(l).ok()).filter(|r| r.number != 0).take(limit).collect()
}
