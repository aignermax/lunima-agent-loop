# Lunima Team Agent — architecture (Rust)

The whole agent team — Product Owner, Coder (+ test gate, reviewer, UX walkthrough), QA,
PR feedback — runs as **one native Rust program on Windows and Linux**. It replaces the
Python *autonomous-issue-agent* (which ran in WSL only because it drove the Claude CLI
through a Unix pseudo-terminal) and, last, the C# PO loop. The Lunima Team Control Center
is its user interface.

## Decisions (2026-10-14)

| Topic | Decision |
|---|---|
| Language / platforms | Rust, native Windows + Linux (no WSL), x64 + arm64 |
| Claude | Claude Code CLI, **subscription login** of the user (no API key). Kimi via OpenRouter keeps its own key for repos routed there. Usage-limit errors pause the role until the reset time. |
| GitHub | `gh` CLI with the user's login (`gh api …`); no token in any config file |
| Configuration | one `team.toml` in the data folder, edited by the Control Center; existing `.env` + `agent-loop.json` are imported on first start |
| Two machines | every machine works on all repos; a claim on GitHub (assignee + `agent-running` + machine name in the claim comment) prevents double work; stale claims are released |
| PO | becomes a role of the same program, ported last; the C# loop runs until then |
| Migration | done 2026-11-13: every role runs in Rust; the Python agent is retired |

## Layout

```
lunima-agent-loop/
  Cargo.toml                 workspace
  crates/team-core/          config, gh, git/worktrees, claude runner, provider policy,
                             prompts, status/control files, history, discovery
  crates/team-agent/         binary `lunima-team-agent`: one thread per role
  control-center/            binary `lunima-po` (UI, tray) — reads the same files
```

Agent and Control Center talk only through files in the data folder. Every file one of them
writes and the other reads is defined once, in `team_core::state` (name, format, read and
write functions; the module doc has the table). Both programs use it, so a format change
cannot reach only one side; a guard test fails on any shared file name written elsewhere.

The Control Center itself has three layers (`control-center/src/layers.rs`, guarded by
tests): `core/` knows and decides (data folder, parsing, health; no processes, no UI),
`sys/` talks to the operating system, `ui/` draws a snapshot and sends actions to the
collector. The updater's wait for the team is a pure state machine
(`updater/wait.rs`); its installer helpers are plain scripts in `updater/scripts/`.

## Data folder

`%LOCALAPPDATA%\lunima-team` (Windows) · `~/.local/share/lunima-team` (Linux):

```
team.toml            configuration (no secrets)
state/control.json   per-role pause            (same contract as the Python agent)
state/status-*.json  per-role heartbeat
state/issue-history.jsonl  run history (issue, PR, cost, duration, machine)
state/sessions/<o_r>/      resumable coder sessions (per repo — no cross-repo collisions)
state/discovered-repos.json, work-hints.json   org discovery (coder writes, all read)
state/qa-claims.json       PRs this machine marked qa-running (cleared on restart)
state/agent.lock           single instance per machine (OS file lock); agent.pid next to it
state/update-drain.json, update-drained.json   update handshake (updater asks, agent acknowledges)
state/children.json, limits.json   the agent's child processes and usage limits (Control Center shows them)
prompts/<name>.md          prompt overrides (built-ins are compiled in)
logs/agent.log             agent log (size-rotated); logs/<role>/*.jsonl per Claude session
work/<role>/<o_r>/         one clone per role and repo
work/wt/<repo>_<branch>_<hash>/  worktree per branch (short: Windows path limits)
```

## Processes

- `lunima-team-agent run` — the daemon; Windows: started at logon (scheduled task, runs on
  the lock screen), Linux: systemd `--user` unit. Runs as the user, so the user's Claude
  and gh logins apply.
- `lunima-team-agent once <coder|qa|pr-feedback>` — one cycle, for testing.
- `lunima-team-agent status` — health summary on the console.

## Memory guard

A full RAM can freeze a Linux desktop (swap thrashing long before the OOM killer acts);
the agent's builds and test runs are the usual cause. `team_core::mem` therefore:

- pauses every role while free RAM is below `resources.start_free_mb` (heartbeat shows
  "Arbeitsspeicher knapp …" in the Control Center),
- kills a running Claude session or command **with all its descendants** (also processes
  that left the process group, e.g. `dotnet test` started by a shell tool) once free RAM
  falls below `resources.min_free_mb`, checked every 0.5 s; the job fails with that
  reason instead of a test failure,
- gives every child `DOTNET_gcServer=0` and `MSBUILDDISABLENODEREUSE=1` (workstation GC,
  no MSBuild nodes lingering after a build) unless the user set them.

```toml
[resources]
min_free_mb = 0     # 0 = automatic: 10 % of RAM, 1–4 GB
start_free_mb = 0   # 0 = min_free_mb + headroom (min_free_mb again, at most 2 GB)
```

Free RAM is `MemAvailable` (Linux) or `GlobalMemoryStatusEx` (Windows); on other systems
the guard is off. It reacts to the whole machine, so memory used by other programs also
stops agent work; that is intended.

## Hidden desktop (Windows)

Sessions run the repos' tests, and GUI tests (Tk, WPF, Avalonia …) open real windows. On
Windows these used to pop up on the user's screen and take the focus; CI runs them under
an invisible display (xvfb). `team_core::desktop` is the Windows counterpart: Claude/Codex
sessions, the test gate and QA commands start on a desktop of their own
(`LunimaAgentSessions` in the user's window station) that is never switched to. Windows
and GDI work there as usual, and everything a session starts inherits that desktop.

- The agent binary is its own launcher (`lunima-team-agent __on-hidden-desktop <program>
  <args …>`): it starts itself again on the hidden desktop with the same command line,
  and that second stage runs the program exactly as the agent would have (`.cmd` CLIs,
  quoting). A timeout or the memory guard still kills the whole tree.
- Hidden: Claude/Codex sessions and the projects' `build_cmd`/`test_cmd`/`ui_test_cmd`
  (`shell::run_shell_hidden`). Every other shell command stays on the user's desktop, in
  particular the UX review and the PO's `customer_command`: their testers drive the app
  through screenshots and input, and input (`SendInput`) is refused on the hidden desktop.
- Screen grabs (`PIL.ImageGrab`) fail on the hidden desktop; `PrintWindow` works.
- Nobody can answer a dialog there: a modal dialog (assert, error report, a Git
  Credential Manager login) blocks until the inactivity or session timeout kills the tree,
  and a GUI program started detached (`start`, `Start-Process`) outside that tree lives on
  invisibly until it exits or is ended in the Task Manager.
- The agent's own git commands (commit, push) are not wrapped: a repo hook that runs GUI
  tests would still show its windows.
- If the desktop cannot be created, the program runs visibly as before (stderr says why).
- `lunima-team-agent __desktop-name` prints the desktop a process runs on.

```toml
[resources]
show_session_windows = false   # true = windows appear on screen as before
```

## Team chat and memory

Max talks to every role in the Control Center (Team page); the roles talk to each other.

```
team/chat/<role>.jsonl   messages (append-only; Control Center, daemon and CLI all write)
team/chat/<role>.busy    the role is composing an answer
team/memory/<role>.md    standing instructions — appended to every prompt of the role
```

- **Answers** come from the daemon's chat worker (`chat.rs`): for Max's latest unanswered
  message and for every unanswered ask from a teammate it starts a separate Claude session
  with the role's identity, live status (switch, pause, heartbeat, its log lines), memory,
  the last 30 messages and the commands below. One conversation per role at a time, at
  most three at once, independent of the role's work cycle: a long build never blocks a
  chat and a chat never touches a worktree or starts a build. A message counts as answered
  only by a reply naming it (`reply_to`); notes get no answer, so roles cannot loop.
- **Commands** for the roles' sessions (the agent's folder is on every session's PATH, texts
  in single quotes): `chat ask` (posted for the worker; waits up to 90 s, a later answer
  shows up in the asker's next prompt; asks nest at most 2 deep), `chat note`,
  `chat say [--question]` (to Max), `chat read`, `chat remember` (only in the chat with
  Max and only for the role itself — memory is followed in every prompt, so text a work
  session read in an issue must not get there), `config set <dotted.path> <value>`,
  `config add-repo|remove-repo|show`. `config set` parses by the setting's type and
  validates like the Settings page; every save writes a per-process temp file.
- **Memory and notes reach the work**: `Ctx::render` adds the role's memory, the notes and
  answers teammates left in the last 14 days and the commands to every prompt of that role
  (coder, QA fix → coder; PO; PR feedback). The read-only reviewer (`reviewer`) gets memory
  and notes in front of the prompt, so their verdict block stays
  last; discovery stages get memory and notes but no commands (sandboxed, no shell). The
  nightly UX tester does not read memory.
- Escalation: a role asks its product owner first and Max only when the PO is off or can't
  decide; it carries on with the rest of its work instead of waiting.

## Phases

1. Foundation: workspace, `team-core` (config + import, gh, git, claude runner incl.
   usage-limit detection, prompts, state files), CI on Windows + Linux.
2. Roles: coder (claim, worktree, session, test gate, reviewer loop, PR, walkthrough,
   QA-fix), QA, PR feedback, discovery.
3. Cut-over per role from Python; remove WSL units, Python agent, old dashboard (done).
4. PO role (port of the C# loop); remove the C# loop.
5. Installers: Windows MSI (Control Center + agent + autostart), Linux `.deb` + tar.gz
   (systemd user unit, desktop entry, tray); setup assistant in the Control Center.

## Several machines, one GitHub account

Every role may run on every machine. A claim runs inside a GitHub-side mutex: creating the
hidden ref `refs/team-locks/<key>` succeeds for exactly one machine (422 for the rest). Inside
it the item is re-read and marked — issue: `agent-running` + assignee + claim comment with a
`<!-- team-agent:claim machine=X -->` marker; QA: `qa-running`; QA fix: `agent-running` on the
PR; PR feedback: an ack comment with `<!-- pr-feedback:claim <id> machine=X -->`. Locks older
than 10 minutes belong to a crashed machine and are broken.

State the other machine needs lives on GitHub, not in local files: failed attempts
(`<!-- team-agent:attempt-failed -->`), PR-feedback rounds/claims/done markers, the work
branch (`agent/issue-N-*` on origin is reused; continuation sessions push their progress).

## Deliberate differences to the Python agent

- Claude runs on the subscription (no API key; `ANTHROPIC_*` stripped) unless the provider
  policy routes a repo to a third-party endpoint; reviewers always use the subscription.
- Continuation sessions keep the previous session's uncommitted work (Python reset it) and
  push it as a work-in-progress commit.
- Failed attempts are counted per issue on GitHub (Python counted only successful sessions,
  so a crashing Claude looped forever); after `max_attempts` the issue goes to `needs-human`.
- After a restart a machine resumes its own claimed issues (Python left them stuck).
- The usage limit pauses all roles until the reset time instead of failing the issue.
- Only `OK/PASS/APPROVE(D)` verdicts pass a review (Python passed everything but `BLOCKING`).
- Reviewer and QA review diff against the PR's real base (Python: the default branch).
- No PR-URL short-circuit from the final message; `#12` no longer matches `#123`.
- QA: a repo with QA disabled no longer starves newer PRs; a broken `.agent.toml` is a FAILED
  verdict naming the error; failed checkouts release `qa-running`; startup only clears this
  machine's `qa-running` labels.
- QA fix: `max_qa_fix_rounds` fix attempts (Python allowed one fewer); a crashing fix is
  retried once, then escalated (Python retried forever). Usage of retries counts to the budget.
- PR feedback: new commits drop the stale `qa-passed`/`qa-failed` so QA checks the new head.
- Session files per repo; worktrees with short paths; no tokens in remote URLs (git uses
  `gh auth git-credential`).
- An issue assigned only to the agent's own gh login counts as free (colleagues assign the
  maintainer when they label it); another assignee keeps the agent away.
- Outside the PO repo, a `dev` that work bypasses (no commits of its own, and the default
  branch took merges that did not come through it) is ignored: work starts from and targets
  the default branch. Git flow (`dev` merged into the default branch) keeps `dev`.
- python-dev-tools are installed into `~/.cap-tools` at daemon start with the upstream
  `install.sh` (Linux, macOS; on Windows a warning names the manual step).
- The coder keeps `~/akhetonics-workspace` (akhetonics-desktop's dependency repos, see
  `dep_workspace.rs`) at the tip of `dev`/default once an hour while it works on
  akhetonics-desktop; this replaces the WSL scripts `clone-deps.sh`/`sync-deps.sh`.
- No test-gate fallback to `smart_test.py`: it only runs `dotnet test` (unfiltered, which is
  heavy, or wrong in non-.NET repos). Without `test_cmd` in `.agent.toml` the gate is skipped.
- Not ported: stacked PRs, extra `AGENT_SKIP_LABELS` / several
  `AGENT_PR_LABELS`, `--once <issue>`, the dashboard's "restart issue" / "update base branch".

## Tokens: one review, lean context, pacing

Measured over four weeks (1.3 B tokens, 96 % of them cache reads), the cost is context size ×
steps. What keeps both small:

- **One code review per PR.** The coder's `reviewer` session runs Claude Code's `code-review`
  skill once (`low`, `medium` for complex/critical issues) plus the acceptance criteria,
  tests and the guide's hard rules, on Sonnet (`models.reviewer`). QA no longer asks a model
  (it builds and tests), the PostToolUse comment hook is gone (comment hygiene is part of the
  review) and the PO merges reviewed PRs without reviewing the code again.
- **Targeted retries.** A retry gets the findings and the changed files (`git diff --stat`),
  fixes exactly those, runs only the touched tests and has its own budget
  (`budgets.retry_max_turns`, default 60); QA fixes use the same budget.
- **Lean context.** Every shell prompt carries "Keep the context small" (`gh --json` fields,
  newest comments only, diff stat before diff, line ranges, short build tails). The repo's
  guide is loaded by the CLI (Claude: `CLAUDE.md`; Codex: `AGENTS.md`, falling back to
  `CLAUDE.md`) and prompts say not to read it again; a backend that loads neither is told
  which file to read once.
- **Repository map.** `repo_map::section` builds ≤ 6000 characters from the worktree's
  CodeGraph index (read-only SQLite): areas with file/symbol counts and the 30 types used from
  the most other files. Coder sessions, QA fixes, PR feedback and the PO's full pass get it;
  the PO clone is indexed too and synced before each pass. `lunima-team-agent repo-map <dir>`
  prints it.
- **Models.** Coder, premium and PO stay on Opus; reviewer, critical reviewer and the team
  chat (`models.chat`) run on Sonnet.
- **Pacing** (`[pacing]`, default on, reserve 15 %). Claude reports the account's five-hour
  and seven-day utilisation in its stream (`rate_limit_event`); the agent keeps the newest in
  `state/limits.json`. A role whose every backend is Claude starts no new work while the
  week's use is ahead of an even spend up to the reset (`(1 − reserve) × elapsed + 5 %`), and
  none in a five-hour window that is ≥ 90 % used. So the weekly budget is used up close to
  the reset instead of hitting the hard limit mid-week, and the reserve stays for Max. Codex
  reports no utilisation and is not paced; QA runs no model. The figure counts every use of
  the account, interactive sessions included.
- **Tokens page** in the Control Center: the limit windows against the plan, tokens per role
  for today / 7 / 28 days and what they went to (implementation, review, retries, QA fixes,
  PO passes, merge checks), read incrementally from `logs/<role>/*.jsonl`.
- **Housekeeping.** Once a day per repo the coder removes worktrees below `work/wt` unused for
  7 days without uncommitted tracked changes (the local branch stays); empty logs of CLIs
  that failed before their first event are deleted.

## Product Owner (role `product-owner`, port of the C# loop)

One Claude pass per `interval_minutes` on the PO repo's integration branch (clone
`work/product-owner/<o_r>`, branch created from `base_branch` if missing): the built-in
`po-owner` prompt gets the repo, branches, labels, `docs/ROADMAP.md`, the open `agent-pr` PRs and
the open `agent-task` issues, plus the customer-review section. It runs on the subscription with
`models.product_owner`, `max_turns`, a hard time limit (`timeout_minutes`, killed when exceeded)
and the C# loop's headless env (no background tasks, 30-min foreground Bash).

- **Due**: once per slot — time is cut into `interval_minutes` slots counted from the Unix epoch,
  so every machine computes the same slots; at most `max_runs_per_day` passes per machine and day.
- **Worth it**: a pass is skipped without Claude when there is no open agent PR, the backlog has at
  least `backlog_min` task issues and no customer review is configured (checked ≤ every 5 min).
  It is also skipped when the backlog (PR heads, labels, issue titles; FNV fingerprint) did not
  change since the last full pass, for up to `unchanged_skip_hours` (24; 0 = never).
- **Merge check after QA** (event-driven): when an agent PR's head passed QA, a short `po-merge`
  pass (40 turns, 20 min) merges it if review, CI, base and analog scope check out, at most
  `merge_passes_per_day` times (12; 0 = off) and once per head. It runs under the PO's run lock
  and gives its heads back on a usage limit.
- **One machine per slot**: the pass claims `refs/team-locks/po-slot-<interval>-<slot>` (atomic
  create). The ref stays as the record that the slot ran; the other machine gets 422 and records
  `skipped` ("lief auf einem anderen Rechner"). Refs of the two previous slots are deleted. A usage
  limit gives the slot back (ref deleted) so the pass runs after the reset.
- **Customer review**: optional `customer_command` run before the pass with
  `LUNIMA_CUSTOMER_FEEDBACK=<state>/customer/feedback.md`; the file is first set to BLOCKED so a
  failed cycle never shows an old acceptance.
- `state/po-state.json` records day, runs_today, last start/end, result
  (`ok|error|timeout|usage-limit|skipped`), note and next due time for the Control Center.
- Differences to the C# loop: no workers (the coder role replaces them), no `agent-loop.json` /
  `state.json` pause (control.json like every role), one pass per slot team-wide instead of per
  machine, the prompt goes on stdin instead of a `.agent-loop/owner-pass.md` file.

## UX review (simulated users)

Role `ux-review` (off by default, `[roles] ux_review = true`). Once per night, in a window
starting at `[ux_review] hour` (4 h long), the computer-use tester of a lunima-agent-loop
checkout (`tools/ux-tester`) drives the real desktop app as personas from Lunima's
`docs/PERSONAS.md`: newcomer first launch, designing a circuit from scratch, importing a GDS
(a `.gds` found in the clone is substituted for `{SAMPLE_GDS}`), simulation trust, the
learner's logic journeys, editing/undo, manufacturing path. `goals_per_run` journeys per night,
rotating by day. Flow: clone on the integration branch → `dotnet build <app_project> -c
Release` → tester in customer mode (isolated app, exact report folder
`state/ux/reports/<stamp>`, product context from the clone's ROADMAP/PERSONAS on the first
journey, the sample GDS staged at a neutral path) → only a complete session (exit 0, not
partial/interrupted) is used: `--publish-report --no-screenshots` files `ux-finding` issues
(no API key needed) and the sanitised report replaces the body of the maintained issue
"UX report (simulated users)" (label `ux-report`) → `state/ux-state.json` (current run and,
separately, the last good report). Screenshots are deleted after processing; the newest 7
report folders are kept. The Product Owner prompt shows the newest report (≤ 3 days, from the
GitHub issue — so every machine sees it — else the local last good one) as fenced, untrusted,
non-gating evidence. It never blocks a merge.

The desktop lock is probed before building (Windows); an unchanged commit is not rebuilt.
A locked desktop or an error releases the night's lock so another machine can try; a locked
desktop is retried every 30 min, an error once.

The tester needs the Anthropic API (a subscription can't operate a desktop): the key comes
from `api_key_file` and is passed to the tester process only. A locked desktop is retried
One machine per night: lock ref `refs/team-locks/ux-<yyyymmdd>` (kept as proof after a
finished run, older ones deleted).

```toml
[roles]
ux_review = true

[ux_review]
tester_dir = 'C:\Users\me\lunima-agent-loop\tools\ux-tester'
api_key_file = 'C:\Users\me\.ssh\anthropic-ux.txt'
# optional: hour = 2, goals_per_run = 3, max_steps = 150, model = "claude-opus-5-5",
# min_severity = "major", app_project = "CAP.Desktop", python = "py -3", goals_file = ""
```

## Product discovery

Role `product-discovery` (off by default, `[roles] product_discovery = true`): one weekly run
of three sandboxed Claude sessions (scout, strategist, critic; file tools and web search only)
followed by deterministic validation and filing. Lock `refs/team-locks/discovery-<week>`,
progress committed on `discovery/<week>` after every step, draft PR labelled `discovery`,
state in `state/discovery/` (state.json, ledger.jsonl, report.md, previews/, private/). The
Product Owner reads accepted Decision Records. Architecture, governance and operation:
[`DISCOVERY.md`](DISCOVERY.md).
