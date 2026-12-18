//! The coder: implements `agent-task` issues as PRs and repairs `qa-failed` agent PRs.
//!
//! One cycle = one repository (round robin, repos with known work first):
//! 1. resume this machine's unfinished issues there (after a restart or usage limit),
//! 2. else repair the oldest `qa-failed` agent PR,
//! 3. else claim the oldest free `agent-task` issue and work on it.
//! The discovery sweep over the org runs here too (throttled).

pub(crate) mod code_index;
mod tooling;
mod finish;
mod pickup;
mod prompt;
mod qa_fix;
mod review_loop;
mod work;
mod watch;

#[cfg(test)]
mod tests;

use crate::claim::Locks;
use crate::ctx::{Ctx, RoleResult};
use crate::repos::{self, RoundRobin};
use crate::role::Role;
use crate::session::Store;
use crate::workspace::{self, RepoSetup};
use std::time::{Duration, Instant};
use work::IssueRun;

pub type Search = Box<dyn Fn(&str) -> Result<Vec<String>, String> + Send>;

const SWEEP_EVERY: Duration = Duration::from_secs(24 * 3600);
const IDLE_WORKTREE: Duration = Duration::from_secs(7 * 24 * 3600);
/// A worktree with uncommitted changes waits this long; then the changes go to a stash in
/// the clone and the worktree goes too.
const ABANDONED_WORKTREE: Duration = Duration::from_secs(30 * 24 * 3600);
/// Folders git forgot (a removal stopped on a locked file) are retried this often.
const ORPHAN_SWEEP_EVERY: Duration = Duration::from_secs(3600);
/// ...once nothing touched them for this long (the CodeGraph daemon idles five minutes).
const ORPHAN_GRACE: Duration = Duration::from_secs(15 * 60);

pub struct Coder {
    locks: Locks,
    rr: RoundRobin,
    last_discovery: Option<Instant>,
    search: Search,
    /// repo → last sweep of its idle worktrees
    last_sweep: std::collections::HashMap<String, Instant>,
    last_orphan_sweep: Option<Instant>,
}

impl Default for Coder {
    fn default() -> Self {
        Self::new(Box::new(|q: &str| team_core::gh::search_repos(q)))
    }
}

impl Coder {
    pub fn new(search: Search) -> Self {
        Self { locks: Locks::default(), rr: RoundRobin::default(), last_discovery: None, search, last_sweep: Default::default(), last_orphan_sweep: None }
    }

    /// Once a day per repo: worktrees idle for a week go (see `RepoClone::idle_worktrees`),
    /// ones with uncommitted changes after a month (the changes are stashed in the clone);
    /// open sessions keep theirs. Each holds a full checkout plus build output and index.
    fn sweep_worktrees(&mut self, ctx: &Ctx, setup: &RepoSetup) {
        let root = ctx.paths.root.join("work").join("wt");
        self.sweep_orphans(&root);
        if self.last_sweep.get(&setup.repo).is_some_and(|t| t.elapsed() < SWEEP_EVERY) {
            return;
        }
        self.last_sweep.insert(setup.repo.clone(), Instant::now());
        let open: Vec<String> = Store::new(&ctx.paths.sessions()).open_in(&setup.repo).into_iter().map(|s| s.branch_name).collect();
        let now = std::time::SystemTime::now();
        for wt in setup.clone.idle_worktrees(&root, now - IDLE_WORKTREE) {
            if wt.branch.as_ref().is_some_and(|b| open.contains(b)) {
                continue;
            }
            let what = wt.branch.as_deref().unwrap_or("ohne Branch");
            if wt.dirty {
                if now.duration_since(wt.used).unwrap_or_default() < ABANDONED_WORKTREE {
                    continue;
                }
                match setup.clone.stash_changes(&wt.path) {
                    Ok(stash) => crate::log::info(&format!("Worktree {} ({what}): liegengebliebene Änderungen als Stash „{stash}“ im Klon gesichert", wt.path.display())),
                    Err(e) => {
                        crate::log::warn(&format!("Worktree {} ({what}) bleibt: Änderungen nicht gesichert: {e}", wt.path.display()));
                        continue;
                    }
                }
            }
            crate::log::info(&format!("Worktree {} ({what}) seit {} Tagen unbenutzt — entfernt, der Branch bleibt", wt.path.display(), now.duration_since(wt.used).unwrap_or_default().as_secs() / 86400));
            finish::remove_worktree(setup, &wt.path);
        }
    }

    /// Hourly: folders below `wt/` that git no longer knows (see `orphan_worktree_dirs`).
    fn sweep_orphans(&mut self, root: &std::path::Path) {
        if self.last_orphan_sweep.is_some_and(|t| t.elapsed() < ORPHAN_SWEEP_EVERY) {
            return;
        }
        self.last_orphan_sweep = Some(Instant::now());
        for dir in team_core::git::orphan_worktree_dirs(root, std::time::SystemTime::now() - ORPHAN_GRACE) {
            match team_core::git::remove_dir_forcefully(&dir) {
                Ok(()) => crate::log::info(&format!("Verwaister Worktree-Ordner {} entfernt", dir.display())),
                Err(e) => crate::log::warn(&format!("Verwaister Worktree-Ordner bleibt vorerst: {e}")),
            }
        }
    }

    fn discover(&mut self, ctx: &Ctx) {
        let d = &ctx.cfg.discovery;
        if d.org.is_empty() || self.last_discovery.is_some_and(|t| t.elapsed() < Duration::from_secs(d.interval_secs)) {
            return;
        }
        self.last_discovery = Some(Instant::now());
        match repos::sweep(&ctx.cfg, &ctx.paths.state(), &*self.search) {
            Ok(added) => added.iter().for_each(|r| crate::log::info(&format!("Neues Repo mit Agent-Arbeit entdeckt: {r}"))),
            Err(e) => crate::log::warn(&format!("Discovery fehlgeschlagen (nächster Versuch später): {e}")),
        }
    }

    /// Repos with work according to the last sweep come first; without hints, all.
    fn pick_repo(&mut self, ctx: &Ctx) -> Option<String> {
        let state = ctx.paths.state();
        let all = repos::effective(&ctx.cfg, &state, true);
        let hints = repos::load_hints(&state, chrono::Duration::seconds(3 * ctx.cfg.discovery.interval_secs.max(1) as i64));
        let store = Store::new(&ctx.paths.sessions());
        let pool: Vec<String> = all.iter().filter(|r| hints.contains(&r.to_lowercase()) || !store.open_in(r).is_empty()).cloned().collect();
        self.rr.next(if pool.is_empty() { &all } else { &pool })
    }

    fn work_in(&mut self, ctx: &Ctx, setup: &RepoSetup) -> RoleResult<bool> {
        let store = Store::new(&ctx.paths.sessions());
        let run = IssueRun { ctx, setup, store: &store };
        if let Some((issue, state)) = resumable(ctx, setup, &store) {
            crate::log::info(&format!("Setze {}#{} fort", setup.repo, issue.number));
            run.run(issue, state)?;
            return Ok(true);
        }
        let ready = if ctx.cfg.repo(&setup.repo).is_some_and(|r| r.profile.is_some()) { ctx.cfg.validate() }
            else { team_core::provider::choose(&ctx.cfg, &setup.repo, &[]).map(|_| ()) };
        if let Err(e) = ready {
            crate::log::error(&format!("{}: {e} — Repo übersprungen", setup.repo));
            return Ok(false);
        }
        if qa_fix::run(ctx, setup, &mut self.locks)? {
            return Ok(true);
        }
        let has_state = |n: u64| store.load(&setup.repo, n).is_some();
        let Some(issue) = pickup::claim_next(ctx, setup.forge.as_ref(), &mut self.locks, &has_state)? else { return Ok(false) };
        let state = store.load(&setup.repo, issue.number).map(|mut s| {
            if s.handed_to_human {
                s.restart_after_human();
            }
            s
        });
        run.run(issue, state)?;
        Ok(true)
    }
}

/// An unfinished session of this machine whose issue is still claimed (open + running).
/// Sessions of issues that were closed or taken over are dropped.
fn resumable(ctx: &Ctx, setup: &RepoSetup, store: &Store) -> Option<(team_core::gh::Issue, Option<crate::session::SessionState>)> {
    for state in store.open_in(&setup.repo) {
        let Ok(issue) = setup.forge.issue(state.issue_number) else { continue };
        if issue.state != "open" {
            store.delete(&setup.repo, issue.number);
            continue;
        }
        // still ours: running, and no other machine claimed it after a re-queue
        if issue.has_label(&ctx.cfg.labels.running) && pickup::claimed_by(setup.forge.as_ref(), issue.number).is_none_or(|m| m == ctx.machine) {
            return Some((issue, Some(state)));
        }
    }
    // own claims whose session file is missing (crash right after claiming)
    let has_state = |n: u64| store.load(&setup.repo, n).is_some();
    pickup::running_claims(ctx, setup.forge.as_ref(), &has_state).into_iter().next().map(|i| (i, None))
}

impl Role for Coder {
    fn name(&self) -> &'static str {
        "coder"
    }

    /// PRs this machine marked `agent-running` before a crash are released.
    fn recover(&mut self, ctx: &Ctx) {
        crate::qa::claims::recover_file(ctx, crate::qa::claims::CODER_FILE, &ctx.cfg.labels.running);
    }

    fn cycle(&mut self, ctx: &Ctx) -> RoleResult<bool> {
        self.discover(ctx);
        let Some(repo) = self.pick_repo(ctx) else {
            crate::log::warn("Keine Repos konfiguriert oder entdeckt");
            return Ok(false);
        };
        let project_ctx = ctx.for_project(&repo);
        let ctx = &project_ctx;
        let setup = match workspace::setup(ctx, "coder", &repo) {
            Ok(s) => s,
            Err(e) if ctx.cfg.repo(&repo).is_none() => {
                crate::log::warn(&format!("{repo} nicht nutzbar ({e}) — aus der Discovery entfernt"));
                repos::forget(&ctx.paths.state(), &repo);
                return Ok(false);
            }
            Err(e) => return Err(format!("{repo}: {e}").into()),
        };
        self.sweep_worktrees(ctx, &setup);
        self.work_in(ctx, &setup)
    }
}
