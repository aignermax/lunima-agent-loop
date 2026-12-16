//! One claimed issue: worktree, Claude sessions (continuations after max turns), then
//! `finish`. Failures are counted on GitHub (marker comments), so a retry on the other
//! machine knows how many attempts were already made.

use super::finish;
use super::pickup::{self, Release};
use super::prompt;
use super::watch::{self, Watch};
use crate::ctx::{Ctx, RoleError, RoleResult};
use crate::directives;
use crate::llm::{Job, LlmError};
use crate::pr_text::thousands;
use crate::session::{SessionState, Store};
use crate::workspace::RepoSetup;
use std::path::PathBuf;
use team_core::detail;
use team_core::gh::Issue;
use team_core::git::{commit_and_push, run_git, Pushed};

const FAILED_MARK: &str = "<!-- team-agent:attempt-failed -->";
const GAVE_UP_MARK: &str = "<!-- team-agent:gave-up -->";

pub struct IssueRun<'a> {
    pub ctx: &'a Ctx,
    pub setup: &'a RepoSetup,
    pub store: &'a Store,
}

pub fn label(repo: &str, kind: &str, n: u64) -> String {
    format!("coder_{}_{kind}-{n}", repo.replace('/', "_"))
}

impl IssueRun<'_> {
    /// Works on a claimed issue until it is done, handed back or the usage limit hits.
    pub fn run(&self, issue: Issue, state: Option<SessionState>) -> RoleResult<()> {
        let (ctx, setup) = (self.ctx, self.setup);
        let n = issue.number;
        let branch = pickup::branch_for(setup.forge.as_ref(), &setup.clone, &issue, state.as_ref());
        let mut state = state.unwrap_or_else(|| SessionState::new(&setup.repo, n, &branch));
        state.branch_name = branch.clone();
        if state.claim_assignees.is_none() {
            let own = ctx.login.to_lowercase();
            state.claim_assignees = Some(issue.assignees.iter().map(|u| u.login.to_lowercase()).filter(|l| *l != own).collect());
        }
        if !state.in_review && matches!(pickup::agent_pr(setup.forge.as_ref(), n), Ok(Some(_))) {
            // the PR exists already (e.g. made by the other machine): continue with the review
            state.in_review = true;
        }
        self.store.save(&state);
        ctx.heartbeat.report("working", detail!["repo" => setup.repo, "issue" => n, "title" => issue.title]);
        crate::log::info(&format!("{}#{n} „{}“ auf {branch}", setup.repo, issue.title));
        if setup.repo.eq_ignore_ascii_case(crate::dep_workspace::CONSUMER) {
            if let Some(home) = crate::daemon::home() {
                crate::dep_workspace::refresh_if_due(&home);
            }
        }
        let (worktree, base) = match self.prepare(&issue, &branch) {
            Ok(Some(x)) => x,
            Ok(None) => return Ok(()),
            Err(e) => return self.fail(&issue, &mut state, &format!("worktree setup failed: {e}")),
        };
        if !state.in_review {
            match self.sessions(&issue, &mut state, &worktree, &base)? {
                Flow::Continue => {}
                Flow::Stop => return Ok(()),
                Flow::Fail(e) => return self.fail(&issue, &mut state, &e),
            }
        }
        match finish::finish(ctx, setup, self.store, &issue, &mut state, &worktree, &base) {
            Ok(()) => Ok(()),
            Err(RoleError::UsageLimit(backend, t)) => {
                self.store.save(&state);
                Err(RoleError::UsageLimit(backend, t))
            }
            Err(RoleError::Unavailable(e)) => { self.store.save(&state); Err(RoleError::Unavailable(e)) },
            Err(RoleError::Failed(e)) => self.fail(&issue, &mut state, &e),
        }
    }

    /// Team branch (created if missing) and the worktree. `Ok(None)` = handed to a human.
    fn prepare(&self, issue: &Issue, branch: &str) -> Result<Option<(PathBuf, String)>, String> {
        let setup = self.setup;
        setup.clone.fetch()?;
        let team = directives::team_branch(issue.body.as_deref());
        if let Some(tb) = &team {
            if !self.ensure_team_branch(issue, tb)? {
                return Ok(None);
            }
        }
        let base = team.unwrap_or_else(|| setup.working_branch.clone());
        let wt = setup.clone.worktree(&self.ctx.paths.worktree(&setup.repo, branch), branch, &base)?;
        super::tooling::ensure_catalog();
        super::code_index::ensure(&wt);
        Ok(Some((wt, base)))
    }

    fn ensure_team_branch(&self, issue: &Issue, tb: &str) -> Result<bool, String> {
        let (setup, forge) = (self.setup, self.setup.forge.as_ref());
        if setup.clone.remote_branch_exists(tb) {
            return Ok(true);
        }
        let working = &setup.working_branch;
        match setup.clone.git_net(&["push", "origin", &format!("origin/{working}:refs/heads/{tb}")]) {
            Ok(_) => {
                setup.clone.fetch()?;
                let _ = forge.comment(issue.number, &format!("🌱 Team branch `{tb}` did not exist yet — created it from `{working}`. If the name is a typo, delete the branch and fix the issue field."));
                Ok(true)
            }
            Err(e) => {
                let l = &self.ctx.cfg.labels;
                let short: String = e.trim().chars().take(200).collect();
                let _ = forge.comment(issue.number, &format!("⚠️ This issue declares team branch `{tb}`, which does not exist, and creating it from `{working}` failed (`{short}`). Please create the branch manually, then remove `{}` and re-add the `{}` label.", l.needs_human, l.task));
                pickup::release(self.ctx, forge, issue.number, Release::Human);
                Ok(false)
            }
        }
    }

    fn sessions(&self, issue: &Issue, state: &mut SessionState, worktree: &std::path::Path, base: &str) -> RoleResult<Flow> {
        let (ctx, setup) = (self.ctx, self.setup);
        let forge = setup.forge.as_ref();
        let n = issue.number;
        let complex = prompt::is_complex(ctx, issue);
        let b = &ctx.cfg.budgets;
        let (max_turns, max_cost) = if complex { (b.max_turns_complex, b.max_cost_usd_complex) } else { (b.max_turns_regular, b.max_cost_usd_regular) };
        let tooling = super::tooling::note(worktree, base);
        let map = crate::repo_map::section(worktree);
        let claimed_at = pickup::claimed_at(forge, n);
        let watch = Watch::new(forge, n, &ctx.cfg.labels.running, &ctx.login, &state.branch_name, claimed_at.as_deref(), state.claim_assignees.as_deref().unwrap_or_default());
        loop {
            let current = match forge.issue(n) {
                Ok(i) => i,
                Err(e) => return Ok(Flow::Fail(e)),
            };
            if let Some(reason) = watch.check_now() {
                return Ok(self.stopped(n, state, worktree, base, &reason));
            }
            if state.session_count >= b.max_sessions {
                return Ok(self.out_of_budget(n, state, worktree, base, &format!("{} sessions", state.session_count)));
            }
            let rounds = b.max_budget_rounds.max(1);
            if state.total_cost_usd > max_cost * f64::from(rounds) {
                // a resume after a crash or a failed PR step must not start one more session
                let why = format!("${:.2} in {rounds} budget round(s) of ${max_cost:.2}", state.total_cost_usd);
                return Ok(self.out_of_budget(n, state, worktree, base, &why));
            }
            let labels = crate::forge::label_names(&current.labels);
            let choice = match team_core::provider::choose(&ctx.cfg, &setup.repo, &labels) {
                Ok(c) => c,
                Err(e) if ctx.cfg.repo(&setup.repo).is_some_and(|r| r.profile.is_some()) => return Err(RoleError::Unavailable(e)),
                Err(e) => return Ok(Flow::Fail(e)),
            };
            let text = format!("{}{tooling}{map}", prompt::session(ctx, &setup.repo, &current, state)?);
            let job = Job { policy: crate::llm::PolicyRequest { role: team_core::project::SessionRole::Coder, labels: labels.clone() }, repo: setup.repo.clone(), prompt: text, cwd: worktree.to_path_buf(), model: choice.model, max_turns, env: choice.env, label: label(&setup.repo, "issue", n), max_duration: None, tools: None };
            crate::log::info(&format!("#{n}: Sitzung {} ({})", state.session_count + 1, choice.why));
            let out = match watch.beside(|stop| ctx.llm.run_watched(&job, stop)) {
                Ok(o) => o,
                Err(LlmError::UsageLimit(backend, t)) => {
                    self.store.save(state);
                    return Err(RoleError::UsageLimit(backend, t));
                }
                Err(LlmError::Unavailable(e)) => { self.store.save(state); return Err(RoleError::Unavailable(e)); }
                Err(LlmError::Failed(e)) => {
                    // a stop posted shortly before a crash must not be undone by the re-queue
                    // (its new claim comment would move the watch's anchor past it)
                    let reason = stop_reason(&e).map(str::to_string).or_else(|| {
                        let late = watch.check_now();
                        if late.is_some() {
                            crate::log::warn(&format!("#{n}: Sitzung scheiterte ({}), das Issue wurde inzwischen gestoppt", e.chars().take(200).collect::<String>()));
                        }
                        late
                    });
                    match reason {
                        Some(reason) => return Ok(self.stopped(n, state, worktree, base, &reason)),
                        None => return Ok(Flow::Fail(e)),
                    }
                }
            };
            state.add_session(out.num_turns, out.usage.total(), out.estimated_cost());
            let u = &out.usage;
            crate::log::info(&format!(
                "#{n}: Sitzung ${:.2} — Cache-Reads {:.1} M, Cache-Writes {:.1} M, Output {:.0} K, {} Shell-Aufrufe",
                out.estimated_cost(),
                u.cache_read as f64 / 1e6,
                u.cache_creation as f64 / 1e6,
                u.output as f64 / 1e3,
                out.bash_commands.len()
            ));
            state.count_tools(&out.bash_commands);
            state.last_output = out.text.chars().take(5000).collect();
            // the in-session check runs every few minutes; a stop in the last ones must
            // still keep the PR from being opened
            if let Some(reason) = watch.check_now() {
                return Ok(self.stopped(n, state, worktree, base, &reason));
            }
            if !out.reached_max_turns {
                // finished work goes to review even past the budget: the budget limits
                // further sessions, it must not throw away a session that is already paid for
                if state.total_cost_usd > max_cost {
                    state.note(&format!("Budget exceeded (${:.2} of ${max_cost:.2}) by a finished session — opening the PR anyway", state.total_cost_usd));
                }
                self.store.save(state);
                return Ok(Flow::Continue);
            }
            if state.total_cost_usd > max_cost * f64::from(state.budget_rounds + 1) {
                if state.budget_rounds + 1 < rounds {
                    self.budget_checkpoint(n, state, max_cost, rounds, worktree, base);
                    continue;
                }
                let why = format!("${:.2} in {rounds} budget round(s) of ${max_cost:.2}", state.total_cost_usd);
                return Ok(self.out_of_budget(n, state, worktree, base, &why));
            }
            self.continuation(n, state, worktree);
        }
    }

    /// Max turns reached: save progress on origin (survives a crash, visible to the other
    /// machine) and go on with a continuation session.
    fn continuation(&self, n: u64, state: &mut SessionState, worktree: &std::path::Path) {
        let k = state.session_count;
        state.note(&format!("Session {k}: Reached max turns, needs continuation"));
        self.store.save(state);
        if let Err(e) = commit_and_push(worktree, &state.branch_name, &format!("Agent: work in progress on #{n} (session {k})")) {
            crate::log::warn(&format!("#{n}: Zwischenstand nicht gepusht: {e}"));
        }
        let body = format!("[AGENT] **Session {k} completed**\n\n- Turns used: {}\n- Tokens: {}\n- Cost so far: ${:.4}\n\n_Continuing work in next session..._", state.total_turns_used, thousands(state.total_tokens), state.total_cost_usd);
        let _ = self.setup.forge.comment(n, &body);
    }

    /// A budget round is used up unfinished: the work so far goes to origin, the next session
    /// first checks what is left and either finishes or narrows the scope (Max, 2026-12-04: the
    /// agent keeps working on large issues instead of waiting for a human who is not there).
    fn budget_checkpoint(&self, n: u64, state: &mut SessionState, per_round: f64, rounds: u32, worktree: &std::path::Path, base: &str) {
        state.budget_rounds += 1;
        let done = state.budget_rounds;
        let wip = self.push_wip(n, state, worktree, base, &format!("budget round {done}"));
        let left = rounds - done;
        let last = if left == 1 { " This is the last round." } else { "" };
        let body = format!(
            "💾 **Budget round {done} of {rounds} used** (${:.2}, ${per_round:.2} per round, {} sessions) without finishing.{wip}\n\nThe agent goes on: the next session first checks the branch against this issue and either finishes it or completes a self-contained, tested part and lists the rest as follow-ups.{last}",
            state.total_cost_usd, state.session_count
        );
        let _ = self.setup.forge.comment(n, &body);
        state.note(&format!(
            "Budget checkpoint: round {done} of {rounds} used (${:.2}). Before coding on, compare the branch (git log, git diff against the base) with the issue and decide the remaining scope. If it will not fit in the remaining {left} round(s), first finish a self-contained, tested part and list the rest under 'Follow-ups' in your final summary.{last}",
            state.total_cost_usd
        ));
        self.store.save(state);
    }

    /// Every budget round (or the session cap) is used up unfinished: the work so far goes to
    /// review as a PR, marked unfinished, so the reviewer and the product owner can finish it
    /// or split the rest into new issues. With nothing written at all the issue goes back to the
    /// product owner (needs-human, which its budget rule picks up).
    fn out_of_budget(&self, n: u64, state: &mut SessionState, worktree: &std::path::Path, base: &str, why: &str) -> Flow {
        let dirty = run_git(Some(worktree), &["status", "--porcelain"], false).map(|s| !s.trim().is_empty()).unwrap_or(true);
        if !dirty && finish::commits_ahead(worktree, base).is_ok_and(|ahead| ahead == 0) {
            // finish() would close an untouched issue as "already resolved"
            let _ = self.setup.forge.comment(n, &format!(
                "⏳ **Budget used up** ({why}) without any change on the branch. The issue needs a different approach or a smaller scope: the product owner re-scopes or splits it."
            ));
            state.note(&format!("Budget used up ({why}) without changes: back to the product owner"));
            state.handed_to_human = true;
            self.store.save(state);
            pickup::release(self.ctx, self.setup.forge.as_ref(), n, Release::Human);
            return Flow::Stop;
        }
        let wip = self.push_wip(n, state, worktree, base, "budget used up");
        let body = format!(
            "⏳ **Budget used up** ({why}, {} tokens, mostly cached context) without finishing.{wip}\n\nThe work so far goes to review as a PR marked unfinished; the remaining scope should become follow-up issues.",
            thousands(state.total_tokens)
        );
        let _ = self.setup.forge.comment(n, &body);
        state.note(&format!("Budget used up ({why}): the unfinished work goes to review"));
        // kept by pr_summary whether or not the last session wrote a summary block
        state.last_output = format!(
            "=== PR SUMMARY ===\n{} the budget is used up ({why}). This PR holds the work so far; the remaining scope belongs in follow-up issues.\n\n{}\n=== END ===",
            finish::UNFINISHED,
            crate::pr_text::pr_summary(&state.last_output)
        );
        self.store.save(state);
        Flow::Continue
    }

    /// A human took the issue over: keep what the agent did, step aside. A closed issue
    /// ends silently, as it always did — nobody continues its work.
    fn stopped(&self, n: u64, state: &mut SessionState, worktree: &std::path::Path, base: &str, reason: &str) -> Flow {
        let (ctx, forge) = (self.ctx, self.setup.forge.as_ref());
        crate::log::info(&format!("{}#{n}: Arbeit beendet — {reason}", self.setup.repo));
        if reason == watch::CLOSED {
            self.store.delete(&self.setup.repo, n);
        } else {
            let wip = self.push_wip(n, state, worktree, base, "stopped");
            let _ = forge.comment(n, &format!("🛑 The agent stopped working on this issue: {reason}.{wip}"));
            state.note(&format!("Stopped: {reason}"));
            state.handed_to_human = true;
            self.store.save(state);
        }
        pickup::release(ctx, forge, n, Release::Done);
        Flow::Stop
    }

    /// Commits and pushes unfinished work; returns a sentence for the issue comment. A
    /// worktree without changes or commits pushes nothing (no empty branch on origin).
    fn push_wip(&self, n: u64, state: &SessionState, worktree: &std::path::Path, base: &str, why: &str) -> String {
        let dirty = run_git(Some(worktree), &["status", "--porcelain"], false).map(|s| !s.trim().is_empty()).unwrap_or(true);
        if !dirty && finish::commits_ahead(worktree, base).is_ok_and(|ahead| ahead == 0) {
            return String::new();
        }
        match commit_and_push(worktree, &state.branch_name, &format!("Agent: work in progress on #{n} ({why})")) {
            Ok(Pushed::Yes) => format!(" Work in progress is on branch `{}`.", state.branch_name),
            Ok(Pushed::Nothing) => String::new(),
            Err(e) => {
                crate::log::warn(&format!("#{n}: Zwischenstand nicht gepusht: {e}"));
                format!(" Pushing the work in progress failed (`{}`); it is still in the agent's worktree.", e.chars().take(200).collect::<String>())
            }
        }
    }

    /// Not an error but nothing more the agent can do: a human takes over.
    fn hand_over(&self, issue: &Issue, state: &mut SessionState, reason: &str) {
        let n = issue.number;
        let _ = self.setup.forge.comment(n, &format!("{GAVE_UP_MARK}\n🙋 Handing this issue to a human: {reason}. Work so far is on branch `{}`. Re-add the `{}` label (and remove `{}`) to let the agent continue with a fresh budget.", state.branch_name, self.ctx.cfg.labels.task, self.ctx.cfg.labels.needs_human));
        state.note(&format!("Handed to a human: {reason}"));
        state.handed_to_human = true;
        self.store.save(state);
        self.release_pr(state);
        pickup::release(self.ctx, self.setup.forge.as_ref(), n, Release::Human);
    }

    /// Drops `agent-running` from the issue's PR (review / fix ended).
    fn release_pr(&self, state: &SessionState) {
        if let Ok(Some(pr)) = self.setup.forge.pr_by_branch(&state.branch_name) {
            let _ = self.setup.forge.remove_label(pr.number, &self.ctx.cfg.labels.running);
            crate::qa::claims::remove_from(&self.ctx.paths.state(), crate::qa::claims::CODER_FILE, &self.setup.repo, pr.number);
        }
    }

    /// An attempt failed: re-queue (any machine may retry) or give up after `max_attempts`.
    fn fail(&self, issue: &Issue, state: &mut SessionState, err: &str) -> RoleResult<()> {
        let (ctx, forge) = (self.ctx, self.setup.forge.as_ref());
        let n = issue.number;
        crate::log::error(&format!("{}#{n}: {err}", self.setup.repo));
        if state.in_review {
            // the PR exists: re-coding from scratch elsewhere would duplicate it
            self.hand_over(issue, state, &format!("the review step failed after the PR was opened (`{}`)", err.chars().take(300).collect::<String>()));
            return Ok(());
        }
        state.attempts += 1;
        state.note(&format!("Error: {}", err.chars().take(200).collect::<String>()));
        self.store.save(state);
        let attempts = (attempts_on_github(forge, n) + 1).max(state.attempts);
        let short: String = err.chars().take(300).collect();
        if attempts < ctx.cfg.budgets.max_attempts {
            let _ = forge.comment(n, &format!("{FAILED_MARK}\n⚠️ Attempt {attempts} on `{}` failed: `{short}` — the issue goes back into the queue.", ctx.machine));
            pickup::release(ctx, forge, n, Release::Requeue);
            return Ok(());
        }
        let _ = forge.comment(n, &format!("{FAILED_MARK}\n{GAVE_UP_MARK}\n❌ Agent `{}` failed to complete this issue after {attempts} attempts.\n\nLast error: `{short}`\n\nPlease investigate manually.", ctx.machine));
        finish::history(ctx, issue, state, false, None);
        pickup::release(ctx, forge, n, Release::Human);
        state.handed_to_human = true;
        self.store.save(state);
        Ok(())
    }
}

/// The reason behind a session error, if the issue watch ended the session.
fn stop_reason(err: &str) -> Option<&str> {
    err.strip_prefix(team_core::claude::STOPPED_TEXT)?.strip_prefix(": ")
}

/// Failed attempts since the last give-up (a human re-queue starts a fresh count).
fn attempts_on_github(forge: &dyn crate::forge::Forge, n: u64) -> u32 {
    let comments = forge.comments(n).unwrap_or_default();
    let start = comments.iter().rposition(|c| c.body.contains(GAVE_UP_MARK)).map(|i| i + 1).unwrap_or(0);
    comments[start..].iter().filter(|c| c.body.contains(FAILED_MARK)).count() as u32
}

pub enum Flow {
    Continue,
    Stop,
    Fail(String),
}
