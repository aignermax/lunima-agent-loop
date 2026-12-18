//! git for clones, worktrees, commit and push. Network operations authenticate through
//! `gh auth git-credential` (the user's gh login) — no token in `.git/config` (the Python
//! agent embedded it in the remote URL), no credential pop-ups on Windows. Output is forced
//! to English (`LC_ALL=C`) because push errors are matched by text.

use crate::proc::{command, run};
use std::path::{Path, PathBuf};
use std::time::Duration;

const LOCAL: Duration = Duration::from_secs(120);
const NETWORK: Duration = Duration::from_secs(600);

fn git(dir: Option<&Path>, network: bool) -> std::process::Command {
    let mut cmd = command("git");
    if network {
        // empty helper first resets inherited helpers (e.g. Git Credential Manager)
        cmd.args(["-c", "credential.helper=", "-c", "credential.helper=!gh auth git-credential"]);
    }
    if let Some(d) = dir {
        cmd.arg("-C").arg(d);
    }
    cmd.env("GIT_TERMINAL_PROMPT", "0").env("GCM_INTERACTIVE", "never").env("LC_ALL", "C").env("LANG", "C");
    cmd
}

/// Runs git; Ok(stdout) or Err(stderr).
pub fn run_git(dir: Option<&Path>, args: &[&str], network: bool) -> Result<String, String> {
    let mut cmd = git(dir, network);
    cmd.args(args);
    let timeout = if network { NETWORK } else { LOCAL };
    run(cmd, None, timeout).map_err(|e| format!("git: {e}"))?.into_result().map_err(|e| format!("git {}: {e}", args.join(" ")))
}

pub fn remote_url(repo: &str) -> String {
    format!("https://github.com/{repo}.git")
}

/// A role's own clone of a repository.
#[derive(Debug, Clone)]
pub struct RepoClone {
    pub dir: PathBuf,
    pub repo: String,
}

impl RepoClone {
    /// Clones if missing, then fetches. Never touches a working tree that isn't ours to reset.
    pub fn ensure(dir: &Path, repo: &str) -> Result<Self, String> {
        Self::ensure_from(dir, repo, &remote_url(repo))
    }

    /// `ensure` with an explicit clone URL (tests use a local bare repository).
    pub fn ensure_from(dir: &Path, repo: &str, url: &str) -> Result<Self, String> {
        if !dir.join(".git").exists() {
            if let Some(parent) = dir.parent() {
                std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            run_git(None, &["-c", "core.longpaths=true", "clone", url, &dir.display().to_string()], true)?;
            let _ = run_git(Some(dir), &["config", "core.longpaths", "true"], false);
        }
        let c = Self { dir: dir.to_path_buf(), repo: repo.to_string() };
        c.fetch()?;
        Ok(c)
    }

    pub fn git(&self, args: &[&str]) -> Result<String, String> {
        run_git(Some(&self.dir), args, false)
    }

    pub fn git_net(&self, args: &[&str]) -> Result<String, String> {
        run_git(Some(&self.dir), args, true)
    }

    pub fn fetch(&self) -> Result<(), String> {
        self.git_net(&["fetch", "--prune", "origin"]).map(|_| ())
    }

    pub fn remote_branch_exists(&self, branch: &str) -> bool {
        self.git(&["rev-parse", "--verify", "--quiet", &format!("refs/remotes/origin/{branch}")]).is_ok()
    }

    /// The integration branch (e.g. `dev`, see `TeamConfig::integration_branch`) when it
    /// exists on origin, else the default branch.
    pub fn working_branch(&self, default_branch: &str, integration: &str) -> String {
        if !integration.is_empty() && self.remote_branch_exists(integration) { integration.into() } else { default_branch.into() }
    }

    /// `branch` on origin is an old snapshot of `base`: everything on it is already in
    /// `base`, and `base` has moved on.
    pub fn is_strictly_behind(&self, branch: &str, base: &str) -> bool {
        let (b, d) = (format!("origin/{branch}"), format!("origin/{base}"));
        self.is_ancestor(&b, &d) && !self.is_ancestor(&d, &b)
    }

    /// `branch` on origin is abandoned: it has nothing of its own, and `base` took merges that
    /// did not come through it. Release merges of `branch` and CI commits on `base` alone keep
    /// it alive (git flow). Squash merges leave no trace, so such a repo is never judged.
    pub fn is_bypassed(&self, branch: &str, base: &str) -> bool {
        if !self.is_strictly_behind(branch, base) {
            return false;
        }
        let (b, d) = (format!("origin/{branch}"), format!("origin/{base}"));
        let (Ok(merges), Ok(on_branch)) = (self.git(&["rev-list", "--merges", "--parents", &format!("{b}..{d}")]), self.git(&["rev-list", &b])) else {
            return false;
        };
        let on_branch: std::collections::HashSet<&str> = on_branch.lines().collect();
        merges.lines().any(|l| l.split_whitespace().skip(2).any(|p| !on_branch.contains(p)))
    }

    fn is_ancestor(&self, a: &str, b: &str) -> bool {
        self.git(&["merge-base", "--is-ancestor", a, b]).is_ok()
    }

    /// Checks out `branch` exactly as on origin, discarding local state (role clones only).
    pub fn reset_to_remote(&self, branch: &str) -> Result<(), String> {
        self.git_net(&["fetch", "origin", &format!("+refs/heads/{branch}:refs/remotes/origin/{branch}")])?;
        self.git(&["checkout", "-B", branch, &format!("origin/{branch}")])?;
        self.git(&["reset", "--hard", &format!("origin/{branch}")])?;
        self.git(&["clean", "-fdx"]).map(|_| ())
    }

    /// Linked worktree for `branch` at `path`; created from `base` if the branch is new.
    /// An existing worktree is reused **as is** (uncommitted work of a previous session stays).
    pub fn worktree(&self, path: &Path, branch: &str, base: &str) -> Result<PathBuf, String> {
        if path.exists() && is_orphan(path) {
            // what a removal that stopped on a locked file left behind (often without `.git`)
            remove_dir_forcefully(path)?;
        }
        if path.join(".git").exists() {
            self.refresh_worktree(path, branch)?;
            return Ok(path.to_path_buf());
        }
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let p = path.display().to_string();
        let local = self.git(&["rev-parse", "--verify", "--quiet", &format!("refs/heads/{branch}")]).is_ok();
        let remote = format!("origin/{branch}");
        if local && self.remote_branch_exists(branch) && self.is_ancestor(branch, &remote) {
            // another machine (QA fix, PR feedback) pushed since — start from origin
            self.git(&["worktree", "add", "-B", branch, &p, &remote])?;
        } else if local {
            // ahead of / diverged from origin: keep the unpushed commits
            self.git(&["worktree", "add", &p, branch])?;
        } else if self.remote_branch_exists(branch) {
            self.git(&["worktree", "add", "-b", branch, &p, &format!("origin/{branch}")])?;
        } else {
            self.git(&["worktree", "add", "-b", branch, &p, &format!("origin/{base}")])?;
        }
        Ok(path.to_path_buf())
    }

    /// A reused worktree that is strictly behind `origin/<branch>` (another machine pushed
    /// since) is moved to origin; its leftovers are stale. Ahead/diverged stays untouched.
    fn refresh_worktree(&self, path: &Path, branch: &str) -> Result<(), String> {
        if !self.remote_branch_exists(branch) {
            return Ok(());
        }
        let g = |a: &[&str]| run_git(Some(path), a, false);
        let head = g(&["rev-parse", "HEAD"])?;
        let remote = g(&["rev-parse", &format!("origin/{branch}")])?;
        if head.trim() == remote.trim() || g(&["merge-base", "--is-ancestor", "HEAD", &format!("origin/{branch}")]).is_err() {
            return Ok(());
        }
        g(&["reset", "-q", "--hard", &format!("origin/{branch}")])?;
        g(&["clean", "-fdq"]).map(|_| ())
    }

    /// Worktrees of this clone below `root` that nobody touched since `idle_since` (their
    /// index: every git command in them updates it), also detached ones a session made
    /// itself. `dirty` marks uncommitted changes to tracked files or new files (ignored build
    /// output does not count). The agent commits everything it keeps after each session, so
    /// what is left in an idle worktree is debris of a crash or a closed PR; the local branch
    /// survives the worktree, and `worktree` builds it again from there.
    pub fn idle_worktrees(&self, root: &Path, idle_since: std::time::SystemTime) -> Vec<IdleWorktree> {
        let Ok(list) = self.git(&["worktree", "list", "--porcelain"]) else { return Vec::new() };
        let Ok(root) = std::fs::canonicalize(root) else { return Vec::new() };
        let mut out = Vec::new();
        for block in list.split("\n\n") {
            let field = |k: &str| block.lines().find_map(|l| l.strip_prefix(k)).map(str::to_string);
            let Some(path) = field("worktree ") else { continue };
            let path = PathBuf::from(path);
            if !std::fs::canonicalize(&path).is_ok_and(|p| p.starts_with(&root) && p != root) {
                continue;
            }
            let Some(used) = last_used(&path) else { continue };
            if used > idle_since {
                continue;
            }
            let dirty = !run_git(Some(&path), &["status", "--porcelain"], false).is_ok_and(|s| s.trim().is_empty());
            out.push(IdleWorktree { path, branch: field("branch refs/heads/"), used, dirty });
        }
        out
    }

    /// Keeps the uncommitted changes of a worktree before it goes: a stash in the clone
    /// (`git stash list` there; it survives the worktree). Returns the stash message.
    pub fn stash_changes(&self, wt: &Path) -> Result<String, String> {
        let name = wt.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let message = format!("agent: left in worktree {name}");
        // an earlier attempt saved them already and only failed to clean up (a locked file)
        if self.git(&["stash", "list"]).is_ok_and(|list| list.lines().any(|l| l.ends_with(&message))) {
            return Ok(message);
        }
        // the stash commit needs an author even where no git identity is configured
        run_git(Some(wt), &["-c", "user.name=lunima-team", "-c", "user.email=lunima-team@localhost", "stash", "push", "--include-untracked", "-m", &message], false)?;
        Ok(message)
    }

    /// Removes a worktree (Windows: clears read-only files git leaves under .git/objects).
    pub fn remove_worktree(&self, path: &Path) -> Result<(), String> {
        if !path.exists() {
            return Ok(());
        }
        if self.git(&["worktree", "remove", "--force", &path.display().to_string()]).is_err() {
            // a file may still be open (e.g. the CodeGraph daemon idles for minutes after a
            // session): what is left is found again by `orphan_worktree_dirs`
            let removed = remove_dir_forcefully(path);
            let _ = self.git(&["worktree", "prune"]);
            removed?;
        }
        Ok(())
    }
}

/// An idle worktree (see `RepoClone::idle_worktrees`).
#[derive(Debug, Clone, PartialEq)]
pub struct IdleWorktree {
    pub path: PathBuf,
    /// `None` for a detached checkout
    pub branch: Option<String>,
    pub used: std::time::SystemTime,
    pub dirty: bool,
}

/// Folders right below `root` that are no worktree any more and were not touched since
/// `untouched_since`: their `.git` file points to an administrative folder that is gone (a
/// removal that stopped half way on a locked file), or there is no `.git` at all. No git
/// repository knows them, so nothing else would ever remove them.
pub fn orphan_worktree_dirs(root: &Path, untouched_since: std::time::SystemTime) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(root) else { return Vec::new() };
    let mut out: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .filter(|p| is_orphan(p))
        .filter(|p| std::fs::metadata(p).and_then(|m| m.modified()).is_ok_and(|t| t <= untouched_since))
        .collect();
    out.sort();
    out
}

/// The administrative folder a worktree's `.git` file points to; a relative path (git's
/// `worktree.useRelativePaths`) is relative to the worktree.
fn admin_dir(wt: &Path) -> Option<PathBuf> {
    let text = std::fs::read_to_string(wt.join(".git")).ok()?;
    let admin = PathBuf::from(text.strip_prefix("gitdir:")?.trim());
    Some(if admin.is_relative() { wt.join(admin) } else { admin })
}

/// Debris of a worktree: its `.git` file points to an administrative folder that is gone,
/// or there is no `.git` at all. A full repository (a `.git` folder) is somebody's clone and
/// never counts; an unreadable `.git` file neither. If a clone is deleted or moved, its
/// worktrees count as debris too: without the clone they are no longer usable.
fn is_orphan(dir: &Path) -> bool {
    let git = dir.join(".git");
    if git.is_dir() {
        return false;
    }
    if !git.exists() {
        return true;
    }
    admin_dir(dir).is_some_and(|admin| !admin.is_dir())
}

/// `remove_dir_all` that also deletes the read-only files git leaves under `.git/objects`.
pub fn remove_dir_forcefully(path: &Path) -> Result<(), String> {
    clear_readonly(path);
    std::fs::remove_dir_all(path).map_err(|e| format!("{}: {e}", path.display()))
}

/// When a worktree was last used: its index in the clone's `.git/worktrees/<name>/`, else the
/// folder itself.
fn last_used(wt: &Path) -> Option<std::time::SystemTime> {
    admin_dir(wt).and_then(|a| std::fs::metadata(a.join("index")).ok()).or_else(|| std::fs::metadata(wt).ok()).and_then(|m| m.modified().ok())
}

/// Clears the read-only flag below `dir`, without following symbolic links or junctions
/// (they may point out of the folder, or back up into it).
fn clear_readonly(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for e in entries.flatten() {
        let Ok(kind) = e.file_type() else { continue };
        let p = e.path();
        if kind.is_symlink() {
            continue;
        }
        if kind.is_dir() {
            clear_readonly(&p);
        } else if let Ok(meta) = std::fs::symlink_metadata(&p) {
            let mut perm = meta.permissions();
            #[allow(clippy::permissions_set_readonly_false)]
            perm.set_readonly(false);
            let _ = std::fs::set_permissions(&p, perm);
        }
    }
}

/// Result of `commit_and_push`.
#[derive(Debug, Clone, PartialEq)]
pub enum Pushed {
    /// new commits are on origin
    Yes,
    /// nothing new (no changes, nothing unpushed)
    Nothing,
}

/// `git add -A`, commit if anything changed, push when ahead of origin. A rejected push is
/// retried with `--force-with-lease` only if the remote branch is strictly behind ours.
pub fn commit_and_push(dir: &Path, branch: &str, message: &str) -> Result<Pushed, String> {
    let g = |a: &[&str]| run_git(Some(dir), a, false);
    let gn = |a: &[&str]| run_git(Some(dir), a, true);
    g(&["add", "-A"])?;
    if !g(&["status", "--porcelain"])?.trim().is_empty() {
        g(&["-c", "user.name=lunima-team-agent", "-c", "user.email=agent@lunima.invalid", "commit", "-q", "-m", message])?;
    }
    let remote = format!("origin/{branch}");
    let ahead = g(&["rev-list", "--count", &format!("{remote}..{branch}")]).ok().and_then(|n| n.trim().parse::<u32>().ok());
    if ahead == Some(0) {
        return Ok(Pushed::Nothing);
    }
    match gn(&["push", "--set-upstream", "origin", branch]) {
        Ok(_) => Ok(Pushed::Yes),
        // `[remote rejected]` is the server refusing the push (permissions, hooks, missing
        // token scope); only a plain `[rejected]` means origin moved on.
        Err(e) if e.contains("[remote rejected]") => Err(refused_push(e)),
        Err(e) if e.contains("[rejected]") || e.contains("fetch first") || e.contains("non-fast-forward") => {
            gn(&["fetch", "origin", &format!("+refs/heads/{branch}:refs/remotes/origin/{branch}")])?;
            let behind = g(&["rev-list", "--count", &format!("{branch}..{remote}")])?.trim().parse::<u32>().unwrap_or(1);
            if behind == 0 {
                gn(&["push", "--force-with-lease", "origin", branch]).map(|_| Pushed::Yes)
            } else {
                Err(format!("Branch {branch} ist mit origin auseinandergelaufen — braucht einen Menschen"))
            }
        }
        Err(e) => Err(e),
    }
}

/// GitHub refuses workflow files from an OAuth token without the `workflow` scope; the
/// error then says what the maintainer has to run.
fn refused_push(e: String) -> String {
    if e.contains("workflow") && e.contains("scope") {
        format!("{e}\nThe gh login lacks the `workflow` scope needed to push workflow files: run `gh auth refresh -h github.com -s workflow`.")
    } else {
        e
    }
}

#[cfg(test)]
#[path = "git_tests.rs"]
mod tests;
