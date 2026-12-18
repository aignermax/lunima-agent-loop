//! What the Control Center shows of GitHub (fetched by `sys::github` through `gh`).

use serde::Deserialize;

#[derive(Debug, Clone, Deserialize)]
pub struct Label {
    pub name: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Issue {
    pub number: u64,
    pub title: String,
    pub state: String,
    pub url: String,
    pub created_at: String,
    #[serde(default)]
    pub labels: Vec<Label>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequest {
    pub number: u64,
    pub title: String,
    pub url: String,
    pub created_at: String,
    pub base_ref_name: String,
    #[serde(default)]
    pub is_draft: bool,
    #[serde(default)]
    pub labels: Vec<Label>,
}

#[derive(Debug, Clone)]
pub struct GithubData {
    pub recent_issues: Vec<Issue>,
    pub open_prs: Vec<PullRequest>,
    /// open issues that carry the needs-human label (any age); Err when that query failed
    pub needs_human: Result<Vec<Issue>, String>,
}

impl Default for GithubData {
    fn default() -> Self {
        Self { recent_issues: Vec::new(), open_prs: Vec::new(), needs_human: Ok(Vec::new()) }
    }
}

impl Issue {
    pub fn has_label(&self, name: &str) -> bool {
        self.labels.iter().any(|l| l.name.eq_ignore_ascii_case(name))
    }
}

impl PullRequest {
    pub fn has_label(&self, name: &str) -> bool {
        self.labels.iter().any(|l| l.name.eq_ignore_ascii_case(name))
    }
}
