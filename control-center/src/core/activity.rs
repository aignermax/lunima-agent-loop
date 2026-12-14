//! Turns a Product-Owner log (Claude Code stream-json, one event per line) into a readable
//! pass summary: what it did on GitHub (issues, merges, labels, comments) and how it ended.

use regex::Regex;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::OnceLock;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActionKind {
    IssueCreated,
    IssueClosed,
    PrCreated,
    PrMerged,
    PrRetargeted,
    LabelAdded,
    Comment,
}

impl ActionKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::IssueCreated => "Issue erstellt",
            Self::IssueClosed => "Issue geschlossen",
            Self::PrCreated => "PR erstellt",
            Self::PrMerged => "PR gemergt",
            Self::PrRetargeted => "PR umgebogen",
            Self::LabelAdded => "Label gesetzt",
            Self::Comment => "Kommentar",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Action {
    pub kind: ActionKind,
    pub text: String,
    pub url: Option<String>,
    pub failed: bool,
}

/// One PO pass as reconstructed from its log.
#[derive(Debug, Clone, Default)]
pub struct Pass {
    pub actions: Vec<Action>,
    /// Final message of the session (`result` event), if it finished.
    pub summary: Option<String>,
    pub is_error: bool,
    pub finished: bool,
    pub duration_min: Option<f64>,
    pub turns: Option<u64>,
    pub cost_usd: Option<f64>,
    pub tool_errors: usize,
    pub model: Option<String>,
}

fn re(cell: &'static OnceLock<Regex>, pattern: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(pattern).expect("static regex"))
}

fn url_in(text: &str) -> Option<String> {
    static R: OnceLock<Regex> = OnceLock::new();
    re(&R, r"https://github\.com/[\w.-]+/[\w.-]+/(?:issues|pull)/\d+").find(text).map(|m| m.as_str().to_string())
}

fn title_in(cmd: &str) -> Option<String> {
    static R: OnceLock<Regex> = OnceLock::new();
    re(&R, r#"--title\s+(?:"([^"]*)"|'([^']*)')"#)
        .captures(cmd)
        .and_then(|c| c.get(1).or_else(|| c.get(2)))
        .map(|m| m.as_str().to_string())
}

/// Each `gh api …` invocation of a (possibly multi-command) shell line, up to the next
/// command separator.
fn api_calls(cmd: &str) -> impl Iterator<Item = &str> {
    static R: OnceLock<Regex> = OnceLock::new();
    re(&R, r"gh api\b[^\n;&|]*").find_iter(cmd).map(|m| m.as_str())
}

/// The REST way to open an issue: a POST to `repos/<owner>/<name>/issues` (any flag order).
/// Returns (repo, call); the response is only the new number, so the link is built from it.
fn api_issue_create(cmd: &str) -> Option<(String, &str)> {
    static PATH: OnceLock<Regex> = OnceLock::new();
    static POST: OnceLock<Regex> = OnceLock::new();
    api_calls(cmd).find_map(|call| {
        if !re(&POST, r"(?:-X|--method)\s+POST\b").is_match(call) {
            return None;
        }
        let repo = re(&PATH, r"(?:^|\s)/?repos/([\w.-]+/[\w.-]+)/issues(?:\s|$)").captures(call)?;
        Some((repo[1].to_string(), call))
    })
}

fn api_issue_repo(cmd: &str) -> Option<String> {
    api_issue_create(cmd).map(|(repo, _)| repo)
}

/// `-f title="…"`, `-f "title=…"`, `-f 'title=…'`, `-f title=word`.
fn api_title(call: &str) -> Option<String> {
    static R: OnceLock<Regex> = OnceLock::new();
    re(&R, r#"-[fF]\s+(?:"title=([^"]*)"|'title=([^']*)'|title="([^"]*)"|title='([^']*)'|title=(\S+))"#)
        .captures(call)
        .and_then(|c| (1..=5).find_map(|i| c.get(i)))
        .map(|m| m.as_str().to_string())
}

fn number_after(cmd: &str, verb: &str) -> Option<String> {
    let pattern = format!(r"{}\s+#?(\d+)", regex::escape(verb));
    Regex::new(&pattern).ok()?.captures(cmd).map(|c| format!("#{}", &c[1]))
}

/// The repo one gh command names: `--repo o/r`, `-R o/r` or a REST path `repos/o/r/issues/N`.
fn repo_of(segment: &str) -> Option<String> {
    static FLAG: OnceLock<Regex> = OnceLock::new();
    static REST: OnceLock<Regex> = OnceLock::new();
    re(&FLAG, r#"(?:^|\s)(?:--repo|-R)(?:\s+|=)["']?([\w.-]+/[\w.-]+)"#)
        .captures(segment)
        .or_else(|| re(&REST, r"(?:^|[\s/])repos/([\w.-]+/[\w.-]+)/(?:issues|pulls)/\d+").captures(segment))
        .map(|c| c[1].to_string())
}

/// The one command of a shell line (split at `;`, `&`, `|`, newlines) that `classify` recognises.
fn recognised_segment(cmd: &str) -> &str {
    cmd.split([';', '&', '|', '\n']).find(|part| classify(part).is_some()).unwrap_or(cmd)
}

/// The GitHub page of `#N` in `repo`. `/issues/N` also opens pull requests (GitHub redirects).
pub fn github_url(repo: &str, number: u64, kind: ActionKind) -> String {
    let path = if matches!(kind, ActionKind::PrMerged | ActionKind::PrRetargeted | ActionKind::PrCreated) { "pull" } else { "issues" };
    format!("https://github.com/{repo}/{path}/{number}")
}

impl Action {
    /// The number this action is about, when its text starts with `#N`.
    pub fn number(&self) -> Option<u64> {
        let digits: String = self.text.strip_prefix('#')?.chars().take_while(char::is_ascii_digit).collect();
        digits.parse().ok()
    }

    /// Its link: the one seen in the log, else built from the number and `default_repo`.
    pub fn link(&self, default_repo: &str) -> Option<String> {
        self.url.clone().or_else(|| (!default_repo.is_empty()).then(|| self.number().map(|n| github_url(default_repo, n, self.kind))).flatten())
    }
}

fn label_call(cmd: &str) -> Option<(String, String)> {
    static R: OnceLock<Regex> = OnceLock::new();
    static L: OnceLock<Regex> = OnceLock::new();
    let n = re(&R, r"issues/(\d+)/labels").captures(cmd)?;
    let label = re(&L, r#"labels\[\]=([^"'\s]+)"#).captures(cmd).map(|c| c[1].to_string()).unwrap_or_default();
    Some((format!("#{}", &n[1]), label))
}

/// Classifies one shell command the PO ran. Several gh calls may share a line;
/// the first recognised one wins (good enough for a timeline).
fn classify(cmd: &str) -> Option<(ActionKind, String)> {
    let c = cmd.trim();
    if c.contains("gh issue create") {
        return Some((ActionKind::IssueCreated, title_in(c).unwrap_or_else(|| "Neues Issue".into())));
    }
    if let Some((_, call)) = api_issue_create(c) {
        return Some((ActionKind::IssueCreated, api_title(call).unwrap_or_else(|| "Neues Issue".into())));
    }
    if c.contains("gh pr create") {
        return Some((ActionKind::PrCreated, title_in(c).unwrap_or_else(|| "Neuer PR".into())));
    }
    if c.contains("gh pr merge") {
        return Some((ActionKind::PrMerged, number_after(c, "gh pr merge").unwrap_or_default()));
    }
    if c.contains("gh issue close") {
        return Some((ActionKind::IssueClosed, number_after(c, "gh issue close").unwrap_or_default()));
    }
    if c.contains("gh pr edit") && c.contains("--base") {
        return Some((ActionKind::PrRetargeted, number_after(c, "gh pr edit").unwrap_or_default()));
    }
    if c.contains("/labels") && (c.contains("-X POST") || c.contains("--method POST")) {
        let (n, label) = label_call(c)?;
        return Some((ActionKind::LabelAdded, format!("{n} → {label}")));
    }
    for verb in ["gh issue comment", "gh pr comment"] {
        if c.contains(verb) {
            return Some((ActionKind::Comment, number_after(c, verb).unwrap_or_default()));
        }
    }
    None
}

fn tool_result_text(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(parts) => parts.iter().filter_map(|p| p.get("text").and_then(Value::as_str)).collect::<Vec<_>>().join("\n"),
        _ => String::new(),
    }
}

/// Parses a whole log. Unparseable lines (e.g. `[stderr] ...`) are ignored.
pub fn parse_pass(log: &str) -> Pass {
    let mut pass = Pass::default();
    let mut pending: HashMap<String, (usize, Option<String>)> = HashMap::new();
    for line in log.lines() {
        let Ok(event) = serde_json::from_str::<Value>(line) else { continue };
        match event.get("type").and_then(Value::as_str) {
            Some("system") if pass.model.is_none() => {
                pass.model = event.get("model").and_then(Value::as_str).map(String::from);
            }
            Some("assistant") => collect_tool_uses(&event, &mut pass, &mut pending),
            Some("user") => apply_tool_results(&event, &mut pass, &pending),
            Some("result") => apply_result(&event, &mut pass),
            _ => {}
        }
    }
    pass
}

fn content_items(event: &Value) -> &[Value] {
    event.pointer("/message/content").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[])
}

fn collect_tool_uses(event: &Value, pass: &mut Pass, pending: &mut HashMap<String, (usize, Option<String>)>) {
    for item in content_items(event) {
        if item.get("type").and_then(Value::as_str) != Some("tool_use") {
            continue;
        }
        let Some(cmd) = item.pointer("/input/command").and_then(Value::as_str) else { continue };
        let Some((kind, text)) = classify(cmd) else { continue };
        if let Some(id) = item.get("id").and_then(Value::as_str) {
            pending.insert(id.to_string(), (pass.actions.len(), api_issue_repo(cmd)));
        }
        // `gh pr merge 12 --repo o/r` prints nothing: the link comes from the command itself,
        // and only from that command, not from a neighbour on the same line
        let url = repo_of(recognised_segment(cmd)).and_then(|repo| {
            let action = Action { kind, text: text.clone(), url: None, failed: false };
            action.number().map(|n| github_url(&repo, n, kind))
        });
        pass.actions.push(Action { kind, text, url, failed: false });
    }
}

fn apply_tool_results(event: &Value, pass: &mut Pass, pending: &HashMap<String, (usize, Option<String>)>) {
    for item in content_items(event) {
        if item.get("type").and_then(Value::as_str) != Some("tool_result") {
            continue;
        }
        let failed = item.get("is_error").and_then(Value::as_bool).unwrap_or(false);
        if failed {
            pass.tool_errors += 1;
        }
        let Some((idx, api_repo)) = item.get("tool_use_id").and_then(Value::as_str).and_then(|id| pending.get(id)) else { continue };
        let text = tool_result_text(item.get("content").unwrap_or(&Value::Null));
        let action = &mut pass.actions[*idx];
        action.failed = failed;
        let seen = url_in(&text).or_else(|| {
            // REST create returns just the number (e.g. with -q '.number')
            let number = text.split_whitespace().next()?.parse::<u64>().ok()?;
            api_repo.as_ref().map(|r| format!("https://github.com/{r}/issues/{number}"))
        });
        // on a line with several commands the output may name another issue: a link built
        // from the command itself wins
        if action.url.is_none() {
            action.url = seen;
        }
    }
}

fn apply_result(event: &Value, pass: &mut Pass) {
    pass.finished = true;
    pass.is_error = event.get("is_error").and_then(Value::as_bool).unwrap_or(false);
    pass.summary = event.get("result").and_then(Value::as_str).map(str::trim).map(String::from);
    pass.duration_min = event.get("duration_ms").and_then(Value::as_f64).map(|ms| ms / 60_000.0);
    pass.turns = event.get("num_turns").and_then(Value::as_u64);
    pass.cost_usd = event.get("total_cost_usd").and_then(Value::as_f64);
}

#[cfg(test)]
#[path = "activity_tests.rs"]
mod tests;
