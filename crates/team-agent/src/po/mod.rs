//! The Product Owner: reviews and merges agent PRs, keeps the integration branch fresh and
//! the backlog healthy — one Claude pass per `interval_minutes`, team-wide (see
//! `schedule` for how two machines agree on who runs a slot). Port of the C# agent loop's
//! owner pass; its workers are gone (the coder role implements the issues).

mod change;
mod pass;
mod schedule;
mod state;

#[cfg(test)]
mod tests;

use crate::ctx::{Ctx, RoleError, RoleResult};
use crate::role::Role;
use chrono::{DateTime, Local};
use pass::Ended;
use state::PoState;
use std::time::{Duration, Instant};
use team_core::detail;

/// Pre-flight (gh calls) at most this often while nothing is due.
const CHECK_EVERY: Duration = Duration::from_secs(5 * 60);

#[derive(Default)]
pub struct ProductOwner {
    last_check: Option<Instant>,
    /// last look for agent PRs that passed QA (merge-only passes)
    last_merge_check: Option<Instant>,
    /// slot this machine already decided about (ran, skipped as taken)
    settled_slot: Option<i64>,
}

impl ProductOwner {
    fn checked_recently(&self) -> bool {
        self.last_check.is_some_and(|t| t.elapsed() < CHECK_EVERY)
    }

    fn finish(ctx: &Ctx, st: &mut PoState, result: &str, note: &str, next: DateTime<Local>) {
        st.finished(Local::now(), result, note, Some(next));
        st.save(&ctx.paths.state());
        crate::log::info(&format!("PO-Durchlauf beendet: {result} — {}", note.chars().take(160).collect::<String>()));
    }
}

/// Held for the whole pass (`refs/team-locks/po-running`).
const RUN_LOCK: &str = "po-running";

impl ProductOwner {
    /// A short merge-only pass as soon as an agent PR passed QA, between the slots. `Some(_)`
    /// = this cycle was spent on it.
    fn merge_pass(&mut self, ctx: &Ctx, st: &mut PoState) -> RoleResult<Option<bool>> {
        let po = &ctx.cfg.product_owner;
        if po.merge_passes_per_day == 0 || st.merge_runs_today >= po.merge_passes_per_day || self.last_merge_check.is_some_and(|t| t.elapsed() < CHECK_EVERY) {
            return Ok(None);
        }
        self.last_merge_check = Some(Instant::now());
        let forge = (ctx.forge)(&po.repo);
        let prs: Vec<_> = forge.open_prs()?.into_iter().filter(|p| p.has_label(&ctx.cfg.labels.pr)).collect();
        let ready = change::ready_for_merge(&prs, &ctx.cfg.labels.qa_passed, &ctx.cfg.labels.needs_human, &st.recently_checked(chrono::Utc::now().timestamp()));
        if ready.is_empty() {
            return Ok(None);
        }
        if !forge.try_lock(RUN_LOCK, &ctx.machine)? && !Self::break_stale_run_lock(ctx, forge.as_ref())? {
            return Ok(None);
        }
        let keys: Vec<String> = ready.iter().map(|p| change::head_key(p)).collect();
        let state_dir = ctx.paths.state();
        let next = st.next_due.as_deref().and_then(team_core::state::parse_time);
        st.merge_checked(keys.clone(), chrono::Utc::now().timestamp());
        st.merge_runs_today += 1;
        st.result("running", &format!("Merge-Check nach QA: {}", ready.iter().map(|p| format!("#{}", p.number)).collect::<Vec<_>>().join(", ")), next);
        st.save(&state_dir);
        ctx.heartbeat.report("working", detail!["repo" => po.repo, "merge" => keys.join(" ")]);
        crate::log::info(&format!("PO-Merge-Check für {} ({})", po.repo, keys.join(", ")));
        let outcome = pass::run_merge(ctx, &ready);
        let _ = forge.unlock(RUN_LOCK);
        let give_back = |st: &mut PoState| {
            st.uncheck(&keys);
            st.merge_runs_today = st.merge_runs_today.saturating_sub(1);
        };
        // a check that did not finish hands its heads back: the next merge check takes them
        match outcome {
            Ok(Ended::Ok(note)) => st.result("ok", &format!("Merge-Check: {note}"), next),
            Ok(Ended::Timeout(note)) => {
                st.uncheck(&keys);
                st.result("timeout", &note, next)
            }
            Ok(Ended::Error(note)) => {
                give_back(st);
                st.result("error", &note, next)
            }
            Err(RoleError::UsageLimit(backend, t)) => {
                give_back(st);
                st.result("usage-limit", "Nutzungslimit erreicht — Merge-Check folgt danach", next);
                st.save(&state_dir);
                return Err(RoleError::UsageLimit(backend, t));
            }
            Err(RoleError::Unavailable(e)) => {
                give_back(st);
                st.result("waiting", &e, next);
                st.save(&state_dir);
                return Err(RoleError::Unavailable(e));
            }
            Err(RoleError::Failed(e)) => {
                give_back(st);
                st.result("error", &e, next)
            }
        }
        st.save(&state_dir);
        Ok(Some(true))
    }
}

impl ProductOwner {
    /// A run lock older than the pass time limit (+10 min) belongs to a crashed machine.
    fn break_stale_run_lock(ctx: &Ctx, forge: &dyn crate::forge::Forge) -> Result<bool, String> {
        let Some(info) = forge.lock_info(RUN_LOCK)? else { return forge.try_lock(RUN_LOCK, &ctx.machine) };
        let limit = chrono::Duration::minutes(ctx.cfg.product_owner.timeout_minutes as i64 + 10);
        if chrono::Utc::now() - info.created < limit {
            return Ok(false);
        }
        crate::log::warn(&format!("PO-Laufsperre von {} ist veraltet — wird gebrochen", info.owner));
        forge.unlock(RUN_LOCK)?;
        forge.try_lock(RUN_LOCK, &ctx.machine)
    }
}

impl Role for ProductOwner {
    fn name(&self) -> &'static str {
        "product-owner"
    }

    fn cycle(&mut self, ctx: &Ctx) -> RoleResult<bool> {
        let project_ctx = ctx.for_project(&ctx.cfg.product_owner.repo);
        let ctx = &project_ctx;
        let po = &ctx.cfg.product_owner;
        if po.repo.is_empty() {
            return Ok(false);
        }
        let now = Local::now();
        let interval = po.interval_minutes.max(1);
        let slot = schedule::slot(now, interval);
        let next = schedule::next_slot_start(now, interval);
        let state_dir = ctx.paths.state();
        let mut st = PoState::load(&state_dir);
        st.roll_day(now);
        if let Some(worked) = self.merge_pass(ctx, &mut st)? {
            return Ok(worked);
        }
        if self.settled_slot == Some(slot) || !schedule::due(st.last_start_time(), st.runs_today, po.max_runs_per_day, now, interval) || self.checked_recently() {
            return Ok(false);
        }
        self.last_check = Some(Instant::now());
        let forge = (ctx.forge)(&po.repo);
        let (prs, issues) = pass::backlog(ctx, forge.as_ref())?;
        if !pass::has_work(ctx, &prs, &issues) {
            st.result("skipped", "nichts zu tun: keine offenen Agent-PRs, Backlog gesund", Some(next));
            st.save(&state_dir);
            return Ok(false);
        }
        // a customer review brings news of its own; otherwise an unchanged backlog only repeats the last pass
        if po.customer_command.trim().is_empty() && st.unchanged(&change::fingerprint(&prs, &issues), now, po.unchanged_skip_hours) {
            st.result("skipped", "unverändert seit dem letzten Durchlauf: keine neuen PRs, Pushes, Labels oder Issues", Some(next));
            st.save(&state_dir);
            return Ok(false);
        }
        // one pass at a time across machines (a late pass of the previous slot may still run)
        if !forge.try_lock(RUN_LOCK, &ctx.machine)? && !Self::break_stale_run_lock(ctx, forge.as_ref())? {
            return Ok(false);
        }
        let key = schedule::slot_key(interval, slot);
        let claimed = forge.try_lock(&key, &ctx.machine);
        if !matches!(claimed, Ok(true)) {
            let _ = forge.unlock(RUN_LOCK);
            claimed?; // an API error: try the slot again next cycle
            self.settled_slot = Some(slot);
            st.result("skipped", "Durchlauf dieses Intervalls lief auf einem anderen Rechner", Some(next));
            st.save(&state_dir);
            return Ok(false);
        }
        self.settled_slot = Some(slot);
        for old in [slot - 1, slot - 2] {
            let _ = forge.unlock(&schedule::slot_key(interval, old));
        }
        st.started(now);
        st.next_due = Some(next.to_rfc3339_opts(chrono::SecondsFormat::Secs, false));
        st.save(&state_dir);
        ctx.heartbeat.report("working", detail!["repo" => po.repo, "prs" => prs.len(), "issues" => issues.len()]);
        crate::log::info(&format!("PO-Durchlauf für {} ({} PRs, {} Issues)", po.repo, prs.len(), issues.len()));
        let outcome = pass::run(ctx, &prs, &issues);
        let _ = forge.unlock(RUN_LOCK);
        match outcome {
            Ok(Ended::Ok(note)) => {
                // the backlog as this pass left it: the next slot runs only if something changes
                if let Ok((prs, issues)) = pass::backlog(ctx, forge.as_ref()) {
                    st.remember_backlog(change::fingerprint(&prs, &issues), Local::now());
                    // PRs this pass judged need no merge-only pass for the same head
                    st.merge_checked(prs.iter().filter(|p| p.has_label(&ctx.cfg.labels.qa_passed)).map(change::head_key), chrono::Utc::now().timestamp());
                }
                Self::finish(ctx, &mut st, "ok", &note, next)
            }
            Ok(Ended::Timeout(note)) => Self::finish(ctx, &mut st, "timeout", &note, next),
            Ok(Ended::Error(note)) => Self::finish(ctx, &mut st, "error", &note, next),
            Err(RoleError::UsageLimit(backend, t)) => {
                // the pass did not happen: give the slot back so it runs after the limit
                let _ = forge.unlock(&key);
                self.settled_slot = None;
                self.last_check = None;
                st.runs_today = st.runs_today.saturating_sub(1);
                st.last_start = None;
                Self::finish(ctx, &mut st, "usage-limit", "Claude-Nutzungslimit erreicht — Durchlauf folgt danach", t);
                return Err(RoleError::UsageLimit(backend, t));
            }
            Err(RoleError::Unavailable(e)) => {
                let _ = forge.unlock(&key);
                self.settled_slot = None;
                self.last_check = None;
                st.runs_today = st.runs_today.saturating_sub(1);
                st.last_start = None;
                Self::finish(ctx, &mut st, "waiting", &e, now);
                return Err(RoleError::Unavailable(e));
            }
            Err(RoleError::Failed(e)) => {
                Self::finish(ctx, &mut st, "error", &e, next);
                return Err(RoleError::Failed(e));
            }
        }
        Ok(true)
    }
}
