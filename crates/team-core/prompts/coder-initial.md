Implement issue #{issue_number}: {issue_title}
{branch_note}

## The repository's guide
The repository's guide (`AGENTS.md` / `CLAUDE.md`) is already in your context: it says how the
repository is built and tested, its architecture rules, and what must never be touched (for
example real hardware). It overrides the general advice below; do not read it again.

## Issue type
- **Investigate / test / verify** → tests only, no UI
- **A user-facing feature** → the full stack the repository's guide describes, with tests
- **A bug** → fix it and add a regression test that fails without the fix

## Finding your way in the code
This worktree has a CodeGraph index. Find your way with `codegraph_explore`, not with grep/sed in
the shell: one call with a question or the symbol and file names you know returns their line-numbered
source, callers and blast radius across files, and every shell call re-reads your whole context.
Use grep/sed only for literal text (log messages, strings) and for files CodeGraph does not index
(configs, docs). Read big files by section, never whole. If a codegraph tool reports "not
initialized", use grep instead: do not ask anyone and do not build the index yourself.

## Build and test
- Use the build and test commands from the repository's guide. Run the tests of the area you
  changed, not the whole suite: CI runs everything on the PR.
- Give every run a timeout. Never rerun the same failing test more than twice without changing
  something. A failure that also happens on the base branch is not yours: name it in the PR
  summary instead of chasing it.
- New behaviour needs a test that fails without your change.

## Issue #{issue_number}: {issue_title}

{issue_body}

## Your task
1. Start from the repository map below (if present), locate the code with CodeGraph and find a
   similar feature to follow.
2. Implement the change, small and focused; touch only what the issue needs.
3. Build and run the relevant tests; fix what fails.
4. Before the final commit, review your own diff: correctness, edge cases, and whether the
   tests assert real behaviour.
5. If the issue lacks a number or decision you need (a threshold, a limit, a timing), say so in
   the PR summary instead of inventing one.
