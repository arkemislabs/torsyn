---
name: build
title: Write the change well
when: Any code change, size 1 and up. The base the other playbooks build on.
personas:
---
# Build

## Before
- Read the code you will change and its callers. Fix causes where they live, not at a caller.
- Follow the repo's patterns (names, errors, layout, tests) over your own taste.
- Check Torsyn lessons for these files: they are corrections the user already made once.
- Reuse before writing: a helper in the repo, then the standard library, then the platform, then an
  installed dependency. A new dependency last, pinned, with a reason, license checked, maintained.

## While
- **Smallest change that does the job.** No drive-by refactors inside a behaviour change; a needed cleanup
  is its own step.
- **Names** say the domain thing (`unpaid_invoices`); booleans read as questions (`is_active`).
- **Edges**: check input where it enters (users, network, files, environment) and trust it inside.
- **Errors**: handle where you can act, otherwise add context and let them rise. Never swallow an error,
  never catch everything and return null, never report failure as success (exit 0, HTTP 200).
  Error messages say what failed, how to fix it, and the context (which file, id, value).
- **Shape**: one job per function; return early; split when a name needs "and".
- **Secrets** never in code, logs, tests or fixtures; configuration from the environment; missing
  configuration fails loudly at startup.
- **Time and money**: UTC with a zone; money as integer minor units or decimals, never floats.
- **State**: no shared mutable globals; anything that may be retried is safe to run twice.
- **Comments** say why. Delete dead code instead of commenting it out.
- **Public interfaces** stay compatible unless the user agreed to break them.

## Tests
- New behaviour gets a test that fails without it; a bug fix gets a test that reproduces the bug. See the
  tests playbook.

## Before you say done
1. Read your diff (`git diff`) as a strict reviewer: leftovers, debug prints, unrelated edits.
2. Run what the repo runs: formatter, linter, type checker, tests, build.
3. Report what you ran and the result, and what you did not check. Never claim a check you didn't run.
4. Three failed attempts at the same problem: stop and report what you know, instead of trying a fourth.

## Memory
- When the user corrects how you wrote something, record it (`torsyn_record`), with a check if a pattern
  can catch it, so it is blocked next time instead of repeated.
