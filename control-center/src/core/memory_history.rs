//! Memory over the last 24 hours: one sample per minute (the highest use within it, so a
//! short peak isn't averaged away), kept in `state/memory-history.json` so a restart of the
//! Control Center doesn't start the chart from scratch.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub const FILE: &str = "memory-history.json";
pub const SPAN_SECS: i64 = 24 * 3600;
/// Written at most this often (and on the first sample).
const SAVE_EVERY_SECS: i64 = 300;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Sample {
    /// unix seconds, start of the minute
    pub at: i64,
    pub used_mb: u64,
    /// the agent and everything it started
    pub agent_mb: u64,
}

pub struct History {
    path: PathBuf,
    samples: Vec<Sample>,
    saved: Option<i64>,
}

impl History {
    pub fn load(state_dir: &Path) -> Self {
        let path = state_dir.join(FILE);
        let samples = std::fs::read(&path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        Self { path, samples, saved: None }
    }

    /// Adds a measurement at `now` (unix seconds), drops what is older than 24 hours and
    /// saves now and then.
    pub fn push(&mut self, now: i64, used_mb: u64, agent_mb: u64) {
        let minute = now - now.rem_euclid(60);
        match self.samples.last_mut() {
            Some(last) if last.at == minute => {
                last.used_mb = last.used_mb.max(used_mb);
                last.agent_mb = last.agent_mb.max(agent_mb);
            }
            _ => self.samples.push(Sample { at: minute, used_mb, agent_mb }),
        }
        self.samples.retain(|s| now - s.at <= SPAN_SECS);
        if self.saved.is_none_or(|t| now - t >= SAVE_EVERY_SECS) {
            self.saved = Some(now);
            if let Ok(json) = serde_json::to_vec(&self.samples) {
                let _ = team_core::state::write_atomic(&self.path, &json);
            }
        }
    }

    pub fn samples(&self) -> &[Sample] {
        &self.samples
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_sample_per_minute_keeps_the_peak() {
        let dir = tempfile::tempdir().unwrap();
        let mut h = History::load(dir.path());
        h.push(120, 1000, 100);
        h.push(150, 3000, 50);
        h.push(170, 2000, 300);
        h.push(185, 500, 10);
        assert_eq!(h.samples(), &[Sample { at: 120, used_mb: 3000, agent_mb: 300 }, Sample { at: 180, used_mb: 500, agent_mb: 10 }]);
    }

    #[test]
    fn older_than_a_day_is_dropped_and_the_rest_survives_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let mut h = History::load(dir.path());
        h.push(0, 1000, 100);
        h.push(SPAN_SECS + 120, 2000, 200);
        assert_eq!(h.samples().len(), 1, "the first sample is more than a day old");
        let again = History::load(dir.path());
        assert_eq!(again.samples(), h.samples());
    }
}
