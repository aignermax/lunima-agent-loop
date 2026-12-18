//! Is a pid a running `lunima-team-agent`? (pid files survive crashes, pids get reused)

/// The process exists and its executable is the team agent.
pub fn is_agent(pid: u32) -> bool {
    image_name(pid).is_some_and(|n| n.to_lowercase().contains("lunima-team-agent"))
}

/// The daemon's pid from `state/agent.pid`, if that process is still the team agent.
pub fn running_agent(state_dir: &std::path::Path) -> Option<u32> {
    team_core::state::read_agent_pid(state_dir).filter(|pid| is_agent(*pid))
}


#[cfg(windows)]
fn image_name(pid: u32) -> Option<String> {
    use windows_sys::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
    use windows_sys::Win32::System::Threading::{GetExitCodeProcess, OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION};
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return None;
        }
        let mut code = 0u32;
        let alive = GetExitCodeProcess(h, &mut code) != 0 && code == STILL_ACTIVE as u32;
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let named = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, buf.as_mut_ptr(), &mut len) != 0;
        CloseHandle(h);
        (alive && named).then(|| String::from_utf16_lossy(&buf[..len as usize]))
    }
}

#[cfg(not(windows))]
fn image_name(pid: u32) -> Option<String> {
    let cmdline = std::fs::read(format!("/proc/{pid}/cmdline")).ok()?;
    let argv0 = cmdline.split(|b| *b == 0).next()?;
    Some(String::from_utf8_lossy(argv0).into_owned())
}

/// Ends the agent process (Linux stop without systemd).
pub fn terminate(pid: u32) {
    if !is_agent(pid) {
        return;
    }
    #[cfg(not(windows))]
    {
        let _ = std::process::Command::new("kill").args(["-TERM", &pid.to_string()]).status();
    }
    #[cfg(windows)]
    {
        let _ = team_core::proc::command("taskkill").args(["/PID", &pid.to_string(), "/T", "/F"]).status();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn this_test_process_is_not_the_agent() {
        assert!(image_name(std::process::id()).is_some());
        assert!(!is_agent(std::process::id()));
        assert!(!is_agent(4_294_967));
    }

    #[test]
    fn the_pid_file_counts_only_while_it_names_a_running_agent() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(running_agent(dir.path()), None);
        team_core::state::write_agent_pid(dir.path(), std::process::id()).unwrap();
        assert_eq!(team_core::state::read_agent_pid(dir.path()), Some(std::process::id()));
        assert_eq!(running_agent(dir.path()), None, "a live pid of another program is not the agent");
        team_core::state::write_agent_pid(dir.path(), 4_294_967).unwrap();
        assert_eq!(running_agent(dir.path()), None);
    }
}
