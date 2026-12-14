//! The overview's digest for a human: what the team got done lately (one sentence and a
//! timeline where every entry links to GitHub) and what waits for Max.

use super::activity::ActionKind;
use super::agent_files::HistoryEntry;
use super::logs::PassEntry;
use crate::sys::github::GithubData;
use chrono::{DateTime, Local};
use std::collections::{HashMap, HashSet};
use team_core::config::Labels;
use team_core::state::parse_time;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EventKind {
    Merged,
    PrOpened,
    IssueCreated,
    IssueClosed,
    GaveUp,
}

impl EventKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Merged => "gemergt",
            Self::PrOpened => "neuer PR",
            Self::IssueCreated => "neues Issue",
            Self::IssueClosed => "Issue zu",
            Self::GaveUp => "aufgegeben",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Event {
    pub when: DateTime<Local>,
    pub kind: EventKind,
    pub number: Option<u64>,
    pub title: String,
    pub url: Option<String>,
}

/// The number at the end of an issue or PR link.
fn trailing_number(url: &str) -> Option<u64> {
    url.trim_end_matches('/').rsplit('/').next()?.parse().ok()
}

/// Everything since `since`, newest first: the coder's PRs and give-ups from its history,
/// merges and issues from the PO's passes. Failed and repeated actions count once.
pub fn events(passes: &[PassEntry], history: &[HistoryEntry], github: Option<&GithubData>, default_repo: &str, since: DateTime<Local>) -> Vec<Event> {
    // a merge only names the PR number: take its title from the coder's history or the open PRs
    let mut titles: HashMap<u64, String> = HashMap::new();
    for h in history {
        if let Some(n) = h.pr_url.as_deref().and_then(trailing_number) {
            titles.entry(n).or_insert_with(|| h.title.clone());
        }
    }
    if let Some(data) = github {
        for p in &data.open_prs {
            titles.entry(p.number).or_insert_with(|| p.title.clone());
        }
        for i in &data.recent_issues {
            titles.entry(i.number).or_insert_with(|| i.title.clone());
        }
    }
    let mut out = Vec::new();
    for h in history {
        let Some(when) = parse_time(&h.timestamp).filter(|t| *t >= since) else { continue };
        match (&h.pr_url, h.completed) {
            (Some(url), _) => out.push(Event { when, kind: EventKind::PrOpened, number: trailing_number(url), title: h.title.clone(), url: Some(url.clone()) }),
            (None, false) => {
                let url = (!h.repository.is_empty()).then(|| format!("https://github.com/{}/issues/{}", h.repository, h.number));
                out.push(Event { when, kind: EventKind::GaveUp, number: Some(h.number), title: h.title.clone(), url });
            }
            (None, true) => {}
        }
    }
    for entry in passes {
        let started = entry.file.started.or_else(|| entry.file.modified.map(DateTime::<Local>::from));
        let Some(when) = started.filter(|t| *t >= since) else { continue };
        for a in entry.pass.actions.iter().filter(|a| !a.failed) {
            let kind = match a.kind {
                ActionKind::PrMerged => EventKind::Merged,
                ActionKind::IssueCreated => EventKind::IssueCreated,
                ActionKind::IssueClosed => EventKind::IssueClosed,
                _ => continue,
            };
            let url = a.link(default_repo);
            let number = a.number().or_else(|| url.as_deref().and_then(trailing_number));
            // GitHub's title wins: the one parsed from a quoted shell argument can be a lone `"`
            let parsed = a.text.trim_matches(|c: char| c == '"' || c == '\'' || c.is_whitespace());
            let title = match number.and_then(|n| titles.get(&n)) {
                Some(t) => t.clone(),
                None if kind == EventKind::IssueCreated => parsed.to_string(),
                None => String::new(),
            };
            if title.is_empty() && number.is_none() {
                continue; // nothing a human could read or click
            }
            out.push(Event { when, kind, number, title, url });
        }
    }
    out.sort_by(|a, b| b.when.cmp(&a.when));
    let mut seen = HashSet::new();
    out.retain(|e| e.number.is_none() || seen.insert((e.kind, e.number)));
    out
}

/// "3 PRs gemergt · 2 neue PRs vom Coder · 1 neues Issue", or `None` when nothing happened.
pub fn sentence(events: &[Event]) -> Option<String> {
    let n = |k: EventKind| events.iter().filter(|e| e.kind == k).count();
    let parts: Vec<String> = [
        (n(EventKind::Merged), "PR gemergt", "PRs gemergt"),
        (n(EventKind::PrOpened), "neuer PR vom Coder", "neue PRs vom Coder"),
        (n(EventKind::IssueCreated), "neues Issue", "neue Issues"),
        (n(EventKind::IssueClosed), "Issue geschlossen", "Issues geschlossen"),
        (n(EventKind::GaveUp), "Aufgabe aufgegeben", "Aufgaben aufgegeben"),
    ]
    .into_iter()
    .filter(|(count, _, _)| *count > 0)
    .map(|(count, one, many)| format!("{count} {}", if count == 1 { one } else { many }))
    .collect();
    (!parts.is_empty()).then(|| parts.join(" · "))
}

/// Something on GitHub only Max can unblock.
#[derive(Debug, Clone, PartialEq)]
pub struct Waiting {
    pub number: u64,
    pub title: String,
    pub reason: String,
    pub url: String,
}

/// Issues marked needs-human and agent PRs whose QA failed, oldest first.
pub fn waiting_on_github(data: &GithubData, labels: &Labels) -> Vec<Waiting> {
    let mut out: Vec<(String, Waiting)> = Vec::new();
    for i in &data.needs_human {
        out.push((i.created_at.clone(), Waiting { number: i.number, title: i.title.clone(), reason: "braucht eine Entscheidung".into(), url: i.url.clone() }));
    }
    for p in data.open_prs.iter().filter(|p| p.has_label(&labels.needs_human) || p.has_label(&labels.qa_failed)) {
        let reason = if p.has_label(&labels.needs_human) { "PR braucht dich" } else { "QA ist durchgefallen" };
        out.push((p.created_at.clone(), Waiting { number: p.number, title: p.title.clone(), reason: reason.into(), url: p.url.clone() }));
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out.into_iter().map(|(_, w)| w).collect()
}

#[cfg(test)]
#[path = "digest_tests.rs"]
mod tests;
