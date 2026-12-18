//! The decisions of the updater while the team finishes its running work, without any I/O:
//! the worker observes the agent, feeds the observation and Max's button to `Wait::step`
//! and carries out the returned `Decision`. Every path (postpone, force, quit, crash,
//! timeout, a postpone racing the agent's acknowledgement) is tested below.

use std::time::Duration;

/// How often the drain request is renewed (the agent drops requests older than
/// `team_core::state::DRAIN_LEASE_SECS`) and the banner's "who is working" refreshed.
pub const RENEW_EVERY: Duration = Duration::from_secs(10);
/// After this long the update gives up and stays prepared.
pub const GIVE_UP_AFTER: Duration = Duration::from_secs(24 * 3600);
/// After a postpone, how long to wait for an agent that may have acknowledged a moment
/// earlier: with its acknowledgement on disk it exits for sure, otherwise only maybe.
pub const GRACE_ACKNOWLEDGED: Duration = Duration::from_secs(60);
pub const GRACE_UNACKNOWLEDGED: Duration = Duration::from_secs(5);

pub const LEFT_WITHOUT_ACK: &str = "Agent wurde ohne Update-Bestätigung beendet. Bitte erneut versuchen.";
pub const STILL_WORKING: &str = "Agent-Aufgaben laufen noch. Update bleibt vorbereitet.";
pub const UI_CLOSED: &str = "Update verschoben; Control Center wurde beendet.";

/// What Max did since the last step.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Input {
    /// "Verschieben"
    Postpone,
    /// "Sofort aktualisieren"
    Force,
    /// the Control Center is closing (the command channel is gone)
    Closed,
}

/// The agent as seen right now. `acknowledged` must be read after `alive`: the agent writes
/// its acknowledgement immediately before it exits, so reading in this order can never
/// see "exited" without the acknowledgement it wrote.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Observation {
    pub alive: bool,
    pub acknowledged: bool,
    /// since the wait began
    pub elapsed: Duration,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Decision {
    /// nothing to do: poll again
    Wait,
    /// renew the drain request; also refresh the banner unless the work is being cut short
    Renew { refresh_banner: bool },
    /// stop the agent at once (it resumes its work after the update)
    StopAgent,
    /// remove the drain request and show "postponing"; keep stepping until `Postponed`
    Withdraw,
    /// the team is drained and the agent has exited: install
    Drained,
    /// postponed: the team works on, the update stays ready
    Postponed,
    Fail(&'static str),
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Phase {
    Waiting,
    Postponing { since: Duration },
}

#[derive(Debug, Clone)]
pub struct Wait {
    phase: Phase,
    forced: bool,
    renewed: Duration,
}

impl Default for Wait {
    fn default() -> Self {
        Self { phase: Phase::Waiting, forced: false, renewed: Duration::ZERO }
    }
}

impl Wait {
    /// The agent is being stopped on Max's request: its exit needs no acknowledgement.
    #[cfg(test)]
    pub fn forced(&self) -> bool {
        self.forced
    }

    /// Postponing: poll the agent quickly, buttons no longer matter.
    pub fn postponing(&self) -> bool {
        matches!(self.phase, Phase::Postponing { .. })
    }

    pub fn step(&mut self, seen: Observation, input: Option<Input>) -> Decision {
        if let Phase::Postponing { since } = self.phase {
            let grace = if seen.acknowledged { GRACE_ACKNOWLEDGED } else { GRACE_UNACKNOWLEDGED };
            return if !seen.alive || seen.elapsed.saturating_sub(since) >= grace { Decision::Postponed } else { Decision::Wait };
        }
        if !seen.alive {
            if input == Some(Input::Postpone) {
                // the click came too late to keep the agent running: it is started again
                return Decision::Postponed;
            }
            return if self.forced || seen.acknowledged { Decision::Drained } else { Decision::Fail(LEFT_WITHOUT_ACK) };
        }
        match input {
            Some(Input::Postpone) => {
                self.phase = Phase::Postponing { since: seen.elapsed };
                return Decision::Withdraw;
            }
            Some(Input::Force) if !self.forced => {
                self.forced = true;
                return Decision::StopAgent;
            }
            Some(Input::Closed) => return Decision::Fail(UI_CLOSED),
            Some(Input::Force) | None => {}
        }
        if seen.elapsed > GIVE_UP_AFTER {
            return Decision::Fail(STILL_WORKING);
        }
        if seen.elapsed.saturating_sub(self.renewed) > RENEW_EVERY {
            self.renewed = seen.elapsed;
            return Decision::Renew { refresh_banner: !self.forced };
        }
        Decision::Wait
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(secs: u64, alive: bool, acknowledged: bool) -> Observation {
        Observation { alive, acknowledged, elapsed: Duration::from_secs(secs) }
    }

    fn working(secs: u64) -> Observation {
        at(secs, true, false)
    }

    #[test]
    fn the_request_is_renewed_every_ten_seconds_while_the_team_works() {
        let mut w = Wait::default();
        assert_eq!(w.step(working(5), None), Decision::Wait);
        assert_eq!(w.step(working(11), None), Decision::Renew { refresh_banner: true });
        assert_eq!(w.step(working(15), None), Decision::Wait);
        assert_eq!(w.step(working(22), None), Decision::Renew { refresh_banner: true });
    }

    #[test]
    fn an_agent_that_acknowledged_and_exited_is_drained() {
        let mut w = Wait::default();
        assert_eq!(w.step(working(1), None), Decision::Wait);
        assert_eq!(w.step(at(2, false, true), None), Decision::Drained);
    }

    #[test]
    fn an_agent_that_exits_without_acknowledging_fails_the_update() {
        let mut w = Wait::default();
        assert_eq!(w.step(at(2, false, false), None), Decision::Fail(LEFT_WITHOUT_ACK));
    }

    #[test]
    fn force_stops_the_agent_once_and_its_exit_counts_as_drained() {
        let mut w = Wait::default();
        assert_eq!(w.step(working(1), Some(Input::Force)), Decision::StopAgent);
        assert!(w.forced());
        assert_eq!(w.step(working(2), Some(Input::Force)), Decision::Wait, "a second click stops nothing twice");
        assert_eq!(w.step(working(12), None), Decision::Renew { refresh_banner: false }, "the banner keeps saying the work is cut short");
        assert_eq!(w.step(at(13, false, false), None), Decision::Drained);
    }

    #[test]
    fn postpone_withdraws_and_ends_as_soon_as_a_late_acknowledging_agent_exits() {
        let mut w = Wait::default();
        assert_eq!(w.step(working(30), Some(Input::Postpone)), Decision::Withdraw);
        assert!(w.postponing());
        // the agent acknowledged a moment before the withdrawal: it will exit, wait for it
        assert_eq!(w.step(at(40, true, true), None), Decision::Wait);
        assert_eq!(w.step(at(89, true, true), Some(Input::Force)), Decision::Wait, "buttons no longer matter");
        assert_eq!(w.step(at(91, false, true), None), Decision::Postponed);
    }

    #[test]
    fn postpone_gives_an_acknowledged_agent_a_minute_and_any_other_five_seconds() {
        let mut w = Wait::default();
        w.step(working(100), Some(Input::Postpone));
        assert_eq!(w.step(at(104, true, false), None), Decision::Wait);
        assert_eq!(w.step(at(105, true, false), None), Decision::Postponed);
        let mut w = Wait::default();
        w.step(working(100), Some(Input::Postpone));
        assert_eq!(w.step(at(159, true, true), None), Decision::Wait);
        assert_eq!(w.step(at(160, true, true), None), Decision::Postponed);
    }

    #[test]
    fn postpone_after_force_still_postpones() {
        let mut w = Wait::default();
        w.step(working(1), Some(Input::Force));
        assert_eq!(w.step(working(2), Some(Input::Postpone)), Decision::Withdraw);
        assert_eq!(w.step(at(3, false, false), None), Decision::Postponed, "the agent stopped by force is started again by the worker");
    }

    #[test]
    fn closing_the_control_center_fails_the_wait_and_the_team_goes_on() {
        let mut w = Wait::default();
        assert_eq!(w.step(working(1), Some(Input::Closed)), Decision::Fail(UI_CLOSED));
    }

    #[test]
    fn after_a_day_the_update_gives_up_and_stays_prepared() {
        let mut w = Wait::default();
        assert_eq!(w.step(working(GIVE_UP_AFTER.as_secs() + 1), None), Decision::Fail(STILL_WORKING));
    }

    #[test]
    fn a_postpone_that_arrives_with_the_exit_still_postpones() {
        let mut w = Wait::default();
        assert_eq!(w.step(at(1, false, true), Some(Input::Postpone)), Decision::Postponed);
        let mut w = Wait::default();
        assert_eq!(w.step(at(1, false, true), Some(Input::Force)), Decision::Drained);
    }
}
