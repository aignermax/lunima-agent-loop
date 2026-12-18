//! Live view on GitHub through the `gh` CLI (uses the machine's existing login).

use super::{hidden, run};
pub use crate::core::github::{GithubData, Issue};

fn gh(args: &[&str]) -> Result<String, String> {
    let mut cmd = hidden("gh");
    cmd.args(args);
    run(cmd)
}

/// Newest issues (any state), open PRs and open issues labelled `needs_human` of the repo.
pub fn fetch(repo: &str, needs_human: &str) -> Result<GithubData, String> {
    let issues = gh(&["issue", "list", "--repo", repo, "--state", "all", "--limit", "40", "--json", "number,title,state,url,createdAt,labels"])?;
    let prs = gh(&["pr", "list", "--repo", repo, "--state", "open", "--limit", "40", "--json", "number,title,url,createdAt,baseRefName,isDraft,labels"])?;
    let mut recent_issues: Vec<Issue> = serde_json::from_str(&issues).map_err(|e| format!("gh issue list: {e}"))?;
    recent_issues.sort_by(|a, b| b.created_at.cmp(&a.created_at));
    let open_prs = serde_json::from_str(&prs).map_err(|e| format!("gh pr list: {e}"))?;
    // optional: without it the other lists still show; the overview says the list is missing
    let needs_human = gh(&["issue", "list", "--repo", repo, "--state", "open", "--label", needs_human, "--limit", "30", "--json", "number,title,state,url,createdAt,labels"])
        .and_then(|json| serde_json::from_str(&json).map_err(|e| format!("gh issue list --label: {e}")));
    Ok(GithubData { recent_issues, open_prs, needs_human })
}

/// A file from the repo's default branch, raw (e.g. `.agent.toml`).
pub fn fetch_raw(repo: &str, path: &str) -> Result<String, String> {
    gh(&["api", "-H", "Accept: application/vnd.github.raw", &format!("repos/{repo}/contents/{path}")])
}

/// `gh auth status` — Ok when logged in.
pub fn auth_status() -> Result<(), String> {
    gh(&["auth", "status"]).map(|_| ()).map_err(|e| e.lines().next().unwrap_or("gh nicht angemeldet").to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_gh_issue_json() {
        let json = r#"[{"number":1480,"title":"A","state":"OPEN","url":"u","createdAt":"2026-10-09T07:00:00Z","labels":[{"id":"x","name":"agent-task","color":"c"}]}]"#;
        let issues: Vec<Issue> = serde_json::from_str(json).unwrap();
        assert!(issues[0].has_label("Agent-Task"));
    }
}
