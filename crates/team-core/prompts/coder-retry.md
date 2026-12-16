The reviewer found problems in your PR for issue #{issue_number} (branch `{branch}`).
Fix exactly these findings, nothing else.

## Reviewer verdict: BLOCKING
{review_summary}

## Findings
{findings_text}

## What your branch changes
```
{diff_stat}
```

## How
- The findings name file and line: open those places directly (`codegraph_node`, or a line
  range of the file). Do not re-explore the repository and do not re-read its guide: it is
  already in your context.
- BLOCKING findings must be fixed; NIT findings only if trivial.
- Build and run only the tests of the code you touched, with the guide's commands.
- Commit to `{branch}`; the reviewer runs again automatically.

## Issue #{issue_number}: {issue_title}
{issue_body}
