//! Which role started which child process. The agent runs every role on its own thread,
//! named after the role, so the Control Center can't tell from the process tree whose
//! build or Claude session a process belongs to. Every child the agent starts is listed in
//! `state/children.json` while it runs: `[{"pid": 4711, "role": "coder"}, …]`. The
//! Control Center attributes a child's whole subtree to that role.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::cell::RefCell;
use std::sync::Mutex;

pub const FILE: &str = "children.json";

/// Role of a child started outside a role thread (startup, update checks).
pub const AGENT: &str = "agent";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub pid: u32,
    pub role: String,
}

struct Registry {
    /// `None` until the daemon configures it: one-off commands and tests write nothing
    file: Option<PathBuf>,
    entries: Vec<Entry>,
}

static REGISTRY: Mutex<Registry> = Mutex::new(Registry { file: None, entries: Vec::new() });

fn lock() -> std::sync::MutexGuard<'static, Registry> {
    REGISTRY.lock().unwrap_or_else(|e| e.into_inner())
}

/// The daemon's state folder; starts an empty list (entries of an earlier run are stale).
pub fn configure(state_dir: &Path) {
    let mut r = lock();
    r.file = Some(state_dir.join(FILE));
    r.entries.clear();
    save(&r);
}

fn save(r: &Registry) {
    let (Some(file), Ok(json)) = (&r.file, serde_json::to_vec(&r.entries)) else { return };
    // the Control Center may be reading the file: a failed rename is retried once
    for attempt in 0..2 {
        if crate::state::write_atomic(file, &json).is_ok() {
            return;
        }
        if attempt == 0 {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }
}

thread_local! {
    static ROLE: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// For helper threads a role starts (a shell command, a chat answer): their children count
/// for that role, not for the unnamed thread.
pub fn set_role(role: &str) {
    ROLE.with(|r| *r.borrow_mut() = Some(role.to_string()));
}

/// The role of the calling thread: the one set with `set_role`, else the thread's name
/// (role threads are named after their role), else `AGENT`.
pub fn current_role() -> String {
    if let Some(role) = ROLE.with(|r| r.borrow().clone()) {
        return role;
    }
    match std::thread::current().name() {
        Some(name) if name != "main" => name.to_string(),
        _ => AGENT.to_string(),
    }
}

/// Lists `pid` under the calling thread's role until the returned guard is dropped.
#[must_use = "the child is listed only while the guard lives"]
pub fn track(pid: u32) -> Tracked {
    let mut r = lock();
    if r.file.is_some() {
        r.entries.push(Entry { pid, role: current_role() });
        save(&r);
    }
    Tracked(pid)
}

pub struct Tracked(u32);

impl Drop for Tracked {
    fn drop(&mut self) {
        let mut r = lock();
        let before = r.entries.len();
        r.entries.retain(|e| e.pid != self.0);
        if r.entries.len() != before {
            save(&r);
        }
    }
}

/// What the agent listed (empty when the file is missing or unreadable).
pub fn read(state_dir: &Path) -> Vec<Entry> {
    std::fs::read(state_dir.join(FILE)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_child_is_listed_under_its_thread_role_while_it_runs() {
        let dir = tempfile::tempdir().unwrap();
        configure(dir.path());
        assert!(read(dir.path()).is_empty());
        let state = dir.path().to_path_buf();
        std::thread::Builder::new()
            .name("coder".into())
            .spawn(move || {
                let guard = track(4711);
                // other tests may spawn children meanwhile: look only at ours
                assert!(read(&state).contains(&Entry { pid: 4711, role: "coder".into() }));
                drop(guard);
                assert!(!read(&state).iter().any(|e| e.pid == 4711), "a finished child leaves the list");
            })
            .unwrap()
            .join()
            .unwrap();
        // the registry is global: leave it unconfigured for other tests
        lock().file = None;
    }

    #[test]
    fn unnamed_threads_count_as_the_agent() {
        let role = std::thread::spawn(current_role).join().unwrap();
        assert_eq!(role, AGENT);
    }

    #[test]
    fn a_helper_thread_counts_for_the_role_that_started_it() {
        let role = std::thread::Builder::new()
            .name("qa".into())
            .spawn(|| {
                let role = current_role();
                std::thread::spawn(move || {
                    set_role(&role);
                    current_role()
                })
                .join()
                .unwrap()
            })
            .unwrap()
            .join()
            .unwrap();
        assert_eq!(role, "qa");
    }
}
