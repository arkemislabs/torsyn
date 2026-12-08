---
name: debug
title: Find the cause, then fix it once
when: Something fails, crashes, gives a wrong result, or a test is flaky.
personas: correctness
---
# Debug

## 1. Reproduce
- Exact steps, input and environment. Make it fail on demand, ideally as a failing test.
- Can't reproduce: collect evidence (logs, versions, data) before changing code.
- `torsyn_search` the error and the area first: the trap may already be known here.

## 2. Read
- The whole error, starting with the first one. The full stack trace. What changed recently in the area
  (`git log -p`, dependency and config changes).

## 3. Narrow
- One hypothesis at a time: write it, test it, write the result.
- Halve the search space: `git bisect`, half the input, half the path, targeted logs or asserts.

## 4. Root cause
- Keep asking why until the explanation accounts for every symptom. A fix that doesn't explain the bug
  isn't the fix. A second fix on the same idea means the idea needs re-checking, not a third fix.

## 5. Fix
- The smallest change at the cause, not a guard at the symptom.
- A regression test that fails before the fix and passes after.
- Search for the same mistake elsewhere and fix it or list it. Remove temporary logging.

## When stuck
- Two failed fixes, or a problem nobody here has solved: switch to the `research` playbook.
- Three disproved hypotheses: stop. Write what you know and what you ruled out.
- Get a fresh look without your theory: give the correctness persona the symptom and the code only, or
  ask the user the one thing only they know.

## Memory
- A trap of this project ("tests share one database; run them with --forked") is a fact or rule: record
  it, with a check if a command pattern caused it.
