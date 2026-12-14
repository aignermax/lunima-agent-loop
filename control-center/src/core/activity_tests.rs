use super::*;

fn tool_use(id: &str, cmd: &str) -> String {
    serde_json::json!({"type": "assistant", "message": {"content": [
        {"type": "tool_use", "id": id, "name": "Bash", "input": {"command": cmd}}
    ]}})
    .to_string()
}

fn tool_result(id: &str, text: &str, is_error: bool) -> String {
    serde_json::json!({"type": "user", "message": {"content": [
        {"type": "tool_result", "tool_use_id": id, "content": text, "is_error": is_error}
    ]}})
    .to_string()
}

fn log(lines: &[String]) -> String {
    lines.join("\n")
}

#[test]
fn issue_creation_gets_title_and_url() {
    let pass = parse_pass(&log(&[
        r#"{"type":"system","subtype":"init","model":"claude-opus-5-5"}"#.to_string(),
        tool_use("t1", r#"gh issue create --repo aignermax/Lunima --title "Fix MMI overlap" --body-file x.md"#),
        tool_result("t1", "https://github.com/aignermax/Lunima/issues/1480\n", false),
    ]));
    assert_eq!(pass.model.as_deref(), Some("claude-opus-5-5"));
    assert_eq!(pass.actions.len(), 1);
    let a = &pass.actions[0];
    assert_eq!(a.kind, ActionKind::IssueCreated);
    assert_eq!(a.text, "Fix MMI overlap");
    assert_eq!(a.url.as_deref(), Some("https://github.com/aignermax/Lunima/issues/1480"));
}

#[test]
fn merges_labels_and_closes_are_recognised() {
    let pass = parse_pass(&log(&[
        tool_use("a", "gh pr merge 1466 --repo aignermax/Lunima --squash"),
        tool_use("b", r#"gh api repos/aignermax/Lunima/issues/1470/labels -X POST -f "labels[]=agent-task""#),
        tool_use("c", "gh issue close 1468 --repo aignermax/Lunima --comment done"),
        tool_use("d", "gh pr edit 1471 --base dev"),
        tool_use("e", "git status"),
    ]));
    let kinds: Vec<_> = pass.actions.iter().map(|a| a.kind).collect();
    assert_eq!(kinds, [ActionKind::PrMerged, ActionKind::LabelAdded, ActionKind::IssueClosed, ActionKind::PrRetargeted]);
    assert_eq!(pass.actions[0].text, "#1466");
    assert_eq!(pass.actions[1].text, "#1470 → agent-task");
}

#[test]
fn rest_api_issue_creation_is_recognised_with_link() {
    let cmd = r#"cat > /c/tmp/i.md <<'EOF'
body mentions gh pr merge 1 but is only text
EOF
gh api repos/aignermax/Lunima/issues -X POST -f title="ISA playground: recognize the ACC" -F body=@/c/tmp/i.md -f "labels[]=agent-task" -q '.number+0|tostring'"#;
    let pass = parse_pass(&log(&[tool_use("r", cmd), tool_result("r", "1479\nShell cwd was reset", false)]));
    assert_eq!(pass.actions.len(), 1);
    let a = &pass.actions[0];
    assert_eq!(a.kind, ActionKind::IssueCreated);
    assert_eq!(a.text, "ISA playground: recognize the ACC");
    assert_eq!(a.url.as_deref(), Some("https://github.com/aignermax/Lunima/issues/1479"));
}

#[test]
fn rest_creation_variants() {
    let quoted_pair = r#"gh api repos/o/r/issues -X POST -f "title=Two words here" -f body=x"#;
    let method_first = r#"gh api --method POST repos/o/r/issues -f title='Single quoted'"#;
    for (cmd, title) in [(quoted_pair, "Two words here"), (method_first, "Single quoted")] {
        let pass = parse_pass(&tool_use("c", cmd));
        assert_eq!(pass.actions[0].kind, ActionKind::IssueCreated, "{cmd}");
        assert_eq!(pass.actions[0].text, title);
    }
}

#[test]
fn a_get_listing_next_to_a_label_post_is_not_a_creation() {
    let cmd = r#"gh api repos/o/r/issues --jq '.[].number'; gh api repos/o/r/issues/5/labels -X POST -f "labels[]=x""#;
    let pass = parse_pass(&tool_use("g", cmd));
    assert_eq!(pass.actions.len(), 1);
    assert_eq!(pass.actions[0].kind, ActionKind::LabelAdded);
}

#[test]
fn rest_labels_on_existing_issue_are_not_creations() {
    let pass = parse_pass(&tool_use("l", r#"gh api repos/o/r/issues/12/labels -X POST -f "labels[]=x""#));
    assert_eq!(pass.actions[0].kind, ActionKind::LabelAdded);
}

#[test]
fn failed_tool_call_is_marked() {
    let pass = parse_pass(&log(&[
        tool_use("x", "gh issue edit 5 --add-label agent-task && gh pr merge 7"),
        tool_result("x", "GraphQL: missing read:org", true),
    ]));
    assert!(pass.actions[0].failed);
    assert_eq!(pass.tool_errors, 1);
}

#[test]
fn auth_failure_result_is_an_error_pass() {
    let pass = parse_pass(&log(&[
        "[stderr] something".to_string(),
        r#"{"type":"result","is_error":true,"result":"Failed to authenticate: OAuth session expired","duration_ms":237,"num_turns":1}"#.to_string(),
    ]));
    assert!(pass.finished);
    assert!(pass.is_error);
    assert!(pass.summary.unwrap().contains("OAuth session expired"));
}

#[test]
fn unfinished_log_is_not_finished() {
    let pass = parse_pass(&tool_use("t", "gh issue create --title 'A'"));
    assert!(!pass.finished);
    assert_eq!(pass.actions[0].text, "A");
}

#[test]
fn merges_and_comments_link_to_their_pr_even_without_url_output() {
    let pass = parse_pass(&log(&[
        tool_use("a", "gh pr merge 18 --repo aignermax/Lunima --squash --admin; gh pr view 1802 --repo aignermax/Lunima"),
        tool_result("a", "see https://github.com/aignermax/Lunima/pull/1802 next", false),
        tool_use("b", "gh issue comment 882 -R aignermax/Lunima --body-file x.md"),
        tool_result("b", "https://github.com/aignermax/Lunima/issues/882#issuecomment-1\n", false),
        tool_use("c", "gh pr merge 1500 --squash"),
        tool_result("c", "", false),
    ]));
    let urls: Vec<_> = pass.actions.iter().map(|a| a.url.as_deref()).collect();
    assert_eq!(urls, [Some("https://github.com/aignermax/Lunima/pull/18"), Some("https://github.com/aignermax/Lunima/issues/882"), None]);
    let merge = &pass.actions[2];
    assert_eq!(merge.number(), Some(1500));
    assert_eq!(merge.link("o/r").as_deref(), Some("https://github.com/o/r/pull/1500"));
    assert_eq!(merge.link(""), None);
}

#[test]
fn the_repo_comes_from_the_recognised_command_only() {
    let pass = parse_pass(&log(&[
        tool_use("a", "gh pr merge 1500 --squash && gh issue comment 7 --repo other/x"),
        tool_use("b", "cp -R dist/foo out; gh pr merge 9 --squash"),
        tool_use("c", r#"gh api repos/o/labels-repo/issues/5/labels -X POST -f "labels[]=agent-task""#),
    ]));
    let urls: Vec<_> = pass.actions.iter().map(|a| a.url.as_deref()).collect();
    assert_eq!(urls, [None, None, Some("https://github.com/o/labels-repo/issues/5")]);
}
