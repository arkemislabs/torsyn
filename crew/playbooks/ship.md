---
name: ship
title: Commit, open the PR, and show the evidence
when: When the user asks to commit, push, open a PR or release; at the end of size 3 work.
personas:
---
# Ship

## 1. Up to date
- On a branch: bring in the latest default branch before the final test run, so you test what will merge.

## 2. Clean diff
- Only intended changes. No debug output, commented-out code, stray files, large binaries.
- No secrets: `.env`, keys, tokens, passwords, personal data in fixtures. Generated files as the repo expects.

## 3. Checks, with evidence
- Run what the repo runs: formatter, linter, type checker, tests (all of them before a release), build.
- Evidence is tied to the code it ran on: note the commit (`git rev-parse --short HEAD`) and whether there
  were uncommitted changes. Results from before your last edit don't count.
- A failing check is in the way, not in the report: fix it, or stop and tell the user.

## 4. Compatible
- Migrations and deploy order are safe; new environment variables are documented; flags default safe;
  existing API clients keep working.
- Version and changelog: only if the repo keeps them. Patch for fixes, minor for new features, major or a
  question to the user for breaking changes. User-facing changelog lines (Added / Changed / Fixed / Removed).

## 5. Commit
- Small commits that each build and carry their own tests. Follow the repo's message style (`git log`);
  otherwise an imperative subject under 72 characters and a body that says why.

## 6. Pull request
- Title: what changes. First lines (at most three): what changed, why, and anything the reader must do.
- Then: what changed in more detail; how it was checked (each command and its result, screenshots for
  screens); review findings fixed and deferred; risks and how to roll back; what was not checked.
- Link the issue; write "Closes #N" only if all of it is delivered.

## Never, unless the user asked
- Push to the default branch, force push, skip hooks (`--no-verify`), merge your own PR, deploy, publish.

## After a deploy the user asked for
- Watch errors and latency for the changed area; know the rollback command first. An HTTP 200 proves the
  site is up, not which version is live.

## Memory
- Commit style, branch names, PR template and release steps are rules and facts: record them the first
  time the user corrects one.
