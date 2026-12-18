//! Detached package installation after the caller has safely drained the daemon.

use std::{
    fs,
    io::Write,
    path::Path,
    process::{Command, Stdio},
};

pub fn supported() -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| format!("Programmpfad nicht lesbar: {e}"))?;
    let exe = text_path(&exe)?;
    #[cfg(windows)]
    {
        let dirs = windows_install_dirs()?;
        if !windows_eligible(exe, &dirs, true) {
            return Err("Updates nur für die MSI-Installation (Lunima Team unter AppData\\Local\\Programs); nicht für Cargo-Builds".into());
        }
        let out = command("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-Command", MSI_REGISTERED])
            .output()
            .map_err(|e| format!("MSI-Registrierung nicht prüfbar: {e}"))?;
        if !out.status.success()
            || !windows_eligible(
                exe,
                &dirs,
                String::from_utf8_lossy(&out.stdout).trim() == "registered",
            )
        {
            return Err("Lunima Team ist nicht als MSI installiert".into());
        }
        return Ok(());
    }
    #[cfg(target_os = "linux")]
    {
        if !linux_eligible(exe, true) {
            return Err("Updates nur für die .deb-Installation unter /usr/bin/lunima-po; nicht für Cargo-Builds".into());
        }
        if !Path::new("/usr/bin/pkexec").is_file() {
            return Err("Für Updates fehlt pkexec. Bitte das Paket pkexec installieren".into());
        }
        if !Path::new("/usr/bin/flock").is_file() {
            return Err("Für Updates fehlt flock (Paket util-linux)".into());
        }
        let status = command("/usr/bin/dpkg-query")
            .args(["--show", "--showformat=${Status}", "lunima-team"])
            .output()
            .map_err(|e| format!("Debian-Paketstatus nicht prüfbar: {e}"))?;
        let owner = command("/usr/bin/dpkg-query")
            .args(["--search", "/usr/bin/lunima-po"])
            .output()
            .map_err(|e| format!("Debian-Paketzuordnung nicht prüfbar: {e}"))?;
        let owned = String::from_utf8_lossy(&owner.stdout).lines().any(|line| {
            line.split_once(": ").is_some_and(|(pkg, file)| {
                pkg.split(':').next() == Some("lunima-team") && file == "/usr/bin/lunima-po"
            })
        });
        if status.status.success()
            && owner.status.success()
            && owned
            && linux_eligible(
                exe,
                String::from_utf8_lossy(&status.stdout).trim() == "install ok installed",
            )
        {
            return Ok(());
        }
        return Err(
            "/usr/bin/lunima-po gehört nicht zum installierten .deb-Paket lunima-team".into(),
        );
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = exe;
        Err("Paket-Updates nur unter Windows und Debian-Linux verfügbar".into())
    }
}

/// Where the per-user MSI installs (first) and where the former per-machine MSI did.
/// An update from the old location installs the per-user package and moves the team there.
#[cfg(windows)]
fn windows_install_dirs() -> Result<[String; 2], String> {
    let local = std::env::var("LOCALAPPDATA").map_err(|_| "LOCALAPPDATA nicht gesetzt")?;
    let pf = std::env::var("ProgramW6432")
        .or_else(|_| std::env::var("ProgramFiles"))
        .map_err(|_| "Programme-Ordner nicht gefunden")?;
    Ok([format!("{local}\\Programs\\Lunima Team"), format!("{pf}\\Lunima Team")])
}

/// The binaries the update leaves behind: the per-user install folder on Windows (also when
/// this app still runs from the old per-machine folder), this app's own folder elsewhere.
fn installed_binaries(ui: &Path) -> Result<(std::path::PathBuf, std::path::PathBuf), String> {
    #[cfg(windows)]
    let dir = std::path::PathBuf::from(&windows_install_dirs()?[0]);
    #[cfg(not(windows))]
    let dir = ui.parent().ok_or("Programmordner fehlt")?.to_path_buf();
    let _ = ui;
    let names = if cfg!(windows) {
        ("lunima-po.exe", "lunima-team-agent.exe")
    } else {
        ("lunima-po", "lunima-team-agent")
    };
    Ok((dir.join(names.0), dir.join(names.1)))
}

/// The caller must finish draining before calling, then quit the UI on `Ok`.
/// On Windows nothing elevates (per-user MSI); on Linux only dpkg does. The detached
/// supervisor retains this user's identity, environment, session bus and credentials for
/// all recovery/relaunches.
pub fn launch(package: &Path, home: &Path, token: &str, restart_agent: bool) -> Result<(), String> {
    let result = prepare_and_spawn(package, home, token, restart_agent);
    if let Err(error) = &result {
        // The UI remains alive when launch fails, so do not spawn a second UI.
        let updates = home.join("updates");
        let _ = fs::create_dir_all(&updates);
        let message = format!("{token}\n{error}\n");
        let _ = fs::write(updates.join("install-failed"), &message);
        if let Ok(mut log) = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(updates.join("install.log"))
        {
            let _ = log.write_all(message.as_bytes());
        }
        let state = home.join("state");
        team_core::state::withdraw_drain(&state);
        team_core::state::remove_drain_ack(&state);
        if restart_agent {
            let _ = recover_daemon(home);
        }
    }
    result
}

fn prepare_and_spawn(
    package: &Path,
    home: &Path,
    token: &str,
    restart_agent: bool,
) -> Result<(), String> {
    supported()?;
    if token.is_empty() || token.contains('\0') {
        return Err("Invalid update token".into());
    }
    let package = package
        .canonicalize()
        .map_err(|e| format!("Update package: {e}"))?;
    let ext = if cfg!(windows) { "msi" } else { "deb" };
    if !package.is_file() || package.extension().and_then(|e| e.to_str()) != Some(ext) {
        return Err(format!("Expected an existing .{ext} update package"));
    }
    let home = home
        .canonicalize()
        .map_err(|e| format!("Update home: {e}"))?;
    let prev_ui = std::env::current_exe().map_err(|e| e.to_string())?;
    let prev_daemon = prev_ui.with_file_name(if cfg!(windows) {
        "lunima-team-agent.exe"
    } else {
        "lunima-team-agent"
    });
    let (ui, daemon) = installed_binaries(&prev_ui)?;
    // A task running plain `run` uses the agent's built-in default, not whatever
    // LUNIMA_TEAM_HOME this process may have inherited.
    let builtin = if cfg!(windows) { std::env::var_os("LOCALAPPDATA").map(|d| std::path::PathBuf::from(d).join("lunima-team")) } else { None };
    let default_home = builtin
        .or_else(team_core::paths::Paths::default_root)
        .and_then(|d| d.canonicalize().ok())
        .is_some_and(|d| d == home);
    let updates = home.join("updates");
    fs::create_dir_all(&updates).map_err(|e| e.to_string())?;
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_nanos();
    let handoff = format!("install-helper-{}-{nonce}", std::process::id());
    let install = Install {
        package: text_path(&package)?,
        home: text_path(&home)?,
        token,
        ui: text_path(&ui)?,
        daemon: text_path(&daemon)?,
        prev_ui: text_path(&prev_ui)?,
        prev_daemon: text_path(&prev_daemon)?,
        default_home,
        ui_pid: std::process::id(),
        restart_agent,
        handoff: &handoff,
    };
    let script = updates.join(format!(
        "{handoff}.{}",
        if cfg!(windows) { "ps1" } else { "sh" }
    ));
    let ready = updates.join(format!("{handoff}.ready"));
    let abort = updates.join(format!("{handoff}.abort"));
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&script).map_err(|e| e.to_string())?;
    let contents = if cfg!(windows) {
        format!("\u{feff}{}", windows_script(&install))
    } else {
        linux_script(&install)
    };
    file.write_all(contents.as_bytes())
        .and_then(|_| file.sync_all())
        .map_err(|e| e.to_string())?;
    drop(file);
    let mut helper = if cfg!(windows) {
        let mut cmd = command("powershell.exe");
        cmd.args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-File",
        ])
        .arg(&script);
        cmd
    } else {
        let mut cmd = command("/bin/sh");
        cmd.arg(&script);
        cmd
    };
    detach(&mut helper);
    helper
        .current_dir(&home)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut child = helper
        .spawn()
        .map_err(|e| format!("Installer-Helfer konnte nicht gestartet werden: {e}"))?;
    wait_ready(
        &mut child,
        &ready,
        &abort,
        token,
        std::time::Duration::from_secs(15),
    )
}

fn wait_ready(
    child: &mut std::process::Child,
    ready: &Path,
    abort: &Path,
    token: &str,
    timeout: std::time::Duration,
) -> Result<(), String> {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        let failure = match child.try_wait() {
            Ok(Some(status)) => Some(format!("Installer-Helfer vor Übergabe beendet: {status}")),
            Err(e) => Some(format!("Installer-Helfer nicht erreichbar: {e}")),
            Ok(None) if std::time::Instant::now() >= deadline => {
                Some("Installer-Helfer nicht bereit; Update bleibt vorbereitet".into())
            }
            Ok(None) => None,
        };
        if let Some(error) = failure {
            // Cooperative cancellation: a late helper must never install after
            // the UI has decided to stay open. Never terminate user processes.
            let _ = fs::write(abort, token);
            return Err(error);
        }
        if fs::read_to_string(ready).is_ok_and(|value| value == token) {
            let _ = fs::remove_file(ready);
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

fn text_path(path: &Path) -> Result<&str, String> {
    let path = path
        .to_str()
        .ok_or("Update-Pfade müssen gültiges Unicode enthalten")?;
    if path.contains('\0') {
        return Err("Update-Pfade dürfen kein NUL enthalten".into());
    }
    #[cfg(windows)]
    let path = path
        .strip_prefix(r"\\?\")
        .filter(|p| p.as_bytes().get(1) == Some(&b':'))
        .unwrap_or(path);
    Ok(path)
}

fn command(program: impl AsRef<std::ffi::OsStr>) -> Command {
    let command = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let mut command = command;
        command.creation_flags(0x0800_0000);
        command
    }
    #[cfg(not(windows))]
    command
}

fn detach(command: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // Break away from a UI job object as well as its console. Failure to
        // break away is surfaced to the caller, never silently attached to it.
        command.creation_flags(0x0800_0000 | 0x0000_0200 | 0x0100_0000);
    }
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::process::CommandExt;
        unsafe extern "C" {
            fn setsid() -> i32;
        }
        // setsid is async-signal-safe; no allocation or locks after fork.
        unsafe {
            command.pre_exec(|| {
                if setsid() < 0 {
                    Err(std::io::Error::last_os_error())
                } else {
                    Ok(())
                }
            });
        }
    }
}

fn recover_daemon(home: &Path) -> Result<(), String> {
    let ui = std::env::current_exe().map_err(|e| e.to_string())?;
    // On a failed handoff the UI still owns recovery. Start directly so a
    // task/unit belonging to another data folder is never resumed.
    let mut daemon = command(ui.with_file_name(if cfg!(windows) {
        "lunima-team-agent.exe"
    } else {
        "lunima-team-agent"
    }));
    daemon
        .args(["run", "--home"])
        .arg(home)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    detach(&mut daemon);
    daemon.spawn().map(|_| ()).map_err(|e| e.to_string())
}

// Product registration is tied to the installer's stable UpgradeCode, rather
// than an unrelated/untrusted ARP display name. ProductState 5 = installed.
#[cfg(windows)]
const MSI_REGISTERED: &str = include_str!("scripts/msi-registered.ps1");

fn windows_eligible(exe: &str, install_dirs: &[String], registered: bool) -> bool {
    let normalize = |s: &str| {
        s.strip_prefix(r"\\?\")
            .unwrap_or(s)
            .replace('/', "\\")
            .to_ascii_lowercase()
    };
    registered
        && install_dirs.iter().any(|dir| {
            normalize(exe)
                == format!("{}\\lunima-po.exe", normalize(dir).trim_end_matches('\\'))
        })
}
#[cfg_attr(not(target_os = "linux"), allow(dead_code))] // the guard is unit-tested on every platform
fn linux_eligible(exe: &str, registered: bool) -> bool {
    registered && exe == "/usr/bin/lunima-po"
}
fn ps_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}
fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\"'\"'"))
}

/// Start-Process joins ArgumentList without escaping: provide a complete native
/// command line, with each argument encoded using Windows CRT quoting rules.
fn windows_arg(s: &str) -> String {
    let mut out = String::from("\"");
    let mut slashes = 0;
    for ch in s.chars() {
        if ch == '\\' {
            slashes += 1;
            continue;
        }
        out.extend(std::iter::repeat_n(
            '\\',
            if ch == '"' { slashes * 2 + 1 } else { slashes },
        ));
        slashes = 0;
        out.push(ch);
    }
    out.extend(std::iter::repeat_n('\\', slashes * 2));
    out.push('"');
    out
}

struct Install<'a> {
    package: &'a str,
    home: &'a str,
    token: &'a str,
    /// the binaries after a successful install
    ui: &'a str,
    daemon: &'a str,
    /// the binaries running now, restarted when the install fails
    prev_ui: &'a str,
    prev_daemon: &'a str,
    /// `home` is the default data folder, so a task running plain `run` belongs to it
    default_home: bool,
    ui_pid: u32,
    restart_agent: bool,
    handoff: &'a str,
}

const WINDOWS_HELPER: &str = include_str!("scripts/install-helper.ps1");
const LINUX_HELPER: &str = include_str!("scripts/install-helper.sh");

/// Fills the `{{name}}` placeholders of a helper script. The names given must be exactly
/// the template's placeholders: a typo on either side is a bug, not an empty string. Values
/// are inserted in one pass, so a value containing `{{` is never read as a placeholder.
fn render(template: &str, values: &[(&str, String)]) -> String {
    let mut out = String::with_capacity(template.len() + 1024);
    let mut used = std::collections::BTreeSet::new();
    let mut rest = template;
    while let Some(start) = rest.find("{{") {
        let end = rest[start..].find("}}").map(|e| start + e).expect("unterminated placeholder in helper script");
        let name = &rest[start + 2..end];
        let value = values.iter().find(|(n, _)| *n == name).unwrap_or_else(|| panic!("no value for placeholder {{{{{name}}}}}"));
        out.push_str(&rest[..start]);
        out.push_str(&value.1);
        used.insert(name);
        rest = &rest[end + 2..];
    }
    out.push_str(rest);
    let unused: Vec<_> = values.iter().map(|(n, _)| *n).filter(|n| !used.contains(n)).collect();
    assert!(unused.is_empty(), "helper script has no placeholder for {unused:?}");
    out
}

/// The shared state files the helpers clear or lock, quoted for the shell.
fn state_files(quote: fn(&str) -> String) -> [(&'static str, String); 3] {
    use team_core::state::{AGENT_LOCK_FILE, UPDATE_DRAINED_FILE, UPDATE_DRAIN_FILE};
    [("drain_file", quote(UPDATE_DRAIN_FILE)), ("drained_file", quote(UPDATE_DRAINED_FILE)), ("agent_lock", quote(AGENT_LOCK_FILE))]
}

fn windows_script(i: &Install<'_>) -> String {
    let log = Path::new(i.home).join("updates").join("install.log");
    let log = log.to_string_lossy();
    let msi_args = format!("/i {} /passive /norestart /L*+v {}", windows_arg(i.package), windows_arg(&log));
    let ui_args = format!("--home {} --updated-relaunch", windows_arg(i.home));
    let agent_args = format!("run --home {}", windows_arg(i.home));
    let flag = |b: bool| if b { "$true" } else { "$false" }.to_string();
    let mut values = vec![
        ("home", ps_quote(i.home)),
        ("token", ps_quote(i.token)),
        ("pid", i.ui_pid.to_string()),
        ("ready", ps_quote(&format!("updates/{}.ready", i.handoff))),
        ("abort", ps_quote(&format!("updates/{}.abort", i.handoff))),
        ("msi_args", ps_quote(&msi_args)),
        ("restart", flag(i.restart_agent)),
        ("daemon", ps_quote(i.daemon)),
        ("prev_daemon", ps_quote(i.prev_daemon)),
        ("agent_args", ps_quote(&agent_args)),
        ("default_home", flag(i.default_home)),
        ("ui", ps_quote(i.ui)),
        ("prev_ui", ps_quote(i.prev_ui)),
        ("ui_args", ps_quote(&ui_args)),
    ];
    values.extend(state_files(ps_quote));
    render(WINDOWS_HELPER, &values)
}

fn linux_script(i: &Install<'_>) -> String {
    let mut values = vec![
        ("home", sh_quote(i.home)),
        ("package", sh_quote(i.package)),
        ("token", sh_quote(i.token)),
        ("ui", sh_quote(i.ui)),
        ("daemon", sh_quote(i.daemon)),
        ("pid", i.ui_pid.to_string()),
        ("restart", u8::from(i.restart_agent).to_string()),
        ("ready", sh_quote(&format!("{}.ready", i.handoff))),
        ("abort", sh_quote(&format!("{}.abort", i.handoff))),
    ];
    values.extend(state_files(sh_quote));
    render(LINUX_HELPER, &values)
}

#[cfg(test)]
#[path = "install_tests.rs"]
mod tests;
