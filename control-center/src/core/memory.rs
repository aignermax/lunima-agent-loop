//! Where the computer's memory goes: the team agent with everything it started (per role,
//! from `state/children.json`), the largest other programs, and helper processes left
//! behind by sessions that no longer exist. Pure: the process table comes from `sys::procs`.

use super::team::role_label;
use std::collections::{BTreeMap, HashMap, HashSet};
use team_core::children::{self, Entry};
use team_core::mem::Mem;

/// A process, identified by pid and start time: pids get reused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ProcId {
    pub pid: u32,
    /// seconds since the epoch
    pub started: u64,
}

#[derive(Debug, Clone)]
pub struct Proc {
    pub id: ProcId,
    pub parent: Option<u32>,
    pub name: String,
    pub cmd: String,
    /// resident memory (Windows: working set)
    pub bytes: u64,
}

/// Memory of one group of processes.
#[derive(Debug, Clone, PartialEq)]
pub struct Usage {
    pub label: String,
    pub bytes: u64,
    /// e.g. "claude, cargo" or "24 Prozesse"
    pub detail: String,
}

/// The team agent and everything it started.
#[derive(Debug, Clone, PartialEq)]
pub struct AgentUsage {
    pub bytes: u64,
    /// per role, largest first; the agent process itself is "Agent"
    pub roles: Vec<Usage>,
}

/// A helper process whose session is gone, with its children.
#[derive(Debug, Clone, PartialEq)]
pub struct Orphan {
    pub label: String,
    pub bytes: u64,
    /// unix seconds
    pub started: u64,
    /// the root first, then its descendants: everything a cleanup ends
    pub ids: Vec<ProcId>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MemoryView {
    pub total_mb: u64,
    pub available_mb: u64,
    /// below this free memory the agent ends running work
    pub kill_floor_mb: u64,
    /// below this free memory the agent starts no new work
    pub start_floor_mb: u64,
    /// `None` while the agent isn't running
    pub agent: Option<AgentUsage>,
    /// the largest other programs, by name
    pub others: Vec<Usage>,
    pub orphans: Vec<Orphan>,
}

impl MemoryView {
    pub fn used_mb(&self) -> u64 {
        self.total_mb.saturating_sub(self.available_mb)
    }

    pub fn orphan_bytes(&self) -> u64 {
        self.orphans.iter().map(|o| o.bytes).sum()
    }
}

/// How many other programs the overview lists.
pub const OTHERS_SHOWN: usize = 5;
/// A helper must be this old before it counts as left behind: a session that is just
/// starting may briefly run a server whose launcher already exited.
pub const ORPHAN_MIN_AGE_SECS: u64 = 10 * 60;

/// The agent's two floors as it computes them (`team_core::mem`), from `[resources]`.
pub fn floors(total_mb: u64, min_free_mb: u64, start_free_mb: u64) -> (u64, u64) {
    let kill = if min_free_mb == 0 { team_core::mem::auto_floor_mb(total_mb) } else { min_free_mb };
    let start = if start_free_mb == 0 { team_core::mem::default_start_floor_mb(kill) } else { start_free_mb };
    (kill, start)
}

pub struct Input<'a> {
    pub procs: &'a [Proc],
    pub mem: Mem,
    /// (kill floor, start floor) in MB
    pub floors: (u64, u64),
    /// the running agent's pid (already checked to be the agent)
    pub agent_pid: Option<u32>,
    pub children: &'a [Entry],
    /// unix seconds
    pub now: u64,
}

pub fn analyze(input: &Input) -> MemoryView {
    let procs = input.procs;
    let by_pid: HashMap<u32, &Proc> = procs.iter().map(|p| (p.id.pid, p)).collect();
    let kids = children_of(procs, &by_pid);
    let agent = input.agent_pid.filter(|pid| by_pid.contains_key(pid));
    let agent_tree: HashSet<u32> = agent.map(|pid| subtree(pid, &kids)).unwrap_or_default().into_iter().collect();
    let orphans = orphans(procs, &by_pid, &kids, input.now);
    let orphaned: HashSet<u32> = orphans.iter().flat_map(|o| o.ids.iter().map(|i| i.pid)).collect();
    let others = others(procs.iter().filter(|p| !agent_tree.contains(&p.id.pid) && !orphaned.contains(&p.id.pid)));
    MemoryView {
        total_mb: input.mem.total_mb,
        available_mb: input.mem.available_mb,
        kill_floor_mb: input.floors.0,
        start_floor_mb: input.floors.1,
        agent: agent.map(|pid| agent_usage(pid, &by_pid, &kids, input.children)),
        others,
        orphans,
    }
}

/// Children per pid. A child that started before its "parent" is not its child: the pid
/// was reused after the real parent ended.
fn children_of<'a>(procs: &'a [Proc], by_pid: &HashMap<u32, &'a Proc>) -> HashMap<u32, Vec<&'a Proc>> {
    let mut kids: HashMap<u32, Vec<&Proc>> = HashMap::new();
    for p in procs {
        if let Some(parent) = p.parent.and_then(|pp| by_pid.get(&pp)).filter(|par| par.id.pid != p.id.pid && par.id.started <= p.id.started) {
            kids.entry(parent.id.pid).or_default().push(p);
        }
    }
    kids
}

/// `pid` and all its descendants.
fn subtree(pid: u32, kids: &HashMap<u32, Vec<&Proc>>) -> Vec<u32> {
    let mut out = vec![pid];
    let mut i = 0;
    while i < out.len() {
        for c in kids.get(&out[i]).into_iter().flatten() {
            if !out.contains(&c.id.pid) {
                out.push(c.id.pid);
            }
        }
        i += 1;
    }
    out
}

fn bytes_of(pids: &[u32], by_pid: &HashMap<u32, &Proc>) -> u64 {
    pids.iter().filter_map(|p| by_pid.get(p)).map(|p| p.bytes).sum()
}

/// "claude, cargo": the names holding the most memory in a group.
fn largest_names<'a>(procs: impl Iterator<Item = &'a Proc>) -> String {
    let mut by_name: BTreeMap<String, u64> = BTreeMap::new();
    for p in procs {
        *by_name.entry(short_name(&p.name)).or_default() += p.bytes;
    }
    let mut names: Vec<(String, u64)> = by_name.into_iter().collect();
    names.sort_by(|a, b| b.1.cmp(&a.1));
    names.into_iter().take(3).map(|(n, _)| n).collect::<Vec<_>>().join(", ")
}

fn short_name(name: &str) -> String {
    let n = name.trim();
    n.strip_suffix(".exe").or_else(|| n.strip_suffix(".EXE")).unwrap_or(n).to_string()
}

fn role_name(role: &str) -> String {
    match role {
        children::AGENT => "Agent".into(),
        "chat" => "Team-Chat".into(),
        r => match role_label(r) {
            "Rolle" => r.to_string(),
            label => label.to_string(),
        },
    }
}

fn agent_usage(pid: u32, by_pid: &HashMap<u32, &Proc>, kids: &HashMap<u32, Vec<&Proc>>, listed: &[Entry]) -> AgentUsage {
    let roles_by_pid: HashMap<u32, &str> = listed.iter().map(|e| (e.pid, e.role.as_str())).collect();
    let mut groups: BTreeMap<String, Vec<u32>> = BTreeMap::new();
    groups.entry(role_name(children::AGENT)).or_default().push(pid);
    for child in kids.get(&pid).into_iter().flatten() {
        let role = roles_by_pid.get(&child.id.pid).copied().unwrap_or(children::AGENT);
        groups.entry(role_name(role)).or_default().extend(subtree(child.id.pid, kids));
    }
    let mut roles: Vec<Usage> = groups
        .into_iter()
        .map(|(label, pids)| Usage { bytes: bytes_of(&pids, by_pid), detail: largest_names(pids.iter().filter_map(|p| by_pid.get(p).copied())), label })
        .collect();
    roles.sort_by(|a, b| b.bytes.cmp(&a.bytes));
    AgentUsage { bytes: roles.iter().map(|r| r.bytes).sum(), roles }
}

fn others<'a>(procs: impl Iterator<Item = &'a Proc>) -> Vec<Usage> {
    let mut by_name: BTreeMap<String, (u64, usize)> = BTreeMap::new();
    for p in procs {
        let e = by_name.entry(short_name(&p.name)).or_default();
        e.0 += p.bytes;
        e.1 += 1;
    }
    let mut list: Vec<Usage> = by_name
        .into_iter()
        .filter(|(_, (bytes, _))| *bytes > 0)
        .map(|(label, (bytes, n))| Usage { label, bytes, detail: if n == 1 { String::new() } else { format!("{n} Prozesse") } })
        .collect();
    list.sort_by(|a, b| b.bytes.cmp(&a.bytes));
    list.truncate(OTHERS_SHOWN);
    list
}

/// The path components of a command line, lowercased: `node C:\npm\codegraph\dist\x.js`
/// gives `node`, `c:`, `npm`, `codegraph`, `dist`, `x.js`.
fn components(cmd: &str) -> impl Iterator<Item = String> + '_ {
    // flags (`--mcp`, `--mcp-config`) are not paths
    cmd.split([' ', '"', '\'']).filter(|token| !token.starts_with('-')).flat_map(|token| token.split(['/', '\\'])).filter(|c| !c.is_empty()).map(str::to_lowercase)
}

/// A helper server of an AI session (an MCP server, codegraph): only these are offered for
/// cleanup. Matched by a path component of the script, never by "mcp" anywhere in the line
/// (`--mcp-config` belongs to a live Claude session, `C:/dev/mcp-foo` to someone's project).
fn is_helper(p: &Proc) -> bool {
    short_name(&p.name).eq_ignore_ascii_case("node")
        && components(&p.cmd).any(|c| {
            let stem = c.trim_end_matches(".js").trim_end_matches(".mjs").trim_end_matches(".cjs");
            stem.starts_with("codegraph") || stem.starts_with("chrome-devtools-mcp") || stem.ends_with("-mcp") || stem.starts_with("mcp-server") || stem.contains("-mcp-server")
        })
}

/// A process of a running AI session (or of its CLI): a tree holding one is never cleaned up,
/// whatever else it contains.
fn is_session(p: &Proc) -> bool {
    let cmd = p.cmd.to_lowercase();
    ["@anthropic-ai", "stream-json", "--resume", "--print"].iter().any(|m| cmd.contains(m))
        || components(&p.cmd).any(|c| matches!(c.as_str(), "claude" | "claude.exe" | "claude.cmd" | "codex" | "codex.exe" | "codex.cmd"))
}

/// The process that started it is gone: no such pid, the pid belongs to a younger process
/// now, or (Linux) it was handed to init. A user service manager (`systemd --user`) is a
/// real parent, not a sign of an orphan.
fn parent_gone(p: &Proc, by_pid: &HashMap<u32, &Proc>) -> bool {
    match p.parent {
        None => true,
        Some(pp) => match by_pid.get(&pp) {
            None => true,
            Some(parent) => parent.id.started > p.id.started || (cfg!(unix) && pp == 1),
        },
    }
}

/// "codegraph", "chrome-devtools-mcp" or the script's file name.
fn helper_label(p: &Proc) -> String {
    let cmd = p.cmd.to_lowercase();
    for known in ["codegraph", "chrome-devtools-mcp"] {
        if cmd.contains(known) {
            return known.into();
        }
    }
    p.cmd
        .split([' ', '"'])
        .filter(|a| a.ends_with(".js") || a.ends_with(".mjs") || a.ends_with(".cjs"))
        .filter_map(|a| a.rsplit(['/', '\\']).next())
        .next()
        .map(str::to_string)
        .unwrap_or_else(|| short_name(&p.name))
}

/// Processes a left-behind helper tree may consist of: the launcher chain (`cmd`, `node`),
/// console hosts and the headless browsers a devtools server drives. A tree with anything
/// else in it (a live `claude`, a shell someone works in, a visible browser window) is
/// never offered for cleanup.
fn allowed_in_helper_tree(p: &Proc) -> bool {
    match short_name(&p.name).to_lowercase().as_str() {
        "node" | "cmd" | "conhost" | "chrome-headless-shell" => true,
        "chrome" => p.cmd.contains("--headless"),
        _ => false,
    }
}

/// Trees whose root lost its parent, that contain a helper server and nothing but the
/// processes `allowed_in_helper_tree` accepts, no session process, and that are old enough
/// not to be a starting session.
fn orphans(procs: &[Proc], by_pid: &HashMap<u32, &Proc>, kids: &HashMap<u32, Vec<&Proc>>, now: u64) -> Vec<Orphan> {
    let mut list: Vec<Orphan> = procs
        .iter()
        .filter(|p| matches!(short_name(&p.name).to_lowercase().as_str(), "node" | "cmd") && parent_gone(p, by_pid) && now.saturating_sub(p.id.started) >= ORPHAN_MIN_AGE_SECS)
        .filter_map(|root| {
            let tree: Vec<&Proc> = subtree(root.id.pid, kids).iter().filter_map(|x| by_pid.get(x).copied()).collect();
            let helper = tree.iter().find(|p| is_helper(p))?;
            if !tree.iter().all(|p| allowed_in_helper_tree(p) && !is_session(p)) {
                return None;
            }
            Some(Orphan { label: helper_label(helper), bytes: tree.iter().map(|p| p.bytes).sum(), started: root.id.started, ids: tree.iter().map(|p| p.id).collect() })
        })
        .collect();
    list.sort_by(|a, b| b.bytes.cmp(&a.bytes));
    list
}

/// The processes that count as left-behind helpers in `procs` right now: a cleanup ends only
/// what was shown to Max *and* still qualifies on a fresh process table.
pub fn orphan_ids(procs: &[Proc], now: u64) -> HashSet<ProcId> {
    let by_pid: HashMap<u32, &Proc> = procs.iter().map(|p| (p.id.pid, p)).collect();
    let kids = children_of(procs, &by_pid);
    orphans(procs, &by_pid, &kids, now).into_iter().flat_map(|o| o.ids).collect()
}

/// "1,4 GB" / "350 MB".
pub fn format_bytes(bytes: u64) -> String {
    let mb = bytes as f64 / (1024.0 * 1024.0);
    if mb >= 1024.0 { format!("{:.1} GB", mb / 1024.0).replace('.', ",") } else { format!("{mb:.0} MB") }
}

pub fn format_mb(mb: u64) -> String {
    format_bytes(mb * 1024 * 1024)
}

#[cfg(test)]
#[path = "memory_tests.rs"]
mod tests;
