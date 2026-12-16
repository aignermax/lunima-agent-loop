Review PR #{pr_number} (branch `{branch}` into `{base_branch}`) for issue #{issue_number}.
This review is the only code review the PR gets: QA only builds and tests, the product owner
does not re-read the diff.

## Issue
**{issue_title}**

{issue_body}

## Changed files
```
{diff_stat}
```

## How to review
1. If your tools offer the `code-review` skill (Claude Code), run it exactly once on this PR:
   the Skill tool with skill `code-review` and args `{review_effort} {pr_number}`. It reviews
   the diff for correctness bugs and verifies its findings; do not repeat its work by hand.
2. Without that skill, review the diff yourself, one file at a time:
   `git diff origin/{base_branch}...HEAD -- <file>`. Find callers of changed symbols with
   `codegraph_explore` (grep only for literal text).
3. Check what the skill does not:
   - Does the diff solve the issue's acceptance criteria? Exception: a PR whose description
     starts with **Unfinished:** ran out of budget and delivers part of the issue. Judge that
     part (correct, tested, safe to merge on its own); missing scope is not BLOCKING; name
     what is left in your summary.
   - Tests exist for new logic and assert real behaviour, not just call shape.
   - Comment hygiene: added lines must not contain WHAT-comments (restating the code) or
     change-justification comments ("now handles X correctly"); rationale belongs in the
     commit message. This review is the only check for it: violations are BLOCKING.
     WHY-comments, license headers and public API doc comments are fine.
   - Hard rules of the repository's guide (AGENTS.md / CLAUDE.md).

## Output format (strict)

End your review with EXACTLY this block (parsed by tooling):

```
=== REVIEW RESULT ===
VERDICT: <OK | BLOCKING>
SUMMARY: <one sentence>
=== FINDINGS ===
- [SEVERITY] <file:line> — <issue> — <suggested fix>
=== END ===
```

Severity: BLOCKING (must fix: a verified correctness or security bug, unmet acceptance
criteria, missing tests for new logic, comment-hygiene violations) or NIT (suggestion).
If the verdict is OK, the findings list may be empty.

Do not modify files and do not commit: read-only review.
