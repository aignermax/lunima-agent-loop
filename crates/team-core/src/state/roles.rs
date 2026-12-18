//! The roles' own progress files the Control Center shows: product owner, UX review and
//! product discovery.

use super::write_atomic;
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::Path;

pub const PO_STATE_FILE: &str = "po-state.json";

/// The product owner's progress (`state/po-state.json`): the role writes it, the Control
/// Center shows it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PoState {
    /// "YYYY-MM-DD" the counter belongs to
    pub day: String,
    pub runs_today: u32,
    /// RFC 3339
    pub last_start: Option<String>,
    pub last_end: Option<String>,
    /// "ok" | "error" | "timeout" | "usage-limit" | "skipped"
    pub last_result: String,
    pub last_note: String,
    pub next_due: Option<String>,
}

impl PoState {
    /// Missing or unreadable file → `None`.
    pub fn load(state_dir: &Path) -> Option<Self> {
        let text = std::fs::read_to_string(state_dir.join(PO_STATE_FILE)).ok()?;
        serde_json::from_str(&text).ok()
    }

    pub fn save(&self, state_dir: &Path) -> std::io::Result<()> {
        write_atomic(&state_dir.join(PO_STATE_FILE), serde_json::to_string_pretty(self).unwrap_or_default().as_bytes())
    }
}

pub const UX_STATE_FILE: &str = "ux-state.json";

/// `state/ux-state.json` — the last nightly UX review (the Control Center and the Product
/// Owner read it).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct UxState {
    /// window day ("YYYY-MM-DD") of the last attempt
    pub day: String,
    pub last_attempt: Option<String>,
    pub last_start: Option<String>,
    pub last_end: Option<String>,
    /// "running" | "ok" | "error" | "timeout" | "skipped" | "skipped-locked"
    pub last_result: String,
    pub last_note: String,
    /// folder with report.md / findings.json of the last finished run
    pub report_dir: Option<String>,
    pub filed_issues: Vec<u64>,
    /// ids of the persona journeys of the last run
    pub goals: Vec<String>,
    /// attempts in the current window (errors are retried once)
    pub attempts: u32,
    /// commit the app was last built from (unchanged → no rebuild)
    pub built_sha: String,
    /// the last successful run — a failing later run never hides it
    pub last_ok_end: Option<String>,
    pub last_ok_report: Option<String>,
}

impl UxState {
    pub fn load(state_dir: &Path) -> Option<Self> {
        let text = std::fs::read_to_string(state_dir.join(UX_STATE_FILE)).ok()?;
        serde_json::from_str(&text).ok()
    }

    pub fn save(&self, state_dir: &Path) -> std::io::Result<()> {
        write_atomic(&state_dir.join(UX_STATE_FILE), serde_json::to_string_pretty(self).unwrap_or_default().as_bytes())
    }
}


/// `state/discovery/` — the product-discovery role's files (the Control Center reads them).
pub const DISCOVERY_DIR: &str = "discovery";
pub const DISCOVERY_STATE_FILE: &str = "state.json";
pub const DISCOVERY_LEDGER_FILE: &str = "ledger.jsonl";
pub const DISCOVERY_REPORT_FILE: &str = "report.md";
/// Written by the Control Center ("run now"): the role skips the waiting for the window once.
pub const DISCOVERY_RUN_NOW_FILE: &str = "run-now";

/// One item the Control Center lists (opportunity, approval, Decision Record …).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DiscoveryItem {
    /// "O-…", "DR-0003", issue number as text …
    pub id: String,
    pub title: String,
    /// open | parked | proposed | accepted | rejected | pending | approved | declined …
    pub status: String,
    pub url: String,
}

/// `state/discovery/state.json`: progress of the current week and what the last run left
/// for the maintainer.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DiscoveryState {
    /// ISO week of the run, e.g. "2027-w03"
    pub week: String,
    /// stage running right now ("" = none): scout | strategist | critic | apply
    pub stage: String,
    pub stages_done: Vec<String>,
    /// runs of this week that ended in an error
    pub attempts: u32,
    pub last_attempt: Option<String>,
    pub last_start: Option<String>,
    pub last_end: Option<String>,
    /// running | ok | error | budget | paused | skipped | usage-limit
    pub last_result: String,
    pub last_note: String,
    pub next_due: Option<String>,
    pub pr_url: String,
    pub report_url: String,
    pub week_cost_usd: f64,
    pub week_tokens: u64,
    pub evidence_added: usize,
    pub duplicates_dropped: usize,
    pub issues_created: usize,
    pub opportunities: Vec<DiscoveryItem>,
    pub approvals: Vec<DiscoveryItem>,
    pub decisions: Vec<DiscoveryItem>,
}

impl DiscoveryState {
    pub fn dir(state_dir: &Path) -> std::path::PathBuf {
        state_dir.join(DISCOVERY_DIR)
    }

    pub fn load(state_dir: &Path) -> Option<Self> {
        let text = std::fs::read_to_string(Self::dir(state_dir).join(DISCOVERY_STATE_FILE)).ok()?;
        serde_json::from_str(&text).ok()
    }

    pub fn save(&self, state_dir: &Path) -> std::io::Result<()> {
        write_atomic(&Self::dir(state_dir).join(DISCOVERY_STATE_FILE), serde_json::to_string_pretty(self).unwrap_or_default().as_bytes())
    }
}

/// One Claude stage run in `state/discovery/ledger.jsonl`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LedgerRecord {
    pub week: String,
    /// scout | strategist | critic (a repair run is "<stage>-repair")
    pub stage: String,
    pub machine: String,
    pub model: String,
    /// RFC 3339
    pub started: String,
    pub duration_sec: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_tokens: u64,
    pub turns: u32,
    /// the CLI's own figure
    pub cost_usd: f64,
    /// "subscription-notional": no money was charged; "api": billed per token
    pub billing: String,
    /// ok | error | timeout | usage-limit | invalid
    pub result: String,
}

pub fn read_ledger(state_dir: &Path) -> Vec<LedgerRecord> {
    std::fs::read_to_string(DiscoveryState::dir(state_dir).join(DISCOVERY_LEDGER_FILE))
        .map(|t| t.lines().filter_map(|l| serde_json::from_str(l).ok()).collect())
        .unwrap_or_default()
}

pub fn append_ledger(state_dir: &Path, record: &LedgerRecord) -> std::io::Result<()> {
    let dir = DiscoveryState::dir(state_dir);
    std::fs::create_dir_all(&dir)?;
    let mut f = std::fs::OpenOptions::new().create(true).append(true).open(dir.join(DISCOVERY_LEDGER_FILE))?;
    writeln!(f, "{}", serde_json::to_string(record).unwrap_or_default())
}
