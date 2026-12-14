use super::*;
use crate::core::activity::{Action, Pass};
use crate::core::logs::{LogFile, LogKind};
use chrono::Duration;
use std::path::PathBuf;

fn hist(number: u64, title: &str, pr: Option<&str>, completed: bool, when: DateTime<Local>) -> HistoryEntry {
    serde_json::from_value(serde_json::json!({
        "number": number, "title": title, "repository": "o/r", "completed": completed,
        "pr_url": pr, "timestamp": when.format("%Y-%m-%d %H:%M:%S").to_string(),
    }))
    .unwrap()
}

fn pass(when: DateTime<Local>, actions: Vec<Action>) -> PassEntry {
    let file = LogFile { path: PathBuf::from("p.jsonl"), name: "p.jsonl".into(), kind: LogKind::Session("product-owner".into()), started: Some(when), modified: None, size: 0 };
    PassEntry { file, pass: Pass { actions, ..Default::default() } }
}

fn act(kind: ActionKind, text: &str, failed: bool) -> Action {
    Action { kind, text: text.into(), url: None, failed }
}

fn issue(number: u64, title: &str, created: &str, labels: &[&str]) -> serde_json::Value {
    serde_json::json!({"number": number, "title": title, "state": "OPEN", "url": format!("u/{number}"), "createdAt": created,
        "labels": labels.iter().map(|l| serde_json::json!({"name": l})).collect::<Vec<_>>()})
}

#[test]
fn timeline_links_merges_to_their_pr_and_names_them_after_the_coder_issue() {
    let now = Local::now();
    let history = [
        hist(10, "Fix overlap", Some("https://github.com/o/r/pull/20"), true, now - Duration::hours(5)),
        hist(11, "Hard task", None, false, now - Duration::hours(3)),
        hist(12, "Nothing to do", None, true, now - Duration::hours(2)),
        hist(9, "Too old", Some("https://github.com/o/r/pull/8"), true, now - Duration::days(9)),
    ];
    let passes = [
        pass(now - Duration::hours(1), vec![act(ActionKind::PrMerged, "#20", false), act(ActionKind::PrMerged, "#21", true), act(ActionKind::Comment, "#5", false)]),
        pass(now - Duration::hours(4), vec![act(ActionKind::PrMerged, "#20", false), act(ActionKind::IssueCreated, "New idea", false)]),
    ];
    let events = events(&passes, &history, None, "o/r", now - Duration::days(7));
    let summary: Vec<_> = events.iter().map(|e| (e.kind, e.number, e.title.as_str(), e.url.as_deref())).collect();
    assert_eq!(
        summary,
        [
            (EventKind::Merged, Some(20), "Fix overlap", Some("https://github.com/o/r/pull/20")),
            (EventKind::GaveUp, Some(11), "Hard task", Some("https://github.com/o/r/issues/11")),
            (EventKind::IssueCreated, None, "New idea", None),
            (EventKind::PrOpened, Some(20), "Fix overlap", Some("https://github.com/o/r/pull/20")),
        ]
    );
    assert_eq!(sentence(&events).as_deref(), Some("1 PR gemergt · 1 neuer PR vom Coder · 1 neues Issue · 1 Aufgabe aufgegeben"));
    assert_eq!(sentence(&[]), None);
}

#[test]
fn waiting_lists_needs_human_issues_and_failed_agent_prs_oldest_first() {
    let data = GithubData {
        recent_issues: vec![],
        needs_human: Ok(serde_json::from_value(serde_json::json!([issue(7, "Decide API", "2026-12-10T08:00:00Z", &["needs-human"])])).unwrap()),
        open_prs: serde_json::from_value(serde_json::json!([
            {"number": 30, "title": "QA red", "url": "u/30", "createdAt": "2026-12-01T08:00:00Z", "baseRefName": "dev", "labels": [{"name": "qa-failed"}]},
            {"number": 31, "title": "Fine", "url": "u/31", "createdAt": "2026-12-02T08:00:00Z", "baseRefName": "dev", "labels": [{"name": "agent-pr"}]},
        ]))
        .unwrap(),
    };
    let waiting = waiting_on_github(&data, &Labels::default());
    let got: Vec<_> = waiting.iter().map(|w| (w.number, w.reason.as_str())).collect();
    assert_eq!(got, [(30, "QA ist durchgefallen"), (7, "braucht eine Entscheidung")]);
}

#[test]
fn a_broken_parsed_issue_title_is_replaced_by_the_github_title() {
    let now = Local::now();
    let mut created = act(ActionKind::IssueCreated, "\"", false);
    created.url = Some("https://github.com/o/r/issues/1803".into());
    let data = GithubData { recent_issues: serde_json::from_value(serde_json::json!([issue(1803, "CI: isolate apt", "2026-12-14T01:00:00Z", &[])])).unwrap(), ..Default::default() };
    let events = events(&[pass(now, vec![created, act(ActionKind::IssueCreated, "\"", false)])], &[], Some(&data), "o/r", now - Duration::days(1));
    let titles: Vec<_> = events.iter().map(|e| e.title.as_str()).collect();
    assert_eq!(titles, ["CI: isolate apt"]);
}

#[test]
fn same_numbers_in_different_repos_stay_apart() {
    let now = Local::now();
    let history = [
        hist(1, "In a", Some("https://github.com/o/a/pull/20"), true, now - Duration::hours(2)),
        hist(2, "In b", Some("https://github.com/o/b/pull/20"), true, now - Duration::hours(1)),
    ];
    let passes = [pass(now, vec![act(ActionKind::PrMerged, "#20", false)])];
    let events = events(&passes, &history, None, "o/po", now - Duration::days(1));
    let got: Vec<_> = events.iter().map(|e| (e.kind, e.title.as_str(), e.url.as_deref().unwrap_or(""))).collect();
    assert_eq!(
        got,
        [
            (EventKind::Merged, "", "https://github.com/o/po/pull/20"),
            (EventKind::PrOpened, "In b", "https://github.com/o/b/pull/20"),
            (EventKind::PrOpened, "In a", "https://github.com/o/a/pull/20"),
        ]
    );
}
