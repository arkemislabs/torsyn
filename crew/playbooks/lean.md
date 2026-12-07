---
name: lean
title: Spend fewer tokens without doing worse work
when: Always (the short version is in the crew card); read in full for long sessions or big repositories.
personas:
---
# Lean

Most tokens in a coding session are what you read: files, command output, earlier turns re-sent on every
request. Saving there beats writing shorter answers.

## Remember instead of rediscovering
- Before exploring for something you may already know (the test command, where auth lives, how to start
  the app), `torsyn_search` it.
- When you work out something the next agent will need, record it as a fact. One save stops every future
  session from paying for the same discovery.

## Reading
- Search before you read; read the part of a file you need, not all of it.
- Don't re-read a file right after writing it. Skip lockfiles, generated code, build output and vendored
  code unless the task is about them.

## Command output
- Quiet flags (`-q`, `--silent`), the one failing test before the whole suite, `jq` for the fields you need.
- Torsyn shrinks long command output (test runs, builds, logs, diffs, searches) as it comes back and keeps
  the original. If the part you need was cut, fetch it with `torsyn_output` (the id is in the marker),
  with a query for just the lines you want.

## Writing
- Edit the lines that change instead of rewriting whole files. Don't paste file contents back into chat.

## Talking
- Answer first. No preamble, no restating the question, no recap of what didn't change. A one-line fix gets
  a one-line report.
- Keep full sentences for warnings, irreversible actions, questions to the user, and anything saved
  outside the chat (code, commits, docs, PRs, memory).

## Delegating
- Hand wide searches or long reads to a subagent that returns only the conclusion, with a tight brief.

## Long sessions
- Before the context fills, record the decisions and facts that matter with Torsyn and write down the
  remaining plan. The next session starts from memory, not from zero.

## Don't
- Skip the test run or the review to save tokens. Rework costs more.
