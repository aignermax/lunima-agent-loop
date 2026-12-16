Continuing work on issue #{issue_number}: {issue_title}

## Progress So Far

Session {session_number} - Total turns used: {total_turns}
Branch: {branch_name}{branch_note}

{recent_notes}

## Your Task

Continue where you left off; `git status` and `git log` show what the earlier sessions did.
1. The repository's guide (`AGENTS.md` / `CLAUDE.md`) is in your context: take the build and
   test commands and the rules from it, do not read it again.
2. Find your way with `codegraph_explore` instead of grep/sed in the shell; grep only literal
   text. If a codegraph tool reports "not initialized", use grep instead: do not ask anyone and do not build the index yourself.
3. Build and run the tests of the area you changed; fix what fails. Never rerun the same
   failing test more than twice without a change.
4. Re-read the issue: investigate/test/verify → tests only; a feature → the full stack the
   repository's guide describes.
