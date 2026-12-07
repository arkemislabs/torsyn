---
name: review
title: Review by a panel sized to the risk, every blocker proven
when: Before calling a size 2 or 3 change done, or when the user asks for a review.
personas: correctness, security, performance, maintainer, design
---
# Review

## Who reviews
- Small, low-risk diff (under ~100 changed lines of product code, nothing touching auth, money, personal
  data, migrations, public APIs or concurrency): you, one careful pass, plus an edge-case pass.
- Size 2: the correctness persona, plus design if people see the change.
- Size 3: correctness, security, performance and maintainer in parallel, plus design if people see it.
- A reviewer that did not run (no subagents, timed out, skipped) is missing coverage. Say so; never count
  it as a pass.

## 1. Brief (you)
One brief, the same for every reviewer:
- The goal in one line, in the user's words, and the plan items if there was a plan.
- The diff: `git diff $(git merge-base HEAD <default branch>)` plus uncommitted and untracked files.
- How to run the tests and the app. The Torsyn lessons for these files (`torsyn_search`).
Leave out your opinion of the change. A reviewer told "looks fine" finds less.

## 2. Review (reviewers)
- With subagents (`torsyn-<persona>`): start them all at once. Without: one pass per persona
  (`torsyn_playbook` with its name), write that pass's findings down before the next, re-read the diff fresh.
- Sideways sweep: when a bug is found at one entry point, search for the same pattern at every sibling
  (other handlers, other call sites). A new enum value or field: find every consumer, including outside the diff.
- Gate check: list anything that weakens a safety net: deleted or skipped tests, relaxed thresholds,
  regenerated snapshots, lint or type suppressions, `--no-verify`, `continue-on-error`, swallowed exceptions.

## 3. Judge (you)
- **Blocking** only if it would fail a test, break production, or lose or leak data or secrets; or a gate
  was weakened. Everything else is "should fix" or "minor".
- A blocking finding needs: `path:line`, the exact line quoted from the file on disk, the input that
  triggers it and what happens, and a check of the callers and guards that might already prevent it.
  Missing any of these: it is not blocking.
- Prove it: read the callers, run the code or a quick test. Keep it only if the failure really happens.
- One root cause is one finding, at its highest severity. Never downgrade a bug you proved.
- Drop: style nits, "I would design it differently", hypotheticals with no trigger, findings that need
  context nobody has. "No findings" is a complete, valid result.

## 4. Act
- Fix yourself what a senior engineer would apply without discussion (dead code, an obvious N+1, a stale
  comment, a missing null check with a proven trigger). Rerun the tests. Report each as
  `fixed path:line: problem -> fix`.
- Ask the user, in one batched question: security choices, races, behaviour or API changes, removed
  functionality, fixes over ~20 lines, and every weakened gate (restore it / keep it with a reason).
- Bug fixes get a regression test that fails before the fix.

## 5. Report
- Who reviewed (and who did not run), what was proven and fixed, what waits for the user, how many findings
  were dropped and why, what was not checked.

## Memory
- When the user agrees a finding is how this codebase must always work ("handlers check org ownership"),
  record it with `torsyn_record`, with a check if a pattern can catch it. Next time it is blocked before
  review.
