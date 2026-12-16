# Codex CI merge gate

Parent integration: pass every value from `codex_hooks::config_overrides()` as a separate
`-c` argument on unrestricted sessions (loop and chat). Do not pass
`--dangerously-bypass-hook-trust`: the returned trust override approves only the embedded
gate. Run with `--ignore-user-config` and plugins disabled, as the parent runner does, so user
trust does not enable additional hooks. Administrator-managed hooks remain policy.

Requires Node.js and Codex 0.169.0. The compressed asset keeps the command below Windows'
8191-character cmd limit. The gate (`codex-ci-gate.cjs`, a PreToolUse command hook, no model)
blocks `gh pr merge` while the PR's CI is pending or red.

The former commit-comment review hook (a separate Codex review per `git commit`) is gone: the
coder's reviewer is the only code review of a PR.

Hook sources merge across config layers, so an empty CLI hooks table does not erase project
hooks: https://learn.chatgpt.com/docs/hooks

Trust keys and hashes are version-sensitive. Codex rust-v0.169.0 explicitly uses
`C:\` for its Windows synthetic session-flags path, not the current drive:
https://github.com/openai/codex/blob/rust-v0.169.0/codex-rs/hooks/src/engine/discovery.rs

After editing the script or hook definition, regenerate with:

```text
node crates/team-core/assets/codex-hooks-build.cjs --write
node --test crates/team-core/assets/codex-hooks-cli.test.cjs
cargo test -p team-core codex_hooks -- --include-ignored
```

The build helper discovers and verifies the hash using the installed app-server
in a temporary CODEX_HOME. The CLI test uses a local fake Responses endpoint and
temporary CODEX_HOME and verifies that the gate's denial reaches the model. Neither test needs
credentials. The Node-dependent Rust asset check is ignored in ordinary Cargo tests.
Windows execution was tested; Linux uses the same Node implementation and POSIX
process-group cleanup, but was not executed in this environment.

The PreToolUse CI gate ports the global Claude `ci-gate-merge.js` policy for
`gh pr merge` and REST `gh api -X PUT repos/OWNER/REPO/pulls/N/merge`. It invokes
only `gh pr checks --json name,state,bucket`. All checks must pass or be skipped;
pending, failed, cancelled, missing, unknown, or unreadable checks deny the tool.
The original Claude gate's `ask` becomes `deny` in headless runs, with a request
for human review. `--auto` and `--disable-auto` retain the original exemptions.
`LUNIMA_GH_EXECUTABLE` optionally selects a native gh executable. The query budget
is 25 seconds inside a 30-second hook timeout. As with the original gate, arbitrary
shell aliases, scripts, GraphQL merges, and other merge clients are not covered.

Run CI-gate unit tests with `node --test crates/team-core/assets/codex-ci-gate.test.cjs`.
The native CLI tests also verify denial before a simulated merge command executes;
they deliberately use a nonexistent gh path and never invoke a live merge.

The parent handles global memory injection directly: the inspected SessionStart
PowerShell loader reads sorted UTF-8 `~/.claude/memory/*.md` files with source
headings. No PowerShell invocation is needed. Global wmux lifecycle handlers are
UI telemetry and intentionally omitted from headless automation.
