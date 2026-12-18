//! Runs one headless Claude Code session:
//! `claude -p --output-format stream-json --verbose --max-turns N --dangerously-skip-permissions
//!  [--model M] [--settings F]`, prompt on stdin (no command-line length limits, no `.cmd`
//! escaping). stdout and stderr are read concurrently (the Python agent read them only at
//! exit and could stall). Every event counts as activity; a silent session is killed with
//! its whole process tree. Usage limits of the subscription are detected with reset time.

use crate::proc::{kill_tree, which};
use crate::provider::ChildEnv;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::mpsc;
use std::time::{Duration, Instant};

mod parse;
pub use parse::{parse_events, usage_limit_reset, Outcome, Usage};

/// Auto-compact window of agent sessions: Opus 5.5 compacts only near 967K tokens by default,
/// and every tool call re-reads the whole context, so a smaller window caps what each call costs.
pub const AUTOCOMPACT_TOKENS: u32 = 200_000;

/// Inline ceiling for one shell command's output (Claude Code's default is 30 000 characters);
/// longer output goes to a file with a short preview, so a test log is not re-read on every call.
pub const BASH_OUTPUT_CHARS: &str = "12000";

/// The commit-comment hook shipped with the agent (passed via `--settings`).
pub const HOOK_SETTINGS: &str = include_str!("../assets/claude-settings.json");

#[derive(Clone)]
pub struct Session<'a> {
    pub prompt: String,
    pub cwd: PathBuf,
    /// "" = CLI default
    pub model: String,
    pub max_turns: u32,
    pub env: ChildEnv,
    pub settings_file: Option<PathBuf>,
    /// raw stream-json is appended here (the Control Center shows these logs)
    pub log_file: Option<PathBuf>,
    pub inactivity: Duration,
    /// hard limit for the whole session (`None` = only the inactivity watchdog)
    pub deadline: Option<Duration>,
    /// called about once a minute while the session runs (heartbeat)
    pub on_tick: Option<&'a (dyn Fn() + Sync)>,
    /// `Some` = only these built-in tools exist and no permission bypass (see `args`)
    pub tools: Option<Vec<String>>,
    /// killed when free RAM drops below the guard's floor (`crate::mem`). Off only for
    /// sessions that start no builds or tests: a chat answer needs a few hundred MB, and
    /// killing it frees nothing worth having while Max waits for a reply.
    pub memory_guard: bool,
    /// asked about once a second until the result is in; `Some(reason)` ends the session
    /// with its process tree (e.g. a human took the issue over). Must be cheap — the
    /// caller throttles any network check behind it.
    pub stop: Option<&'a (dyn Fn() -> Option<String> + Sync)>,
}

#[derive(Debug)]
pub enum Error {
    NotInstalled,
    Spawn(String),
    /// no output for this many seconds — killed
    Stuck(u64),
    /// exited without a result event
    Crashed { code: Option<i32>, stderr_tail: String },
    /// ran longer than the session's deadline (seconds) — killed
    TimedOut(u64),
    /// free memory fell below the guard's floor (`crate::mem`) — killed with its children
    Memory(String),
    /// the session's `stop` check fired — killed with its children
    Stopped(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::NotInstalled => write!(f, "Claude-CLI nicht gefunden (claude nicht im PATH)"),
            Error::Spawn(e) => write!(f, "Claude konnte nicht gestartet werden: {e}"),
            Error::Stuck(s) => write!(f, "Claude hing ({s} s ohne Ausgabe) und wurde beendet"),
            Error::Crashed { code, stderr_tail } => write!(f, "Claude beendet ohne Ergebnis (Exit {code:?}): {stderr_tail}"),
            Error::TimedOut(s) => write!(f, "{TIMED_OUT_TEXT} ({s} s) — Claude wurde beendet"),
            Error::Memory(m) => write!(f, "{m} — Claude-Sitzung samt Builds/Tests beendet, damit das System nicht einfriert"),
            Error::Stopped(reason) => write!(f, "{STOPPED_TEXT}: {reason}"),
        }
    }
}

/// The CLI to run: `CLAUDE_CLI_PATH`, else `claude` on PATH (prefers claude.exe over .cmd).
pub fn find_cli() -> Option<PathBuf> {
    std::env::var_os("CLAUDE_CLI_PATH").map(PathBuf::from).filter(|p| p.is_file()).or_else(|| which("claude"))
}

pub fn args(s: &Session) -> Vec<String> {
    let mut a: Vec<String> = ["-p", "--output-format", "stream-json", "--verbose"].iter().map(|x| x.to_string()).collect();
    match &s.tools {
        // a sandboxed session gets no shell (so no gh, git push or curl) and may edit only
        // inside its working directory — the code around it does every external write.
        // Edit tools stay out of --allowedTools: listed there they may write anywhere, while
        // acceptEdits alone confines them to the working directory (verified with CLI 2.1).
        Some(tools) => {
            let pre_approved: Vec<&str> = tools.iter().map(String::as_str).filter(|t| !matches!(*t, "Write" | "Edit" | "MultiEdit" | "NotebookEdit")).collect();
            a.extend(["--tools".to_string(), tools.join(","), "--allowedTools".to_string(), pre_approved.join(","), "--permission-mode".to_string(), "acceptEdits".to_string()]);
        }
        None => a.push("--dangerously-skip-permissions".into()),
    }
    a.push("--max-turns".into());
    a.push(s.max_turns.to_string());
    a.extend(["--autocompact".to_string(), AUTOCOMPACT_TOKENS.to_string()]);
    if !s.model.is_empty() {
        a.extend(["--model".to_string(), s.model.clone()]);
    }
    if let Some(f) = &s.settings_file {
        a.extend(["--settings".to_string(), f.display().to_string()]);
    }
    a
}

enum Line {
    Out(String),
    Done,
}

/// After the `result` event the CLI should exit; past this it is killed and the result used.
const RESULT_GRACE: Duration = Duration::from_secs(60);

fn is_result_event(line: &str) -> bool {
    line.contains("\"result\"") && serde_json::from_str::<serde_json::Value>(line).ok().and_then(|v| v.get("type").and_then(|t| t.as_str()).map(|t| t == "result")).unwrap_or(false)
}

/// Start of `Error::TimedOut`'s message (callers classify failures by it).
pub const TIMED_OUT_TEXT: &str = "Zeitlimit der Sitzung überschritten";

/// Start of `Error::Stopped`'s message, followed by `: <reason>` (callers classify by it).
pub const STOPPED_TEXT: &str = "Sitzung von außen beendet";

/// `true` once a session started at `started` has used up its `deadline`.
pub fn over_deadline(started: Instant, deadline: Option<Duration>) -> bool {
    deadline.is_some_and(|d| started.elapsed() >= d)
}

pub fn run(s: &Session) -> Result<Outcome, Error> {
    let cli = find_cli().ok_or(Error::NotInstalled)?;
    run_cli(s, cli, args(s), |line| vec![line.to_string()])
}

pub(crate) fn run_cli(s: &Session, cli: PathBuf, args: Vec<String>, mut normalize: impl FnMut(&str) -> Vec<String>) -> Result<Outcome, Error> {
    // its tests may open windows: on Windows they go to the hidden desktop (`crate::desktop`)
    let mut cmd = crate::desktop::command(&cli);
    cmd.args(args).current_dir(&s.cwd).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    // defaults a session's own env may override; no usage telemetry from the CodeGraph server
    cmd.env("BASH_MAX_OUTPUT_LENGTH", BASH_OUTPUT_CHARS).env("CODEGRAPH_TELEMETRY", "0");
    s.env.apply(&mut cmd);
    cmd.env("GIT_TERMINAL_PROMPT", "0").env_remove("CLAUDE_CODE_ENTRYPOINT");
    // prompts call `lunima-team-agent chat …` by name (chat::CLI): a quoted absolute path
    // is a parse error in PowerShell and breaks on paths with spaces
    if let Some(dir) = std::env::current_exe().ok().and_then(|e| e.parent().map(|d| d.to_path_buf())) {
        let old = std::env::var_os("PATH").unwrap_or_default();
        if let Ok(path) = std::env::join_paths(std::iter::once(dir).chain(std::env::split_paths(&old))) {
            cmd.env("PATH", path);
        }
    }
    // the subscription login would hand the agent the user's claude.ai connectors (mail,
    // drive …) — an autonomous agent gets none of them; a repo's own .mcp.json still works
    cmd.env("ENABLE_CLAUDEAI_MCP_SERVERS", "false");
    let mut child = cmd.spawn().map_err(|e| Error::Spawn(e.to_string()))?;
    let _listed = crate::children::track(child.id());

    let mut stdin = child.stdin.take().expect("piped stdin");
    let prompt = s.prompt.clone();
    std::thread::spawn(move || {
        let _ = stdin.write_all(prompt.as_bytes());
    });

    let (tx, rx) = mpsc::channel();
    let stdout = child.stdout.take().expect("piped stdout");
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if tx.send(Line::Out(line)).is_err() {
                return;
            }
        }
        let _ = tx.send(Line::Done);
    });
    let mut stderr = child.stderr.take().expect("piped stderr");
    let stderr_reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stderr.read_to_end(&mut buf);
        let text = String::from_utf8_lossy(&buf).into_owned();
        text.chars().rev().take(800).collect::<Vec<_>>().into_iter().rev().collect::<String>()
    });

    let mut log = s.log_file.as_ref().and_then(|p| {
        if let Some(d) = p.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        std::fs::OpenOptions::new().create(true).append(true).open(p).ok()
    });
    let mut lines = Vec::new();
    let started = Instant::now();
    let mut result_at: Option<Instant> = None;
    let mut last_activity = Instant::now();
    let mut last_tick = Instant::now();
    let mut mem_checked = Instant::now();
    loop {
        // short wait: the memory guard below has to react within about a second
        match rx.recv_timeout(Duration::from_secs(1)) {
            Ok(Line::Out(l)) => {
                for event in normalize(&l) {
                    if let Some(f) = log.as_mut() {
                        let _ = writeln!(f, "{event}");
                    }
                    if result_at.is_none() && is_result_event(&event) {
                        result_at = Some(Instant::now());
                    }
                    lines.push(event);
                }
                last_activity = Instant::now();
            }
            Ok(Line::Done) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
        if last_tick.elapsed() >= Duration::from_secs(60) {
            last_tick = Instant::now();
            if let Some(tick) = s.on_tick {
                tick();
            }
        }
        // the final result is in, but something (MCP server, hook child) keeps the CLI alive
        if result_at.is_some_and(|t| t.elapsed() >= RESULT_GRACE) {
            kill_tree(&mut child);
            break;
        }
        if s.memory_guard && mem_checked.elapsed() >= Duration::from_millis(500) {
            mem_checked = Instant::now();
            if let Some(m) = crate::mem::must_kill() {
                kill_tree(&mut child);
                let _ = child.wait();
                return Err(Error::Memory(m));
            }
        }
        if last_activity.elapsed() >= s.inactivity {
            kill_tree(&mut child);
            let _ = child.wait();
            return Err(Error::Stuck(s.inactivity.as_secs()));
        }
        if result_at.is_none() && over_deadline(started, s.deadline) {
            kill_tree(&mut child);
            let _ = child.wait();
            return Err(Error::TimedOut(s.deadline.map(|d| d.as_secs()).unwrap_or(0)));
        }
        if result_at.is_none() {
            if let Some(reason) = s.stop.and_then(|stop| stop()) {
                kill_tree(&mut child);
                let _ = child.wait();
                return Err(Error::Stopped(reason));
            }
        }
    }
    let status = child.wait().map_err(|e| Error::Spawn(e.to_string()))?;
    let stderr_tail = stderr_reader.join().unwrap_or_default();
    match parse_events(&lines, s.max_turns) {
        Some(outcome) => Ok(outcome),
        None => Err(Error::Crashed { code: status.code(), stderr_tail }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deadline_is_optional_and_measured_from_start() {
        let start = Instant::now() - Duration::from_secs(120);
        assert!(!over_deadline(start, None));
        assert!(!over_deadline(start, Some(Duration::from_secs(600))));
        assert!(over_deadline(start, Some(Duration::from_secs(60))));
        assert!(Error::TimedOut(60).to_string().starts_with(TIMED_OUT_TEXT));
    }

    #[test]
    fn stop_check_ends_a_running_session_with_its_reason() {
        // a long-running stand-in for the CLI; the check fires on its first call
        let (cli, args): (PathBuf, Vec<String>) = if cfg!(windows) {
            ("ping".into(), vec!["-n".into(), "30".into(), "127.0.0.1".into()])
        } else {
            ("sleep".into(), vec!["30".into()])
        };
        let stop = || Some("the issue was closed".to_string());
        let s = Session {
            prompt: String::new(),
            cwd: std::env::temp_dir(),
            model: String::new(),
            max_turns: 1,
            env: ChildEnv::subscription(),
            settings_file: None,
            log_file: None,
            inactivity: Duration::from_secs(60),
            deadline: None,
            on_tick: None,
            tools: None,
            memory_guard: false,
            stop: Some(&stop),
        };
        let started = Instant::now();
        let err = run_cli(&s, cli, args, |l| vec![l.to_string()]).unwrap_err().to_string();
        assert!(started.elapsed() < Duration::from_secs(15), "killed at once, not after the 30 s run");
        assert_eq!(err, format!("{STOPPED_TEXT}: the issue was closed"));
    }

    #[test]
    fn recognises_the_result_event() {
        assert!(is_result_event(r#"{"type":"result","subtype":"success","result":"x"}"#));
        assert!(!is_result_event(r#"{"type":"assistant","message":{"content":"result"}}"#));
    }

    #[test]
    fn command_line_is_headless_stream_json() {
        let s = Session {
            prompt: "x".into(),
            cwd: ".".into(),
            model: "claude-opus-5-5".into(),
            max_turns: 150,
            env: ChildEnv::subscription(),
            settings_file: Some("hooks.json".into()),
            log_file: None,
            inactivity: Duration::from_secs(1800),
            deadline: None,
            on_tick: None,
            tools: None,
            memory_guard: true,
            stop: None,
        };
        let a = args(&s);
        assert_eq!(&a[..4], ["-p", "--output-format", "stream-json", "--verbose"]);
        assert!(a.windows(2).any(|w| w == ["--max-turns", "150"]));
        assert!(a.windows(2).any(|w| w == ["--autocompact", "200000"]), "context capped per request");
        assert!(a.windows(2).any(|w| w == ["--model", "claude-opus-5-5"]));
        assert!(a.windows(2).any(|w| w == ["--settings", "hooks.json"]));
        assert!(!a.iter().any(|x| x == "x"), "prompt goes to stdin, not argv");
        assert!(a.iter().any(|x| x == "--dangerously-skip-permissions"));
    }

    #[test]
    fn sandboxed_session_has_no_shell_and_no_permission_bypass() {
        let s = Session {
            prompt: "x".into(),
            cwd: ".".into(),
            model: String::new(),
            max_turns: 10,
            env: ChildEnv::subscription(),
            settings_file: None,
            log_file: None,
            inactivity: Duration::from_secs(60),
            deadline: None,
            on_tick: None,
            tools: Some(vec!["Read".into(), "Write".into(), "WebSearch".into()]),
            memory_guard: true,
            stop: None,
        };
        let a = args(&s);
        assert!(!a.iter().any(|x| x == "--dangerously-skip-permissions"));
        assert!(a.windows(2).any(|w| w == ["--tools", "Read,Write,WebSearch"]));
        assert!(a.windows(2).any(|w| w == ["--allowedTools", "Read,WebSearch"]), "pre-approved Write would escape the working directory");
        assert!(a.windows(2).any(|w| w == ["--permission-mode", "acceptEdits"]));
        assert!(!a.iter().any(|x| x.contains("Bash")));
    }

    #[test]
    fn hook_settings_are_valid_json_with_hooks() {
        let v: serde_json::Value = serde_json::from_str(HOOK_SETTINGS).unwrap();
        assert!(v["hooks"]["PreToolUse"].is_array(), "the bash guard stays");
        assert!(v["hooks"].get("PostToolUse").is_none(), "no LLM hook per commit: the reviewer is the only code review");
    }
}

/// Real session against the installed CLI on the subscription login.
/// Run explicitly: `cargo test -p team-core live_subscription_session -- --ignored --nocapture`
#[cfg(test)]
mod live {
    use super::*;

    #[test]
    #[ignore]
    fn live_subscription_session() {
        let tmp = std::env::temp_dir();
        let s = Session {
            prompt: "Reply with exactly: PONG".into(),
            cwd: tmp,
            model: "claude-opus-5-5".into(),
            max_turns: 2,
            env: ChildEnv::subscription(),
            settings_file: None,
            log_file: None,
            inactivity: Duration::from_secs(120),
            deadline: None,
            on_tick: None,
            tools: None,
            memory_guard: true,
            stop: None,
        };
        let o = run(&s).expect("session");
        println!("text={:?} turns={} tokens={} cost={} subtype={}", o.text, o.num_turns, o.usage.total(), o.cost_usd, o.subtype);
        assert!(o.text.contains("PONG"), "{o:?}");
        assert!(!o.is_error);
    }
}
