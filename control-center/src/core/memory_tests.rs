use super::*;

const MB: u64 = 1024 * 1024;
const NOW: u64 = 1_000_000;
const OLD: u64 = NOW - 3600;

fn p(pid: u32, parent: Option<u32>, name: &str, cmd: &str, mb: u64, started: u64) -> Proc {
    Proc { id: ProcId { pid, started }, parent, name: name.into(), cmd: cmd.into(), bytes: mb * MB }
}

fn view(procs: &[Proc], agent: Option<u32>, children: &[Entry]) -> MemoryView {
    analyze(&Input { procs, mem: Mem { total_mb: 48_000, available_mb: 12_000 }, floors: (4096, 6144), agent_pid: agent, children, now: NOW })
}

fn entry(pid: u32, role: &str) -> Entry {
    Entry { pid, role: role.into() }
}

#[test]
fn the_agent_tree_is_split_by_the_role_that_started_each_child() {
    let procs = [
        p(1, None, "explorer.exe", "", 100, OLD),
        p(10, Some(1), "lunima-team-agent.exe", "", 20, OLD),
        p(11, Some(10), "claude.exe", "claude -p", 400, OLD + 5),
        p(12, Some(11), "cargo.exe", "cargo test", 1500, OLD + 9),
        p(13, Some(10), "claude.exe", "claude -p", 300, OLD + 5),
        p(14, Some(10), "git.exe", "git status", 10, OLD + 5),
    ];
    let v = view(&procs, Some(10), &[entry(11, "coder"), entry(13, "qa")]);
    let agent = v.agent.expect("agent running");
    assert_eq!(agent.bytes, 2230 * MB);
    let roles: Vec<(&str, u64, &str)> = agent.roles.iter().map(|r| (r.label.as_str(), r.bytes / MB, r.detail.as_str())).collect();
    assert_eq!(roles, vec![("Coder", 1900, "cargo, claude"), ("QA-Tester", 300, "claude"), ("Agent", 30, "lunima-team-agent, git")]);
    assert!(v.others.iter().all(|o| o.label != "claude" && o.label != "cargo"), "the agent's processes are not counted twice");
    assert_eq!(v.others[0].label, "explorer");
}

#[test]
fn chat_answers_count_as_team_chat() {
    let procs = [p(10, None, "lunima-team-agent", "", 20, OLD), p(11, Some(10), "claude", "", 300, OLD + 1)];
    let v = view(&procs, Some(10), &[entry(11, "chat")]);
    assert!(v.agent.unwrap().roles.iter().any(|r| r.label == "Team-Chat" && r.bytes == 300 * MB));
}

#[test]
fn without_a_running_agent_there_is_no_agent_share() {
    let procs = [p(1, None, "explorer.exe", "", 100, OLD)];
    assert_eq!(view(&procs, None, &[]).agent, None);
    assert_eq!(view(&procs, Some(77), &[]).agent, None, "a pid file of a dead agent");
}

#[test]
fn others_are_grouped_by_program_and_only_the_largest_are_listed() {
    let mut procs: Vec<Proc> = (0..10).map(|i| p(100 + i, Some(1), "librewolf.exe", "", 300, OLD)).collect();
    procs.push(p(1, None, "explorer.exe", "", 50, OLD));
    for (i, name) in ["a", "b", "c", "d", "e", "f"].iter().enumerate() {
        procs.push(p(200 + i as u32, Some(1), name, "", 10 + i as u64, OLD));
    }
    let v = view(&procs, None, &[]);
    assert_eq!(v.others.len(), OTHERS_SHOWN);
    assert_eq!((v.others[0].label.as_str(), v.others[0].bytes / MB, v.others[0].detail.as_str()), ("librewolf", 3000, "10 Prozesse"));
}

#[test]
fn a_helper_server_whose_session_is_gone_is_offered_for_cleanup_with_its_children() {
    let procs = [
        // launcher chain cmd -> node -> node, the claude that started it has ended
        p(30, Some(999), "cmd.exe", "cmd /c npx codegraph serve", 5, OLD),
        p(31, Some(30), "node.exe", "node npx-cli.js codegraph", 100, OLD + 1),
        p(32, Some(31), "node.exe", "node C:/npm/codegraph/dist/bin/codegraph.js serve --mcp", 250, OLD + 2),
    ];
    let v = view(&procs, None, &[]);
    assert_eq!(v.orphans.len(), 1);
    let o = &v.orphans[0];
    assert_eq!((o.label.as_str(), o.bytes / MB, o.ids.len()), ("codegraph", 355, 3));
    assert_eq!(o.ids[0].pid, 30, "the root first");
    assert_eq!(v.orphan_bytes(), 355 * MB);
    assert!(v.others.iter().all(|u| u.label != "node"), "orphans are not listed again as other programs");
}

#[test]
fn a_pid_that_now_belongs_to_a_younger_process_does_not_keep_a_helper_alive() {
    let procs = [
        // pid 40 was the helper's parent; it ended and Defender got the pid later
        p(40, Some(1), "MsMpEng.exe", "", 50, OLD + 100),
        p(41, Some(40), "node.exe", "node chrome-devtools-mcp/build/src/index.js", 120, OLD),
    ];
    let v = view(&procs, None, &[]);
    assert_eq!(v.orphans.len(), 1);
    assert_eq!(v.orphans[0].label, "chrome-devtools-mcp");
}

#[test]
fn live_sessions_young_helpers_and_foreign_processes_are_never_offered() {
    let procs = [
        // a live session: claude -> cmd -> node mcp
        p(50, None, "claude.exe", "claude", 300, OLD),
        p(51, Some(50), "cmd.exe", "cmd /c npx mcp", 5, OLD + 1),
        p(52, Some(51), "node.exe", "node some-mcp/index.js", 80, OLD + 2),
        // parent gone but just started: a session that is starting up
        p(60, Some(998), "node.exe", "node codegraph.js", 80, NOW - 60),
        // parent gone, but not a helper server
        p(70, Some(997), "node.exe", "node build/server.js", 80, OLD),
        // parent gone, cmd root with a live claude in it: someone's console
        p(80, Some(996), "cmd.exe", "cmd", 5, OLD),
        p(81, Some(80), "claude.exe", "claude", 300, OLD + 1),
        p(82, Some(81), "node.exe", "node codegraph.js --mcp", 80, OLD + 2),
        // parent gone, some other program
        p(90, Some(995), "pwsh.exe", "pwsh -c mcp", 80, OLD),
    ];
    assert_eq!(view(&procs, None, &[]).orphans, vec![]);
}

#[test]
fn floors_follow_the_agents_rules() {
    assert_eq!(floors(48_000, 0, 0), (4096, 6144));
    assert_eq!(floors(8_000, 0, 0), (1024, 2048));
    assert_eq!(floors(48_000, 3000, 0), (3000, 5048));
    assert_eq!(floors(48_000, 3000, 9000), (3000, 9000));
}

#[test]
fn sizes_read_naturally() {
    assert_eq!(format_bytes(350 * MB), "350 MB");
    assert_eq!(format_bytes(1536 * MB), "1,5 GB");
    assert_eq!(format_mb(47_100), "46,0 GB");
}

#[test]
fn a_node_based_claude_or_a_project_with_mcp_in_its_path_is_never_a_helper() {
    let procs = [
        // npm-installed Claude whose launcher exited: its own line says --mcp-config
        p(100, Some(990), "node.exe", "node C:/npm/node_modules/@anthropic-ai/claude-code/cli.js --mcp-config x.json -p", 400, OLD),
        p(101, Some(100), "node.exe", "node C:/npm/codegraph/dist/bin/codegraph.js serve --mcp", 80, OLD + 1),
        // someone's project server that happens to live in an mcp folder
        p(110, Some(991), "node.exe", "node C:/dev/mcp-foo/server.js --mcp", 80, OLD),
        // a user service under systemd --user / a parent that is alive is a real parent
        p(120, Some(1), "node.exe", "node /srv/my-app/server.js", 80, OLD),
    ];
    assert_eq!(view(&procs, None, &[]).orphans, vec![]);
}

#[test]
fn a_visible_browser_keeps_a_devtools_tree_alive() {
    let tree = |chrome_cmd: &str| {
        vec![
            p(130, Some(992), "node.exe", "node C:/npm/chrome-devtools-mcp/build/src/index.js", 80, OLD),
            p(131, Some(130), "chrome.exe", chrome_cmd, 300, OLD + 1),
        ]
    };
    assert_eq!(view(&tree("chrome.exe --profile-directory=Default"), None, &[]).orphans, vec![], "a window Max may be using");
    let headless = tree("chrome.exe --headless=new --remote-debugging-pipe");
    let v = view(&headless, None, &[]);
    assert_eq!((v.orphans.len(), v.orphans[0].bytes / MB), (1, 380));
    assert_eq!(orphan_ids(&headless, NOW).len(), 2, "a fresh check finds the same processes");
    assert!(orphan_ids(&headless, OLD + 2).is_empty(), "younger than ten minutes at that time");
}
