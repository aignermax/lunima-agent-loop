A human reviewer left feedback on PR #{pr_number}
(branch `{branch}`, title: {pr_title}). Implement what they asked for and
push to the same branch.

## Reviewer Feedback (verbatim)
{comment_body}

## Your Task
1. The repository's guide (AGENTS.md / CLAUDE.md, already in your context) has the conventions,
   build and test commands. Locate code with `codegraph_explore`, not grep/sed (grep only
   literal text).
   If a codegraph tool reports "not initialized", use grep instead: do not ask anyone and do not build the index yourself.
2. Implement the requested change. Stay focused — only what the feedback
   asks for (plus tests). Do not refactor unrelated code.
3. Build and run the tests of the area you changed, with the commands from the guide.
4. **If the change affects UI:** re-render the visual walkthrough so the
   reviewer sees the new state without checking out. Using the headless
   screenshot harness (see `UnitTests/UI/UiScreenshotTests.cs` for the
   Avalonia + Skia pattern), save step-ordered PNGs to
   `artifacts/ui-screenshots/issue-{issue_number}/` (e.g. `01-initial.png`,
   `02-after-click.png`) plus a `manifest.json` array of
   `{{"file": "...", "caption": "..."}}` entries (captions: ONE short
   sentence each). They are embedded into a reply comment automatically.
5. Commit to branch `{branch}`. Do NOT open a new PR.

End your final message with EXACTLY this block (parsed by tooling; 3-6
short bullet lines describing what you changed and why):

=== FEEDBACK REPORT ===
- <what changed>
- <what changed>
=== END ===
