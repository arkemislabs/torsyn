---
name: qa
title: Use the real thing like a demanding user
when: After building a size 2 or 3 change that can run: an app, a page, an API, a CLI, a job.
personas: qa
---
# QA

Tests prove what the author thought of. QA finds the rest, in the running product.

## 1. Run it
- Start it the way the repo does (`torsyn_search` for how). A browser tool if you have one; otherwise
  `curl`, the CLI, or a short script. Never write to production data without the user naming it.

## 2. Checks, from the change
- **The main path**, start to finish, and each thing the user asked for.
- **It really happened**: check the durable effect (the row, the file, the email queued), not just the
  response. A 2xx is not completion.
- **Odd input**: empty, very long, special characters, unicode (accents, CJK, right-to-left, emoji with
  joiners), unbreakable long words and URLs, zero, negative, the maximum, null vs empty.
- **Who**: signed out, another user, missing permission.
- **Failure**: a dependency erroring or slow, offline, partial failure halfway through.
- **Twice and out of order**: double submit, retry, two tabs, two requests in either order.
- **Screens** (per page): looks right, every control works, forms (empty, invalid, long, special), links,
  loading / empty / error states, console clean, 375px wide, keyboard only.
- **Counts**: plural forms with 0, 1, 2, 5, 11, 21, 101 where text shows numbers.

## 3. Evidence
- For each check: what you did, what should happen, what happened. For every failure a screenshot,
  response or log line. Observed once is not the same as reproduced: say which.
- Severity: critical (blocked, data loss, crash), high (no workaround), medium (workaround), low (cosmetic).

## 4. Fixing what you find
- Smallest repro, then the debug playbook: regression test first, minimal fix, rerun all checks.
- Stop after two reverted fixes or when fixes start touching unrelated code; report instead.

## 5. Report
- A short table: check, result, severity. Found N, fixed M. What you could not test and why.

## With a subagent
- `torsyn-qa` can run the checks independently; give it how to start the app and what changed.

## Memory
- How to start the app locally, seeded test accounts, and known flaky areas are facts: record them.
