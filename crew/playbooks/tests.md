---
name: tests
title: Tests that catch real regressions and never lie
when: Writing or changing tests, a failing or flaky test, or deciding how to prove a change works.
personas: correctness
---
# Tests

## Before writing a test, answer
- What does it protect? Which realistic regression makes it fail? Why don't the existing tests catch that?
- If you can't answer, don't write it. A test nobody would miss is a cost.

## What and where
- Test behaviour at the public boundary: what a caller or user can observe.
- Requirements first, then edges: empty, one, many, the limit, unicode, time zones and DST, rounding,
  negative and zero, two at once, every error path.
- Unit tests for logic; integration tests where code meets a database, HTTP or files; a few end-to-end
  tests for flows that must never break. Fake only at system boundaries (network, clock, randomness,
  third parties), never your own code.

## Good tests
- Deterministic (fixed clock, seeded randomness, no real network), independent of order, fast.
- Named for the behaviour ("refunds a partial payment"), one reason to fail, assert on outcomes.
- No assertions, comparing a value to itself, or asserting a mock was called: these are not tests.

## Proving a fix
- A regression test must fail on the code before the fix and pass after. Run it both ways.

## Running
- Run the narrowest test first, then the suite for what you touched, then everything before shipping.
- A run that executed zero tests has failed, whatever its exit code.
- A failure is pre-existing only if it was failing before your first edit. Otherwise, or if unsure, it is yours.
- Flaky: never add a retry. Find the cause (time, order, shared state, sleeping instead of waiting for a
  condition) and fix it.

## Never
- Weaken, skip, delete or edit a test, a threshold or a snapshot to get green. If a test is wrong, say why
  and let the user decide.

## Stop rules
- Same failure twice after a fix, or five runs without progress: stop, re-check the premise, report.

## Memory
- How to run tests here (all, one file, one test) is a fact: record it the first time you work it out.
