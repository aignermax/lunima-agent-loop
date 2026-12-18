//! Uses a local bare repository as "origin" (no network, no GitHub).
use super::*;

fn sh(dir: &Path, args: &[&str]) -> String {
    run_git(Some(dir), args, false).unwrap_or_else(|e| panic!("{e}"))
}

/// origin (bare) with branches main + dev, and a clone of it.
fn setup() -> (tempfile::TempDir, RepoClone) {
    let tmp = tempfile::tempdir().unwrap();
    let origin = tmp.path().join("origin.git");
    let seed = tmp.path().join("seed");
    run_git(None, &["init", "-q", "--bare", "-b", "main", &origin.display().to_string()], false).unwrap();
    run_git(None, &["clone", "-q", &origin.display().to_string(), &seed.display().to_string()], false).unwrap();
    std::fs::write(seed.join("a.txt"), "1").unwrap();
    sh(&seed, &["add", "-A"]);
    sh(&seed, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "-m", "init"]);
    sh(&seed, &["push", "-q", "origin", "main"]);
    sh(&seed, &["push", "-q", "origin", "main:dev"]);
    let dir = tmp.path().join("clone");
    run_git(None, &["clone", "-q", &origin.display().to_string(), &dir.display().to_string()], false).unwrap();
    let c = RepoClone { dir, repo: "o/r".into() };
    c.git(&["fetch", "-q", "origin"]).unwrap();
    (tmp, c)
}

#[test]
fn working_branch_prefers_dev() {
    let (_t, c) = setup();
    assert_eq!(c.working_branch("main", "dev"), "dev");
    assert_eq!(c.working_branch("main", "integration"), "main");
    assert!(!c.remote_branch_exists("nope"));
}

#[test]
fn strictly_behind_means_an_outgrown_snapshot() {
    let (tmp, c) = setup();
    assert!(!c.is_strictly_behind("dev", "main"), "equal branches");
    assert!(!c.is_strictly_behind("main", "main"));
    commit_on_origin(tmp.path(), &c, "main", "main", "m.txt");
    assert!(c.is_strictly_behind("dev", "main"));
    assert!(!c.is_strictly_behind("main", "dev"));
    commit_on_origin(tmp.path(), &c, "dev", "dev", "d.txt");
    assert!(!c.is_strictly_behind("dev", "main"), "a dev with commits of its own is live");
}

/// Merges `from` (an origin branch) into origin's `into` with a merge commit.
fn merge_on_origin(tmp: &Path, c: &RepoClone, from: &str, into: &str) {
    let seed = tmp.join("seed");
    sh(&seed, &["fetch", "-q", "origin"]);
    sh(&seed, &["checkout", "-q", "-B", into, &format!("origin/{into}")]);
    sh(&seed, &["-c", "user.name=t", "-c", "user.email=t@t", "merge", "-q", "--no-ff", "-m", &format!("merge {from}"), &format!("origin/{from}")]);
    sh(&seed, &["push", "-q", "origin", into]);
    c.git(&["fetch", "-q", "origin"]).unwrap();
}

fn commit_on_origin(tmp: &Path, c: &RepoClone, branch: &str, base: &str, file: &str) {
    let seed = tmp.join("seed");
    sh(&seed, &["fetch", "-q", "origin"]);
    sh(&seed, &["checkout", "-q", "-B", branch, &format!("origin/{base}")]);
    std::fs::write(seed.join(file), file).unwrap();
    sh(&seed, &["add", "-A"]);
    sh(&seed, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "-m", file]);
    sh(&seed, &["push", "-q", "origin", branch]);
    c.git(&["fetch", "-q", "origin"]).unwrap();
}

#[test]
fn git_flow_dev_outgrown_by_its_release_merges_is_live() {
    let (tmp, c) = setup();
    commit_on_origin(tmp.path(), &c, "dev", "dev", "feature.txt");
    merge_on_origin(tmp.path(), &c, "dev", "main");
    commit_on_origin(tmp.path(), &c, "main", "main", "version-bump.txt");
    assert!(c.is_strictly_behind("dev", "main"));
    assert!(!c.is_bypassed("dev", "main"), "release merges and CI commits keep dev the way in");
}

#[test]
fn dev_is_bypassed_once_features_merge_straight_into_main() {
    let (tmp, c) = setup();
    commit_on_origin(tmp.path(), &c, "feat/x", "main", "x.txt");
    merge_on_origin(tmp.path(), &c, "feat/x", "main");
    assert!(c.is_bypassed("dev", "main"));
    assert!(!c.is_bypassed("main", "main"));
}

#[test]
fn worktree_commit_push_and_reuse() {
    let (tmp, c) = setup();
    let wt = tmp.path().join("wt").join("agent_issue-7");
    let path = c.worktree(&wt, "agent/issue-7", "dev").unwrap();
    std::fs::write(path.join("b.txt"), "new").unwrap();
    assert_eq!(commit_and_push(&path, "agent/issue-7", "Agent: implement #7").unwrap(), Pushed::Yes);
    assert_eq!(commit_and_push(&path, "agent/issue-7", "again").unwrap(), Pushed::Nothing);
    // uncommitted work in an existing worktree survives a second `worktree` call
    std::fs::write(path.join("wip.txt"), "unfinished").unwrap();
    let again = c.worktree(&wt, "agent/issue-7", "dev").unwrap();
    assert!(again.join("wip.txt").exists());
    c.remove_worktree(&wt).unwrap();
    assert!(!wt.exists());
}

#[test]
fn idle_worktrees_are_found_with_what_they_still_hold() {
    let (tmp, c) = setup();
    let root = tmp.path().join("wt");
    let idle = c.worktree(&root.join("idle"), "agent/issue-1", "dev").unwrap();
    let untracked = c.worktree(&root.join("untracked"), "agent/issue-4", "dev").unwrap();
    std::fs::write(untracked.join("new.rs"), "never committed").unwrap();
    let changed = c.worktree(&root.join("changed"), "agent/issue-2", "dev").unwrap();
    std::fs::write(changed.join("a.txt"), "edited, not committed").unwrap();
    sh(&c.dir, &["worktree", "add", "--detach", &root.join("detached").display().to_string(), "origin/dev"]);
    let outside = c.worktree(&tmp.path().join("elsewhere"), "agent/issue-3", "dev").unwrap();
    let future = std::time::SystemTime::now() + std::time::Duration::from_secs(60);
    let found = c.idle_worktrees(&root, future);
    let names: Vec<_> = found.iter().map(|w| (w.path.file_name().unwrap().to_string_lossy().to_string(), w.branch.clone(), w.dirty)).collect();
    let expect = |n: &str, b: Option<&str>, d: bool| (n.to_string(), b.map(str::to_string), d);
    let mut names = names;
    names.sort();
    assert_eq!(names, vec![expect("changed", Some("agent/issue-2"), true), expect("detached", None, false), expect("idle", Some("agent/issue-1"), false), expect("untracked", Some("agent/issue-4"), true)], "only below root, the clone itself never");
    assert!(c.idle_worktrees(&root, std::time::SystemTime::now() - std::time::Duration::from_secs(3600)).is_empty(), "used within the hour: kept");
    c.remove_worktree(&idle).unwrap();
    assert!(!idle.exists());
    let back = c.worktree(&root.join("idle"), "agent/issue-1", "dev").unwrap();
    assert!(back.join("a.txt").exists(), "the branch survives and comes back");
    assert!(outside.exists());
}

#[test]
fn changes_left_in_a_worktree_are_stashed_in_the_clone_before_it_goes() {
    let (tmp, c) = setup();
    let wt = c.worktree(&tmp.path().join("wt").join("left"), "agent/issue-9", "dev").unwrap();
    std::fs::write(wt.join("a.txt"), "edited, not committed").unwrap();
    std::fs::write(wt.join("new.rs"), "never committed").unwrap();
    let message = c.stash_changes(&wt).unwrap();
    assert_eq!(c.stash_changes(&wt).unwrap(), message, "a retry adds no second stash");
    assert_eq!(sh(&c.dir, &["stash", "list"]).lines().count(), 1);
    c.remove_worktree(&wt).unwrap();
    assert!(sh(&c.dir, &["stash", "list"]).contains(&message));
    assert!(sh(&c.dir, &["stash", "show", "--include-untracked", "--name-only", "stash@{0}"]).contains("new.rs"));
}

#[test]
fn half_removed_worktrees_and_stray_folders_are_orphans_clones_are_not() {
    let (tmp, c) = setup();
    let root = tmp.path().join("wt");
    let live = c.worktree(&root.join("live"), "agent/issue-1", "dev").unwrap();
    let half = c.worktree(&root.join("half"), "agent/issue-2", "dev").unwrap();
    // what a removal that stopped on a locked file leaves: git forgot it, files remain
    sh(&c.dir, &["worktree", "remove", "--force", &half.display().to_string()]);
    std::fs::create_dir_all(half.join(".codegraph")).unwrap();
    std::fs::write(half.join(".git"), format!("gitdir: {}", c.dir.join(".git/worktrees/half").display())).unwrap();
    std::fs::create_dir_all(root.join("stray").join("build")).unwrap();
    std::fs::create_dir_all(root.join("a-clone").join(".git")).unwrap();
    // git's relative form (worktree.useRelativePaths) of a live worktree
    let relative = c.worktree(&root.join("relative"), "agent/issue-5", "dev").unwrap();
    std::fs::write(relative.join(".git"), "gitdir: ../../clone/.git/worktrees/relative").unwrap();
    assert!(relative.join("../../clone/.git/worktrees/relative").is_dir(), "test setup: the relative path is right");
    let later = std::time::SystemTime::now() + std::time::Duration::from_secs(60);
    let names: Vec<_> = orphan_worktree_dirs(&root, later).iter().map(|p| p.file_name().unwrap().to_string_lossy().to_string()).collect();
    assert_eq!(names, vec!["half", "stray"]);
    assert!(orphan_worktree_dirs(&root, std::time::SystemTime::now() - std::time::Duration::from_secs(3600)).is_empty(), "touched within the hour: kept");
    // the usual leftover: the locked index folder only, `.git` already gone
    std::fs::remove_file(half.join(".git")).unwrap();
    let again = c.worktree(&half, "agent/issue-2", "dev").unwrap();
    assert!(again.join("a.txt").exists() && !again.join(".codegraph").exists(), "the same issue gets a fresh worktree in place of the debris");
    remove_dir_forcefully(&root.join("stray")).unwrap();
    assert!(!root.join("stray").exists() && live.exists());
}

#[test]
fn worktree_starts_from_origin_when_the_local_branch_is_stale() {
    let (tmp, c) = setup();
    let wt = tmp.path().join("wt").join("one");
    let path = c.worktree(&wt, "agent/issue-8", "dev").unwrap();
    std::fs::write(path.join("a.txt"), "mine").unwrap();
    commit_and_push(&path, "agent/issue-8", "first").unwrap();
    c.remove_worktree(&wt).unwrap();
    // another machine pushes on top
    let other = tmp.path().join("other");
    run_git(None, &["clone", "-q", "-b", "agent/issue-8", &tmp.path().join("origin.git").display().to_string(), &other.display().to_string()], false).unwrap();
    std::fs::write(other.join("c.txt"), "theirs").unwrap();
    commit_and_push(&other, "agent/issue-8", "second").unwrap();
    c.fetch().unwrap();
    let again = c.worktree(&tmp.path().join("wt").join("two"), "agent/issue-8", "dev").unwrap();
    assert!(again.join("c.txt").exists(), "worktree must contain the other machine's commit");
    // a kept worktree that fell behind follows origin when reused
    std::fs::write(other.join("d.txt"), "more").unwrap();
    commit_and_push(&other, "agent/issue-8", "third").unwrap();
    c.fetch().unwrap();
    let reused = c.worktree(&tmp.path().join("wt").join("two"), "agent/issue-8", "dev").unwrap();
    assert!(reused.join("d.txt").exists());
}

#[test]
fn reset_to_remote_discards_local_changes() {
    let (_t, c) = setup();
    std::fs::write(c.dir.join("junk.txt"), "x").unwrap();
    c.reset_to_remote("dev").unwrap();
    assert!(!c.dir.join("junk.txt").exists());
    assert_eq!(c.git(&["rev-parse", "--abbrev-ref", "HEAD"]).unwrap().trim(), "dev");
}

#[test]
fn remote_url_has_no_token() {
    assert_eq!(remote_url("Akhetonics/khepri"), "https://github.com/Akhetonics/khepri.git");
}

#[cfg(unix)]
#[test]
fn a_push_the_server_refuses_keeps_its_reason() {
    use std::os::unix::fs::PermissionsExt;
    let (tmp, c) = setup();
    let hook = tmp.path().join("origin.git").join("hooks").join("pre-receive");
    std::fs::write(&hook, "#!/bin/sh\necho 'refusing to allow an OAuth App to create or update workflow `.github/workflows/ci.yml` without `workflow` scope' >&2\nexit 1\n").unwrap();
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    let wt = c.worktree(&tmp.path().join("wt").join("ci"), "agent/issue-56", "dev").unwrap();
    std::fs::write(wt.join("ci.yml"), "jobs: {}").unwrap();
    let err = commit_and_push(&wt, "agent/issue-56", "Agent: CI").unwrap_err();
    assert!(err.contains("[remote rejected]") && err.contains("gh auth refresh -h github.com -s workflow"), "{err}");
    assert!(!err.contains("couldn't find remote ref"));
}
