//! Token use of the team: the subscription's limit windows as the CLI reports them, the pacing
//! rule built on them, and per-role token totals from the session logs.
//!
//! Claude Code reports the account's utilisation in its stream (`rate_limit_event`: a
//! five-hour and a seven-day window, each with `utilization` 0..1 and `resetsAt`). The value
//! counts every use of the account, Max's own sessions included. The agent records the newest
//! one in `state/limits.json`; the daemon paces new work so the week's budget is spread up to
//! the reset instead of being burnt early, and a reserve stays free for interactive work.
//! Codex reports no utilisation in `exec --json`: Codex work is counted, not paced.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

pub const LIMITS_FILE: &str = "limits.json";
/// Key of the Claude subscription in `limits.json`.
pub const CLAUDE: &str = "claude";
const SEVEN_DAYS: i64 = 7 * 24 * 3600;

/// One limit window: share used (0..1) and when it starts over (Unix seconds).
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Window {
    pub utilization: f64,
    pub resets_at: i64,
}

/// The newest report of one backend's limits.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Limits {
    /// Unix seconds of the session that reported it
    pub observed_at: i64,
    pub five_hour: Option<Window>,
    pub seven_day: Option<Window>,
}

fn window(v: &serde_json::Value) -> Option<Window> {
    Some(Window { utilization: v.get("utilization")?.as_f64()?, resets_at: v.get("resetsAt")?.as_i64()? })
}

/// The limits in one stream-json line, if it is a `rate_limit_event` with windows.
pub fn parse_rate_limit_line(line: &str, observed_at: i64) -> Option<Limits> {
    if !line.contains("rate_limit_event") {
        return None;
    }
    let v: serde_json::Value = serde_json::from_str(line).ok()?;
    if v.get("type")?.as_str()? != "rate_limit_event" {
        return None;
    }
    let windows = v.get("rate_limit_info")?.get("unifiedWindows")?;
    let limits = Limits { observed_at, five_hour: windows.get("five_hour").and_then(window), seven_day: windows.get("seven_day").and_then(window) };
    (limits.five_hour.is_some() || limits.seven_day.is_some()).then_some(limits)
}

/// The last limits a session log reported.
pub fn last_in_log(log: &Path, observed_at: i64) -> Option<Limits> {
    let file = std::fs::File::open(log).ok()?;
    BufReader::new(file).lines().map_while(Result::ok).filter_map(|l| parse_rate_limit_line(&l, observed_at)).last()
}

/// `state/limits.json`: backend key (`claude`) → newest limits.
pub fn load(state_dir: &Path) -> BTreeMap<String, Limits> {
    std::fs::read_to_string(state_dir.join(LIMITS_FILE)).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

/// Records what a finished session's log reports (nothing when it reports nothing).
pub fn observe(state_dir: &Path, backend_key: &str, log: &Path) {
    let now = chrono::Utc::now().timestamp();
    let Some(mut limits) = last_in_log(log, now) else { return };
    let mut all = load(state_dir);
    // an event that names only one window keeps the other one's last report
    if let Some(old) = all.get(backend_key) {
        limits.five_hour = limits.five_hour.or(old.five_hour);
        limits.seven_day = limits.seven_day.or(old.seven_day);
    }
    all.insert(backend_key.to_string(), limits);
    if let Ok(text) = serde_json::to_string_pretty(&all) {
        let _ = crate::state::write_atomic(&state_dir.join(LIMITS_FILE), text.as_bytes());
    }
}

/// Why and until when (Unix seconds) new work waits.
#[derive(Debug, Clone, PartialEq)]
pub struct Hold {
    pub until: i64,
    pub reason: String,
}

/// Share of the week the plan allows to be used at `now`: linear up to `1 - reserve` at the
/// reset, plus a small head start so work does not stall right after a reset.
pub fn weekly_plan(w: &Window, now: i64, reserve: f64) -> f64 {
    let start = w.resets_at - SEVEN_DAYS;
    let elapsed = ((now - start) as f64 / SEVEN_DAYS as f64).clamp(0.0, 1.0);
    ((1.0 - reserve) * elapsed + HEAD_START).min(1.0 - reserve)
}

/// Head start of the weekly plan (share of the week's budget).
pub const HEAD_START: f64 = 0.05;

/// The pacing rule. Seven-day window: new work waits while the account is ahead of the
/// linear plan, until the plan catches up (or the reset). Five-hour window: new work waits
/// near its end so a session does not start into the hard limit. `reserve` (0..1) stays
/// unused by the agents at the end of each week.
pub fn hold(limits: &Limits, now: i64, reserve: f64) -> Option<Hold> {
    let reserve = reserve.clamp(0.0, 0.9);
    let mut holds = Vec::new();
    if let Some(w) = limits.seven_day.filter(|w| w.resets_at > now) {
        let plan = weekly_plan(&w, now, reserve);
        if w.utilization > plan {
            let start = w.resets_at - SEVEN_DAYS;
            // when the plan line reaches today's use
            let catch_up = start + (((w.utilization - HEAD_START) / (1.0 - reserve)).max(0.0) * SEVEN_DAYS as f64) as i64;
            let until = if w.utilization >= 1.0 - reserve { w.resets_at } else { catch_up.min(w.resets_at) };
            if until > now {
                holds.push(Hold { until, reason: format!("Wochenbudget zu {:.0} % genutzt, Plan {:.0} %", w.utilization * 100.0, plan * 100.0) });
            }
        }
    }
    if let Some(w) = limits.five_hour.filter(|w| w.resets_at > now && w.utilization >= FIVE_HOUR_STOP) {
        holds.push(Hold { until: w.resets_at, reason: format!("5-Stunden-Fenster zu {:.0} % genutzt", w.utilization * 100.0) });
    }
    holds.into_iter().max_by_key(|h| h.until)
}

/// A new session would likely run into the five-hour hard limit past this share.
pub const FIVE_HOUR_STOP: f64 = 0.9;

/// Tokens of some sessions.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Totals {
    pub sessions: u64,
    pub input: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    pub output: u64,
    /// the CLI's own USD figure (Claude only; Codex reports none)
    pub cost_usd: f64,
}

impl Totals {
    pub fn tokens(&self) -> u64 {
        self.input + self.cache_read + self.cache_write + self.output
    }
    fn add(&mut self, o: &Totals) {
        self.sessions += o.sessions;
        self.input += o.input;
        self.cache_read += o.cache_read;
        self.cache_write += o.cache_write;
        self.output += o.output;
        self.cost_usd += o.cost_usd;
    }
}

/// One finished session as its log tells it.
#[derive(Debug, Clone, PartialEq)]
pub struct Sample {
    pub role: String,
    /// `issue`, `review`, `retry`, `qafix` for the coder, else the role itself (`po-merge` for
    /// the PO's merge checks)
    pub kind: String,
    /// `YYYY-MM-DD` from the file name
    pub day: String,
    pub totals: Totals,
    pub outcome: RunOutcome,
    /// wall time the CLI reported (0 without a result)
    pub duration_ms: u64,
}

/// How a session ended, for the dashboard's run activity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunOutcome {
    Succeeded,
    /// a successful retry or QA fix: work that failed a check and got repaired
    Recovered,
    /// the CLI reported an error
    Failed,
    /// no result: killed, timed out, crashed (only logs untouched for [`STALE_AFTER`])
    Other,
}

impl RunOutcome {
    pub const ALL: [RunOutcome; 4] = [RunOutcome::Succeeded, RunOutcome::Recovered, RunOutcome::Failed, RunOutcome::Other];
    pub fn index(self) -> usize {
        self as usize
    }
}

/// A log without a result that was written to this recently may belong to a running session.
pub const STALE_AFTER: std::time::Duration = std::time::Duration::from_secs(30 * 60);

/// `<day>_<time>_<label>.jsonl` → (day, kind) for a log in `logs/<role>/`.
pub fn classify(role: &str, file_name: &str) -> Option<(String, String)> {
    let stem = file_name.strip_suffix(".jsonl")?;
    let mut parts = stem.splitn(3, '_');
    let (day, _time) = (parts.next()?, parts.next()?);
    if day.len() != 10 {
        return None;
    }
    let label = parts.next().unwrap_or("");
    let kind = if label.starts_with("po-merge") {
        "po-merge".to_string()
    } else if role == "coder" {
        let last = label.rsplit('_').next().unwrap_or("");
        last.split_once('-').map(|(k, n)| if n.chars().all(|c| c.is_ascii_digit()) { k } else { last }).unwrap_or(last).to_string()
    } else {
        role.to_string()
    };
    Some((day.to_string(), if kind.is_empty() { role.to_string() } else { kind }))
}

/// Milliseconds from the start time in a log's name (`<day>_<HHMMSS>_…`) to `modified`.
fn written_for(path: &Path, modified: Option<std::time::SystemTime>) -> Option<u64> {
    let name = path.file_name()?.to_string_lossy().to_string();
    let start = chrono::NaiveDateTime::parse_from_str(name.get(..17)?, "%Y-%m-%d_%H%M%S").ok()?;
    let start = start.and_local_timezone(chrono::Local).single()?;
    let end: chrono::DateTime<chrono::Local> = modified?.into();
    u64::try_from((end - start).num_milliseconds()).ok()
}

/// The token totals of one session log: its `result` event (absent while it runs or after a
/// crash → `None`).
pub fn sample(role: &str, path: &Path) -> Option<Sample> {
    let (day, kind) = classify(role, &path.file_name()?.to_string_lossy())?;
    let file = std::fs::File::open(path).ok()?;
    let modified = file.metadata().ok().and_then(|m| m.modified().ok());
    let mut result = None;
    for line in BufReader::new(file).lines().map_while(Result::ok) {
        if line.contains("\"type\":\"result\"") {
            result = Some(line);
        }
    }
    let Some(result) = result else {
        let stale = modified.and_then(|m| m.elapsed().ok()).is_some_and(|age| age >= STALE_AFTER);
        return stale.then(|| Sample { role: role.to_string(), kind, day, totals: Totals::default(), outcome: RunOutcome::Other, duration_ms: 0 });
    };
    let v: serde_json::Value = serde_json::from_str(&result).ok()?;
    let failed = v.get("is_error").and_then(|x| x.as_bool()).unwrap_or(false) || v.get("subtype").and_then(|x| x.as_str()).is_some_and(|s| s != "success");
    let outcome = match () {
        _ if failed => RunOutcome::Failed,
        _ if matches!(kind.as_str(), "retry" | "qafix") => RunOutcome::Recovered,
        _ => RunOutcome::Succeeded,
    };
    // Codex reports no duration: from the start in the file name to the log's last write
    let duration_ms = v.get("duration_ms").and_then(|x| x.as_u64()).or_else(|| written_for(path, modified)).unwrap_or(0);
    let Some(u) = v.get("usage") else {
        // e.g. Codex's error result: a run for the dashboard, not a token session
        return Some(Sample { role: role.to_string(), kind, day, totals: Totals::default(), outcome, duration_ms });
    };
    let n = |k: &str| u.get(k).and_then(|x| x.as_u64()).unwrap_or(0);
    let totals = Totals {
        sessions: 1,
        input: n("input_tokens"),
        cache_read: n("cache_read_input_tokens"),
        cache_write: n("cache_creation_input_tokens"),
        output: n("output_tokens"),
        cost_usd: v.get("total_cost_usd").and_then(|x| x.as_f64()).unwrap_or(0.0),
    };
    Some(Sample { role: role.to_string(), kind, day, totals, outcome, duration_ms })
}

/// Per-role totals for today, the last 7 and the last 28 days, plus the coder's split by kind.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Report {
    /// role → [today, 7 days, 28 days]
    pub roles: BTreeMap<String, [Totals; 3]>,
    /// `role/kind` → 28 days
    pub kinds: BTreeMap<String, Totals>,
    /// day → tokens (28 days, all roles)
    pub days: BTreeMap<String, u64>,
    /// day → sessions by [`RunOutcome`] (28 days, all roles)
    pub runs: BTreeMap<String, [u32; 4]>,
    /// role → session wall time in the last 7 days (ms)
    pub busy_ms: BTreeMap<String, u64>,
}

/// Re-reads only logs that are new or changed since the last scan (they are hundreds of MB).
#[derive(Debug, Default)]
pub struct ReportCache {
    seen: BTreeMap<PathBuf, (u64, Option<std::time::SystemTime>, Option<Sample>)>,
}

impl ReportCache {
    pub fn report(&mut self, logs_dir: &Path, today: chrono::NaiveDate) -> Report {
        let first = today - chrono::Duration::days(27);
        let week = today - chrono::Duration::days(6);
        let mut live = std::collections::BTreeSet::new();
        let Ok(roles) = std::fs::read_dir(logs_dir) else { return Report::default() };
        for role_dir in roles.flatten().filter(|e| e.path().is_dir()) {
            let role = role_dir.file_name().to_string_lossy().to_string();
            let Ok(files) = std::fs::read_dir(role_dir.path()) else { continue };
            for f in files.flatten() {
                let path = f.path();
                let name = f.file_name().to_string_lossy().to_string();
                let Some((day, _)) = classify(&role, &name) else { continue };
                if chrono::NaiveDate::parse_from_str(&day, "%Y-%m-%d").map_or(true, |d| d < first) {
                    continue;
                }
                let meta = f.metadata().ok();
                let size = meta.as_ref().map_or(0, |m| m.len());
                let modified = meta.and_then(|m| m.modified().ok());
                live.insert(path.clone());
                // a log without a result is looked at again once it is old enough to count as aborted
                let now_stale = modified.and_then(|m| m.elapsed().ok()).is_some_and(|age| age >= STALE_AFTER);
                let fresh = self.seen.get(&path).is_some_and(|(s, m, cached)| *s == size && *m == modified && (cached.is_some() || !now_stale));
                if !fresh {
                    let s = sample(&role, &path);
                    self.seen.insert(path, (size, modified, s));
                }
            }
        }
        self.seen.retain(|p, _| live.contains(p));
        let mut report = Report::default();
        for (_, _, s) in self.seen.values() {
            let Some(s) = s else { continue };
            let Ok(day) = chrono::NaiveDate::parse_from_str(&s.day, "%Y-%m-%d") else { continue };
            let slots = report.roles.entry(s.role.clone()).or_default();
            slots[2].add(&s.totals);
            if day >= week {
                slots[1].add(&s.totals);
                *report.busy_ms.entry(s.role.clone()).or_default() += s.duration_ms;
            }
            report.runs.entry(s.day.clone()).or_default()[s.outcome.index()] += 1;
            if day == today {
                slots[0].add(&s.totals);
            }
            report.kinds.entry(format!("{}/{}", s.role, s.kind)).or_default().add(&s.totals);
            *report.days.entry(s.day.clone()).or_default() += s.totals.tokens();
        }
        report
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EVENT: &str = r#"{"type":"rate_limit_event","rate_limit_info":{"status":"allowed","resetsAt":1794829200,"rateLimitType":"five_hour","unifiedWindows":{"five_hour":{"utilization":0.31,"resetsAt":1794829200,"status":"allowed"},"seven_day":{"utilization":0.37,"resetsAt":1795165200,"status":"allowed"}}},"session_id":"x"}"#;

    #[test]
    fn rate_limit_events_are_read_from_the_stream() {
        let l = parse_rate_limit_line(EVENT, 7).unwrap();
        assert_eq!(l.observed_at, 7);
        assert_eq!(l.five_hour, Some(Window { utilization: 0.31, resets_at: 1794829200 }));
        assert_eq!(l.seven_day, Some(Window { utilization: 0.37, resets_at: 1795165200 }));
        assert!(parse_rate_limit_line(r#"{"type":"assistant","text":"rate_limit_event"}"#, 0).is_none());
        let t = tempfile::tempdir().unwrap();
        let log = t.path().join("s.jsonl");
        std::fs::write(&log, format!("{EVENT}\n{}\n{{\"type\":\"result\"}}\n", EVENT.replace("0.37", "0.4"))).unwrap();
        observe(t.path(), "claude", &log);
        assert_eq!(load(t.path())["claude"].seven_day.unwrap().utilization, 0.4, "the newest event wins");
        observe(t.path(), "claude", &t.path().join("missing.jsonl"));
        assert_eq!(load(t.path()).len(), 1, "a log without events changes nothing");
    }

    fn week(utilization: f64, days_left: f64, now: i64) -> Limits {
        Limits { observed_at: now, five_hour: None, seven_day: Some(Window { utilization, resets_at: now + (days_left * 86400.0) as i64 }) }
    }

    #[test]
    fn the_week_is_spread_up_to_the_reset_with_a_reserve() {
        let now = 1_800_000_000;
        assert_eq!(hold(&week(0.10, 6.0, now), now, 0.15), None, "one day in, 10 % used: on plan");
        let h = hold(&week(0.50, 6.0, now), now, 0.15).expect("one day in, half used: ahead");
        assert!(h.until > now && h.until < now + 6 * 86400, "waits until the plan catches up, not until the reset");
        let plan_then = weekly_plan(&week(0.50, 6.0, now).seven_day.unwrap(), h.until, 0.15);
        assert!((plan_then - 0.50).abs() < 0.01, "at `until` the plan reaches today's use: {plan_then}");
        assert!(h.reason.contains("50 %"));
        let h = hold(&week(0.86, 2.0, now), now, 0.15).unwrap();
        assert_eq!(h.until, now + 2 * 86400, "past the reserve: until the reset");
        assert_eq!(hold(&week(0.99, -1.0, now), now, 0.15), None, "a window that already reset says nothing");
        assert_eq!(hold(&week(0.9, 0.5, now), now, 0.0), None, "reserve 0: 90 % half a day before the reset is on plan");
        assert!(hold(&week(0.9, 0.5, now), now, 0.15).is_some(), "with a 15 % reserve it is not");
    }

    #[test]
    fn the_five_hour_window_stops_new_work_near_its_end() {
        let now = 1_800_000_000;
        let l = Limits { observed_at: now, five_hour: Some(Window { utilization: 0.95, resets_at: now + 3600 }), seven_day: None };
        assert_eq!(hold(&l, now, 0.15).map(|h| h.until), Some(now + 3600));
        let l = Limits { five_hour: Some(Window { utilization: 0.5, resets_at: now + 3600 }), ..l };
        assert_eq!(hold(&l, now, 0.15), None);
    }

    #[test]
    fn a_run_ends_succeeded_recovered_failed_or_other() {
        let t = tempfile::tempdir().unwrap();
        let log = |name: &str, body: &str| {
            let p = t.path().join(name);
            std::fs::write(&p, body).unwrap();
            p
        };
        let ok = r#"{"type":"result","subtype":"success","is_error":false,"duration_ms":5000,"usage":{"input_tokens":1}}"#;
        let err = r#"{"type":"result","subtype":"error_max_turns","is_error":true,"usage":{"input_tokens":1}}"#;
        let codex_err = r#"{"type":"result","subtype":"error_during_execution","is_error":true}"#;
        let s = sample("qa", &log("2026-12-16_090000_qa.jsonl", codex_err)).unwrap();
        assert_eq!((s.outcome, s.totals.sessions), (RunOutcome::Failed, 0), "a result without usage is a failed run, not a token session");
        let s = sample("coder", &log("2026-12-16_090000_coder_o_r_issue-1.jsonl", ok)).unwrap();
        assert_eq!((s.outcome, s.duration_ms), (RunOutcome::Succeeded, 5000));
        assert_eq!(sample("coder", &log("2026-12-16_090000_coder_o_r_retry-1.jsonl", ok)).unwrap().outcome, RunOutcome::Recovered);
        let failed = log("2026-12-16_090000_coder_o_r_qafix-1.jsonl", err);
        assert_eq!(sample("coder", &failed).unwrap().outcome, RunOutcome::Failed);
        let end = chrono::NaiveDate::from_ymd_opt(2026, 12, 16).unwrap().and_hms_opt(9, 20, 0).unwrap().and_local_timezone(chrono::Local).unwrap();
        std::fs::File::options().write(true).open(&failed).unwrap().set_modified(end.into()).unwrap();
        assert_eq!(sample("coder", &failed).unwrap().duration_ms, 20 * 60_000, "no duration_ms: start in the name to the last write");
        let silent = log("2026-12-16_090000_coder_o_r_issue-2.jsonl", "{\"type\":\"system\"}\n");
        assert!(sample("coder", &silent).is_none(), "written just now: may still run");
        let old = std::time::SystemTime::now() - STALE_AFTER - std::time::Duration::from_secs(60);
        std::fs::File::options().write(true).open(&silent).unwrap().set_modified(old).unwrap();
        let s = sample("coder", &silent).unwrap();
        assert_eq!((s.outcome, s.totals.sessions), (RunOutcome::Other, 0), "an abandoned log counts as a run, not as a token session");
    }

    #[test]
    fn log_names_say_role_kind_and_day() {
        assert_eq!(classify("coder", "2026-12-14_105325_coder_aignermax_Lunima_issue-1811.jsonl"), Some(("2026-12-14".into(), "issue".into())));
        assert_eq!(classify("coder", "2026-12-14_112247_coder_aignermax_Lunima_review-1825.jsonl").unwrap().1, "review");
        assert_eq!(classify("coder", "2026-12-14_112333_coder_aignermax_Lunima_retry-1811.jsonl").unwrap().1, "retry");
        assert_eq!(classify("product-owner", "2026-12-14_130006_po_aignermax_Lunima.jsonl").unwrap().1, "product-owner");
        assert_eq!(classify("product-owner", "2026-12-14_130006_po-merge_aignermax_Lunima.jsonl").unwrap().1, "po-merge");
        assert_eq!(classify("chat", "2026-11-16_094812_coder.jsonl").unwrap().1, "chat");
        assert_eq!(classify("coder", "notes.txt"), None);
    }

    #[test]
    fn the_report_sums_roles_windows_and_rereads_only_changed_logs() {
        let t = tempfile::tempdir().unwrap();
        let today = chrono::NaiveDate::from_ymd_opt(2026, 12, 16).unwrap();
        let write = |role: &str, name: &str, input: u64, cost: f64| {
            let dir = t.path().join(role);
            std::fs::create_dir_all(&dir).unwrap();
            let result = format!(r#"{{"type":"result","total_cost_usd":{cost},"usage":{{"input_tokens":{input},"cache_read_input_tokens":1000,"output_tokens":10}}}}"#);
            std::fs::write(dir.join(name), format!("{{\"type\":\"system\"}}\n{result}\n")).unwrap();
        };
        write("coder", "2026-12-16_090000_coder_o_r_issue-1.jsonl", 100, 1.5);
        write("coder", "2026-12-12_090000_coder_o_r_review-2.jsonl", 50, 0.0);
        write("coder", "2026-11-01_090000_coder_o_r_issue-3.jsonl", 9999, 0.0);
        write("chat", "2026-12-01_090000_coder.jsonl", 7, 0.0);
        std::fs::write(t.path().join("coder").join("2026-12-16_100000_coder_o_r_retry-1.jsonl"), "{\"type\":\"system\"}\n").unwrap();
        let mut cache = ReportCache::default();
        let r = cache.report(t.path(), today);
        let coder = r.roles["coder"];
        assert_eq!((coder[0].sessions, coder[1].sessions, coder[2].sessions), (1, 2, 2), "today / 7 days / 28 days; older logs out, running ones not counted");
        assert_eq!(coder[0].tokens(), 1110);
        assert_eq!(coder[2].cost_usd, 1.5);
        assert_eq!(r.roles["chat"][1].sessions, 0, "chat 15 days ago: only in 28 days");
        assert_eq!(r.kinds["coder/review"].input, 50);
        assert_eq!(r.days["2026-12-16"], 1110);
        assert_eq!(r.runs["2026-12-16"], [1, 0, 0, 0], "the running retry is not counted yet");
        let silent = t.path().join("coder").join("2026-12-16_100000_coder_o_r_retry-1.jsonl");
        let old = std::time::SystemTime::now() - STALE_AFTER - std::time::Duration::from_secs(60);
        std::fs::File::options().write(true).open(&silent).unwrap().set_modified(old).unwrap();
        let r = cache.report(t.path(), today);
        assert_eq!(r.runs["2026-12-16"], [1, 0, 0, 1], "the cached unfinished log counts as aborted once it is stale");
        assert_eq!(r.roles["coder"][0].sessions, 1, "an aborted run is no token session");
        write("coder", "2026-12-16_090000_coder_o_r_issue-1.jsonl", 200, 1.5);
        assert_eq!(cache.report(t.path(), today).roles["coder"][0].input, 200, "a changed log is read again");
    }
}
