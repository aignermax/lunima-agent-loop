//! What changed since the Product Owner's last pass, and which agent PRs wait for a merge.
//!
//! A full pass costs a long session; one over an unchanged backlog only repeats the last one.
//! The fingerprint covers what a pass acts on: open agent PRs (number, head, labels) and open
//! task issues (number, title, labels). FNV-1a, so the stored value survives toolchain updates.

use team_core::gh::{Issue, PullRequest};

fn fnv1a(text: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in text.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

fn sorted_labels(labels: &[team_core::gh::Label]) -> String {
    let mut names: Vec<&str> = labels.iter().map(|l| l.name.as_str()).collect();
    names.sort_unstable();
    names.join(",")
}

/// The backlog as the PO sees it, independent of the order GitHub lists it in.
pub fn fingerprint(prs: &[PullRequest], issues: &[Issue]) -> String {
    let mut lines: Vec<String> = prs.iter().map(|p| format!("pr {} {} {}", p.number, p.head.sha, sorted_labels(&p.labels))).collect();
    lines.extend(issues.iter().map(|i| format!("issue {} {} {}", i.number, i.title, sorted_labels(&i.labels))));
    lines.sort();
    fnv1a(&lines.join("\n"))
}

/// `number@head`: one merge check per PR head.
pub fn head_key(pr: &PullRequest) -> String {
    format!("{}@{}", pr.number, pr.head.sha)
}

/// Agent PRs QA passed that no merge pass has looked at in this head and that nobody blocked.
pub fn ready_for_merge<'a>(prs: &'a [PullRequest], qa_passed: &str, blocked: &str, handled: &[String]) -> Vec<&'a PullRequest> {
    prs.iter().filter(|p| p.has_label(qa_passed) && !p.has_label(blocked) && !p.draft && !handled.contains(&head_key(p))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::pr;

    #[test]
    fn the_fingerprint_follows_heads_and_labels_not_the_order() {
        let a = pr(1, "Agent: a", "agent/a", &["agent-pr"]);
        let b = pr(2, "Agent: b", "agent/b", &["agent-pr", "qa-passed"]);
        let fp = fingerprint(&[a.clone(), b.clone()], &[]);
        assert_eq!(fp, fingerprint(&[b.clone(), a.clone()], &[]), "order does not matter");
        let mut moved = a.clone();
        moved.head.sha = "new-head".into();
        assert_ne!(fp, fingerprint(&[moved, b.clone()], &[]), "a push is a change");
        let mut relabeled = b.clone();
        relabeled.labels.pop();
        assert_ne!(fp, fingerprint(&[a, relabeled], &[]), "a label is a change");
        assert_eq!(fnv1a(""), "cbf29ce484222325", "stable across toolchains");
    }

    #[test]
    fn only_new_qa_passed_heads_wait_for_a_merge() {
        let passed = pr(1, "Agent: a", "agent/a", &["agent-pr", "qa-passed"]);
        let blocked = pr(2, "Agent: b", "agent/b", &["agent-pr", "qa-passed", "needs-human"]);
        let pending = pr(3, "Agent: c", "agent/c", &["agent-pr"]);
        let prs = [passed.clone(), blocked, pending];
        let ready = ready_for_merge(&prs, "qa-passed", "needs-human", &[]);
        assert_eq!(ready.iter().map(|p| p.number).collect::<Vec<_>>(), vec![1]);
        assert!(ready_for_merge(&prs, "qa-passed", "needs-human", &[head_key(&passed)]).is_empty(), "this head was checked");
    }
}
