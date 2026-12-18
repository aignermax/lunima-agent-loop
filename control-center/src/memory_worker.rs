//! Third background worker: measures memory every few seconds (the process table takes a
//! moment, so neither a click nor the GitHub round waits for it) and keeps the 24-hour
//! history. Separate from the other two workers for the same reason they are separate.

use crate::collector::Shared;
use crate::core::agent_files;
use crate::core::memory::{self, Input};
use crate::core::memory_history::History;
use crate::sys::procs::Table;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::Arc;
use std::time::Duration;
use team_core::paths::Paths;

const EVERY: Duration = Duration::from_secs(15);

pub struct MemoryWorker {
    pub shared: Arc<Shared>,
    pub paths: Paths,
    pub on_change: Arc<dyn Fn() + Send + Sync>,
}

impl MemoryWorker {
    /// Every `EVERY`, and right away when woken (after a cleanup).
    pub fn run(self, rx: Receiver<()>) {
        let mut table = Table::new();
        let mut history = History::load(&self.paths.state());
        loop {
            self.refresh(&mut table, &mut history);
            match rx.recv_timeout(EVERY) {
                Ok(()) => while rx.try_recv().is_ok() {},
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
    }

    fn refresh(&self, table: &mut Table, history: &mut History) {
        let Some(mem) = team_core::mem::current() else { return };
        let procs = table.processes();
        let state = self.paths.state();
        let resources = self.shared.snapshot.lock().expect("snapshot lock").cfg().map(|c| (c.resources.min_free_mb, c.resources.start_free_mb)).unwrap_or((0, 0));
        let agent_pid = agent_files::agent_pid(&state).filter(|pid| crate::sys::process::is_agent(*pid));
        let children = team_core::children::read(&state);
        let now = chrono::Utc::now().timestamp();
        let view = memory::analyze(&Input { procs: &procs, mem, floors: memory::floors(mem.total_mb, resources.0, resources.1), agent_pid, children: &children, now: now.max(0) as u64 });
        history.push(now, view.used_mb(), view.agent.as_ref().map_or(0, |a| a.bytes / (1024 * 1024)));
        let samples = Arc::new(history.samples().to_vec());
        self.shared.snapshot.lock().expect("snapshot lock").memory = Some(view);
        self.shared.snapshot.lock().expect("snapshot lock").memory_history = samples;
        (self.on_change)();
    }
}
