//! The process table for the memory overview: every process with its parent, memory and
//! command line (sysinfo, on Windows and Linux alike).

use crate::core::memory::{Proc, ProcId};
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

/// Keeps the table between rounds: command lines are read once per process, not every time.
pub struct Table {
    sys: Option<System>,
}

impl Default for Table {
    fn default() -> Self {
        Self::new()
    }
}

impl Table {
    pub fn new() -> Self {
        Self { sys: System::new().ok() }
    }

    fn refresh(&mut self) -> Option<&System> {
        let sys = self.sys.as_mut()?;
        sys.refresh_processes_specifics(ProcessesToUpdate::All, true, ProcessRefreshKind::nothing().with_memory().with_cmd(UpdateKind::OnlyIfNotSet).with_exe(UpdateKind::OnlyIfNotSet));
        Some(sys)
    }

    /// All processes now (empty where the platform offers no process list).
    pub fn processes(&mut self) -> Vec<Proc> {
        let Some(sys) = self.refresh() else { return Vec::new() };
        sys.processes()
            .values()
            .map(|p| Proc {
                id: ProcId { pid: p.pid().as_u32(), started: p.start_time() },
                parent: p.parent().map(Pid::as_u32),
                name: p.name().to_string_lossy().into_owned(),
                cmd: command_line(p),
                bytes: p.memory(),
            })
            .collect()
    }

    /// Ends exactly these processes: each one only if its pid still belongs to the process
    /// that was listed (same start time), so a reused pid is never hit. Returns how many ended.
    pub fn kill(&mut self, targets: &[ProcId]) -> usize {
        let Some(sys) = self.refresh() else { return 0 };
        targets
            .iter()
            .filter(|t| sys.process(Pid::from_u32(t.pid)).is_some_and(|p| p.start_time() == t.started && p.kill()))
            .count()
    }
}

/// The command line, at most 400 characters (enough to recognise a server by its script).
fn command_line(p: &sysinfo::Process) -> String {
    let joined = p.cmd().iter().map(|a| a.to_string_lossy()).collect::<Vec<_>>().join(" ");
    let text = if joined.is_empty() { p.exe().map(|e| e.display().to_string()).unwrap_or_default() } else { joined };
    text.chars().take(400).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_table_contains_this_process_with_its_memory() {
        let mut table = Table::new();
        let me = std::process::id();
        let all = table.processes();
        let own = all.iter().find(|p| p.id.pid == me).expect("own process listed");
        assert!(own.bytes > 0);
        assert!(own.parent.is_some());
    }

    #[test]
    fn a_reused_pid_is_not_killed() {
        let mut table = Table::new();
        let me = std::process::id();
        let started = table.processes().iter().find(|p| p.id.pid == me).unwrap().id.started;
        // same pid, other start time: a different process that got the pid later
        assert_eq!(table.kill(&[ProcId { pid: me, started: started + 1 }]), 0);
    }
}
