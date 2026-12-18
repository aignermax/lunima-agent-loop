use super::{
    cache, install,
    model::{self, Pending},
    Status,
};
use super::wait::{Decision, Input, Observation, Wait};
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub enum Command {
    Check,
    Install,
    /// "Verschieben": withdraw the drain request, the team goes on working
    Cancel,
    /// "Sofort aktualisieren": stop the agent now; it resumes its work after the update
    Force,
}
pub struct Worker {
    pub state: Arc<Mutex<Status>>,
    pub tx: mpsc::Sender<Command>,
    home: PathBuf,
    pub eligibility: Arc<Mutex<Option<Result<(), String>>>>,
}

impl Worker {
    #[cfg(test)]
    pub(super) fn fixture(status: Status) -> Self {
        let (tx, _rx) = mpsc::channel();
        Self {
            state: Arc::new(Mutex::new(status)),
            tx,
            home: PathBuf::from("fixture"),
            eligibility: Arc::new(Mutex::new(Some(Ok(())))),
        }
    }
    pub fn start(home: PathBuf, barrier: crate::collector::Handle) -> Self {
        let state = Arc::new(Mutex::new(Status::Checking));
        let (tx, rx) = mpsc::channel();
        let shared = state.clone();
        let eligibility = Arc::new(Mutex::new(None));
        let eligible = eligibility.clone();
        let worker_home = home.clone();
        std::thread::spawn(move || {
            *eligible.lock().unwrap_or_else(|p| p.into_inner()) = Some(install::supported());
            run(worker_home, shared, rx, barrier)
        });
        Self {
            state,
            tx,
            home,
            eligibility,
        }
    }
    pub fn status(&self) -> Status {
        self.state.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }
    pub fn send(&self, c: Command) {
        if matches!(c, Command::Cancel | Command::Force) {
            let state = self.state.lock().unwrap_or_else(|p| p.into_inner());
            if matches!(*state, Status::Waiting(..)) {
                let _ = self.tx.send(c);
            }
            return;
        }
        let _ = self.tx.send(c);
    }
    pub fn home(&self) -> PathBuf {
        self.home.clone()
    }
    /// Quitting while the team drains for an update: withdraw the request first, or an agent
    /// that already finished draining would stay stopped until the next start.
    pub fn postpone_before_quit(&self) {
        if !matches!(self.status(), Status::Waiting(..)) {
            return;
        }
        self.send(Command::Cancel);
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline && matches!(self.status(), Status::Waiting(..) | Status::Postponing) {
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

fn put(state: &Mutex<Status>, s: Status) {
    *state.lock().unwrap_or_else(|p| p.into_inner()) = s;
}
fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn run(
    home: PathBuf,
    state: Arc<Mutex<Status>>,
    rx: mpsc::Receiver<Command>,
    barrier: crate::collector::Handle,
) {
    let mut pending = match cache::load(&home) {
        Ok(p) => p,
        Err(e) => {
            put(
                &state,
                Status::Error(format!("Vorbereitetes Update ungültig: {e}")),
            );
            None
        }
    };
    if let Some(p) = &pending {
        put(&state, Status::Ready(p.version.clone()));
        if !cache::root(&home).join("install-failed").exists() && install::supported().is_ok() {
            match apply(&home, p, &state, &rx, &barrier) {
                Ok(()) => put(&state, Status::Ready(p.version.clone())),
                Err(e) => put(&state, Status::Error(e)),
            }
        }
    }
    let mut first = pending.is_none();
    loop {
        let command = if first {
            first = false;
            Command::Check
        } else {
            match rx.recv_timeout(Duration::from_secs(3600)) {
                Ok(c) => c,
                Err(mpsc::RecvTimeoutError::Timeout) => Command::Check,
                Err(mpsc::RecvTimeoutError::Disconnected) => return,
            }
        };
        match command {
            Command::Check => {
                put(&state, Status::Checking);
                match check_and_download(&home, &state) {
                    Ok(Some(p)) => {
                        put(&state, Status::Ready(p.version.clone()));
                        pending = Some(p);
                    }
                    Ok(None) => put(
                        &state,
                        match &pending {
                            Some(p) => Status::Ready(p.version.clone()),
                            None => Status::Current,
                        },
                    ),
                    Err(e) => put(&state, Status::Error(format!("Update-Prüfung: {e}"))),
                }
            }
            Command::Install => {
                if let Some(p) = &pending {
                    match apply(&home, p, &state, &rx, &barrier) {
                        Ok(()) => put(&state, Status::Ready(p.version.clone())),
                        Err(e) => put(&state, Status::Error(e)),
                    }
                } else {
                    put(&state,Status::Error("Kein Update vorbereitet. Bitte zuerst erneut prüfen.".into()));
                }
            }
            // left over from a wait that already ended (its outcome is shown): nothing to do
            Command::Cancel | Command::Force => {}
        }
    }
}

fn check_and_download(home: &Path, state: &Mutex<Status>) -> Result<Option<Pending>, String> {
    let Some(p) = cache::check()? else {
        return Ok(None);
    };
    let path = p.path(
        &cache::root(home),
        std::env::consts::OS,
        std::env::consts::ARCH,
    )?;
    if model::verify(&path, p.size, &p.sha256).is_err() {
        put(state, Status::Downloading(p.version.clone()));
        cache::download(home, &p)?;
    } else {
        team_core::state::write_atomic(
            &cache::root(home).join("pending.json"),
            &serde_json::to_vec(&p).map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(Some(p))
}

/// What the agent is still finishing, for the waiting banner: "Coder: #345 seit 13:08".
fn busy(state_dir: &Path) -> Vec<String> {
    crate::core::agent_files::read_heartbeats(state_dir)
        .iter()
        .filter(|(_, h)| h.state == "working")
        .map(|(role, h)| {
            let what = match h.detail.get("issue").and_then(|v| v.as_u64()) {
                Some(n) => format!("#{n}"),
                None => "einer Aufgabe".into(),
            };
            let since = h.since.map(|t| format!(" seit {}", t.format("%H:%M"))).unwrap_or_default();
            format!("{} arbeitet an {what}{since}", crate::core::team::role_label(role))
        })
        .collect()
}

/// Waits for the team to finish its running work, then hands over to the installer and
/// exits. Returns `Ok(())` only when Max postponed the update (the team goes on working).
fn apply(
    home: &Path,
    p: &Pending,
    state: &Mutex<Status>,
    rx: &mpsc::Receiver<Command>,
    barrier: &crate::collector::Handle,
) -> Result<(), String> {
    struct ReleasePreparation<'a>(&'a std::sync::atomic::AtomicBool,Arc<std::sync::atomic::AtomicBool>);
    impl Drop for ReleasePreparation<'_> {
        fn drop(&mut self) {self.1.store(false,std::sync::atomic::Ordering::SeqCst);self.0.store(false,std::sync::atomic::Ordering::SeqCst);}
    }
    let active=Arc::new(std::sync::atomic::AtomicBool::new(true));
    let _preparation=ReleasePreparation(&barrier.shared.update_preparing,active.clone());
    install::supported()?;
    let package = p.path(
        &cache::root(home),
        std::env::consts::OS,
        std::env::consts::ARCH,
    )?;
    model::verify(&package, p.size, &p.sha256)?;
    let (done, wait) = mpsc::channel();
    barrier.send(crate::collector::Action::Barrier(done, active.clone()));
    wait.recv_timeout(Duration::from_secs(30))
        .map_err(|_| "Einstellungen werden noch gespeichert; bitte erneut versuchen")??;
    let dir = home.join("state");
    let token = format!("{}-{}", std::process::id(), now());
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let agent = crate::sys::process::running_agent(&dir);
    let write_request = || team_core::state::request_drain(&dir, &token, now()).map_err(|e| e.to_string());
    write_request()?;
    put(state, Status::Waiting(p.version.clone(), busy(&dir)));
    let outcome = (|| {
        if let Some(pid) = agent {
            let start = Instant::now();
            let mut wait = Wait::default();
            let mut input = None;
            loop {
                let alive = crate::sys::process::is_agent(pid);
                let seen = Observation { alive, acknowledged: team_core::state::drain_acknowledged(&dir, &token, pid), elapsed: start.elapsed() };
                match wait.step(seen, input.take()) {
                    Decision::Wait => {}
                    Decision::Renew { refresh_banner } => {
                        write_request()?;
                        if refresh_banner {
                            put(state, Status::Waiting(p.version.clone(), busy(&dir)));
                        }
                    }
                    Decision::StopAgent => {
                        put(state, Status::Waiting(p.version.clone(), vec!["Laufende Arbeit wird unterbrochen; der Agent setzt sie nach dem Update fort".into()]));
                        let exe = crate::sys::agent_service::find_exe().ok_or("lunima-team-agent nicht gefunden")?;
                        let info = crate::sys::agent_service::query().ok();
                        crate::sys::agent_service::control(crate::sys::agent_service::Verb::Stop, &exe, info.as_ref(), &dir)?;
                    }
                    Decision::Withdraw => {
                        put(state, Status::Postponing);
                        team_core::state::withdraw_drain(&dir);
                    }
                    Decision::Drained => break,
                    Decision::Postponed => return Ok(()),
                    Decision::Fail(why) => return Err(why.into()),
                }
                if wait.postponing() {
                    std::thread::sleep(Duration::from_millis(200));
                    continue;
                }
                input = match rx.recv_timeout(Duration::from_millis(500)) {
                    Ok(Command::Cancel) => Some(Input::Postpone),
                    Ok(Command::Force) => Some(Input::Force),
                    Ok(Command::Check | Command::Install) | Err(mpsc::RecvTimeoutError::Timeout) => None,
                    Err(mpsc::RecvTimeoutError::Disconnected) => Some(Input::Closed),
                };
            }
        }
        model::verify(&package, p.size, &p.sha256)?;
        // Freeze cancellation under the same lock used by the button's sender. Every
        // accepted postpone request is consumed before a helper can be launched.
        {
            let mut view = state.lock().unwrap_or_else(|p| p.into_inner());
            if rx.try_iter().any(|c| matches!(c, Command::Cancel)) {
                return Ok(());
            }
            // disables the window: nothing can be edited after the save below
            *view = Status::Handoff;
        }
        // the window stayed usable while the team finished: save what was changed meanwhile
        let (done, wait) = mpsc::channel();
        barrier.send(crate::collector::Action::Barrier(done, active.clone()));
        wait.recv_timeout(Duration::from_secs(30)).map_err(|_| "Einstellungen werden noch gespeichert; bitte erneut versuchen")??;
        // a daemon restarted meanwhile (task restart policy) must still find the request
        write_request()?;
        install::launch(&package, home, &token, agent.is_some())?;
        put(state, Status::Installing);
        // Hidden tray windows may stop painting. Handoff must not depend on another UI frame.
        // The collector barrier above has already persisted pending settings.
        std::process::exit(0)
    })();
    // only a postponed or failed update gets here (a launched installer exits the UI)
    {
        team_core::state::withdraw_drain(&dir);
        // A helper launch failure after successful drain must not leave the team stopped.
        if agent.is_some_and(|pid| !crate::sys::process::is_agent(pid)) {
            if let Some(exe) = crate::sys::agent_service::find_exe() {
                let _ = crate::sys::agent_service::control(
                    crate::sys::agent_service::Verb::Start,
                    &exe,
                    None,
                    &dir,
                );
            }
        }
    }
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn the_waiting_banner_names_what_each_working_role_does() {
        let dir = tempfile::tempdir().unwrap();
        let now = chrono::Local::now();
        let since = now.format("%Y-%m-%dT13:08:00%:z").to_string();
        let beat = |role: &str, state: &str, detail: serde_json::Value| {
            let body = serde_json::json!({"role": role, "pid": 1, "state": state, "detail": detail, "since": since, "updated": now.to_rfc3339()});
            std::fs::write(dir.path().join(team_core::state::status_file(role)), body.to_string()).unwrap();
        };
        beat("coder", "working", serde_json::json!({"issue": 345}));
        beat("qa", "idle", serde_json::json!({}));
        beat("product-owner", "working", serde_json::json!({}));
        assert_eq!(busy(dir.path()), vec!["Coder arbeitet an #345 seit 13:08".to_string(), "Product Owner arbeitet an einer Aufgabe seit 13:08".to_string()]);
    }
}
