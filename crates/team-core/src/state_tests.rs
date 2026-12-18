use super::*;
use serde_json::{json, Value};
use chrono::Duration;

#[test]
fn pause_variants_and_garbage() {
    let tmp = tempfile::tempdir().unwrap();
    let now = Local::now();
    assert_eq!(pause_reason(tmp.path(), "coder", now), None);
    let future = (now + Duration::hours(1)).to_rfc3339();
    let past = (now - Duration::hours(1)).to_rfc3339();
    let doc = json!({"paused": {"coder": {"until": null, "reason": "Urlaub"}, "qa": {"until": future}, "pr-feedback": {"until": past}}});
    std::fs::write(tmp.path().join(CONTROL_FILE), doc.to_string()).unwrap();
    assert_eq!(pause_reason(tmp.path(), "coder", now).as_deref(), Some("Urlaub"));
    assert_eq!(pause_reason(tmp.path(), "qa", now).as_deref(), Some("pausiert"));
    assert_eq!(pause_reason(tmp.path(), "pr-feedback", now), None);
    for garbage in ["{nope", "[]", r#"{"paused": ["coder"]}"#, r#"{"paused": {"coder": {"until": 5}}}"#] {
        std::fs::write(tmp.path().join(CONTROL_FILE), garbage).unwrap();
        let _ = pause_reason(tmp.path(), "coder", now); // must not panic
    }
}

#[test]
fn heartbeat_keeps_since_while_unchanged() {
    let tmp = tempfile::tempdir().unwrap();
    let hb = Heartbeat::new(tmp.path(), "coder");
    hb.report("working", crate::detail!["issue" => 7, "repo" => "o/r"]);
    let read = || serde_json::from_str::<Value>(&std::fs::read_to_string(tmp.path().join("status-coder.json")).unwrap()).unwrap();
    let first = read();
    std::thread::sleep(std::time::Duration::from_millis(1100));
    hb.touch();
    let second = read();
    assert_eq!(first["since"], second["since"]);
    assert_eq!(second["detail"]["issue"], 7);
    assert_eq!(second["role"], "coder");
    hb.idle();
    assert_eq!(read()["state"], "idle");
}

#[test]
fn history_is_appended_as_jsonl_compatible_with_python() {
    let tmp = tempfile::tempdir().unwrap();
    let rec = HistoryRecord {
        number: 7,
        title: "t".into(),
        repository: "o/r".into(),
        completed: true,
        pr_url: Some("u".into()),
        total_tokens: 10,
        total_cost_usd: 0.5,
        session_count: 1,
        timestamp: "2026-10-14 10:00:00".into(),
        duration_sec: Some(60),
        machine: None,
    };
    append_history(tmp.path(), &rec).unwrap();
    append_history(tmp.path(), &rec).unwrap();
    let text = std::fs::read_to_string(tmp.path().join(HISTORY_FILE)).unwrap();
    assert_eq!(text.lines().count(), 2);
    assert!(!text.contains("machine"), "omitted when unknown, like Python records");
    let back: HistoryRecord = serde_json::from_str(text.lines().next().unwrap()).unwrap();
    assert_eq!(back, rec);
}

#[test]
fn parse_time_accepts_control_center_formats() {
    assert!(parse_time("2026-10-14T10:00:00+02:00").is_some());
    assert!(parse_time("2026-10-14T10:00:00.1234567").is_some());
    assert!(parse_time("2026-10-14 10:00:00").is_some());
    assert!(parse_time("9999-12-31T23:59:59.9999999").is_some());
    assert!(parse_time("soon").is_none());
}

#[test]
fn po_state_round_trip_and_contract_names() {
    let t = tempfile::tempdir().unwrap();
    assert!(PoState::load(t.path()).is_none());
    let s = PoState { day: "2026-10-14".into(), runs_today: 2, last_start: Some("2026-10-14T08:00:00+02:00".into()), last_result: "ok".into(), ..Default::default() };
    s.save(t.path()).unwrap();
    assert_eq!(PoState::load(t.path()), Some(s));
    let raw = r#"{"day":"d","runs_today":1,"last_start":null,"last_end":null,"last_result":"timeout","last_note":"n","next_due":"2026-10-14T12:00:00+02:00"}"#;
    std::fs::write(t.path().join(PO_STATE_FILE), raw).unwrap();
    assert_eq!(PoState::load(t.path()).unwrap().last_result, "timeout");
}

#[test]
fn discovery_state_and_ledger_round_trip() {
    let t = tempfile::tempdir().unwrap();
    assert!(DiscoveryState::load(t.path()).is_none());
    let st = DiscoveryState { week: "2027-w03".into(), stages_done: vec!["scout".into()], ..Default::default() };
    st.save(t.path()).unwrap();
    assert_eq!(DiscoveryState::load(t.path()), Some(st));
    assert!(read_ledger(t.path()).is_empty());
    let r = LedgerRecord { week: "2027-w03".into(), stage: "scout".into(), cost_usd: 1.5, ..Default::default() };
    append_ledger(t.path(), &r).unwrap();
    append_ledger(t.path(), &r).unwrap();
    std::fs::OpenOptions::new().append(true).open(t.path().join("discovery/ledger.jsonl")).map(|mut f| std::io::Write::write_all(&mut f, b"garbage\n")).unwrap().unwrap();
    assert_eq!(read_ledger(t.path()).len(), 2, "unreadable lines are skipped");
}

/// Shared file names live in the contract only: written anywhere else they drift apart.
#[test]
fn shared_file_names_are_spelled_only_in_the_contract() {
    let names = [CONTROL_FILE, HISTORY_FILE, AGENT_LOCK_FILE, AGENT_PID_FILE, UPDATE_DRAIN_FILE, UPDATE_DRAINED_FILE, DISCOVERED_REPOS_FILE, "\"status-"];
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut found = Vec::new();
    let mut dirs = vec![root.join("crates"), root.join("control-center/src")];
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(&dir).unwrap().flatten() {
            let path = entry.path();
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            if path.is_dir() {
                if name != "target" && !path.ends_with("team-core/src/state") {
                    dirs.push(path);
                }
                continue;
            }
            if !name.ends_with(".rs") || name.ends_with("tests.rs") {
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap();
            // test modules may spell out what they check
            let code = text.split("#[cfg(test)]").next().unwrap_or("");
            for (n, line) in code.lines().enumerate() {
                let line = line.split("//").next().unwrap_or("");
                for file in names {
                    let quoted = if file.starts_with('"') { file.to_string() } else { format!("\"{file}\"") };
                    if line.contains(&quoted) {
                        found.push(format!("{}:{}: {file}", path.display(), n + 1));
                    }
                }
            }
        }
    }
    assert!(found.is_empty(), "use team_core::state instead of spelling these out:\n{}", found.join("\n"));
}

#[test]
fn odd_values_from_older_writers_do_not_hide_a_run_or_a_role() {
    let tmp = tempfile::tempdir().unwrap();
    let lines = [
        r#"{"number":1,"title":"a","repository":"o/r","completed":true,"pr_url":null,"total_cost_usd":null,"total_tokens":1.5,"session_count":null,"timestamp":"2026-10-14 08:00:00"}"#,
        r#"{"title":"no number"}"#,
    ];
    std::fs::write(tmp.path().join(HISTORY_FILE), lines.join("\n")).unwrap();
    let runs = read_history(tmp.path(), 10);
    assert_eq!(runs.len(), 1);
    assert_eq!((runs[0].number, runs[0].total_cost_usd, runs[0].total_tokens), (1, 0.0, 0));
    std::fs::write(tmp.path().join(status_file("qa")), r#"{"state":"working","pid":null,"detail":null,"since":5,"updated":"2026-10-14T08:00:00+02:00"}"#).unwrap();
    let roles = read_role_statuses(tmp.path());
    assert_eq!(roles["qa"].state, "working");
    assert!(roles["qa"].detail.is_empty() && roles["qa"].since.is_none() && roles["qa"].updated.is_some());
}
