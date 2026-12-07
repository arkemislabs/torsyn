---
name: plan
title: A plan argued out by an architect and a skeptic
when: Size 2 and 3: new behaviour across files, data model or API changes, anything hard to undo.
personas: architect, skeptic
---
# Plan

At size 2 the plan is a few lines in chat. At size 3 two personas argue it before code exists.

## 1. Gather (you)
- Torsyn decisions and facts for this area (`torsyn_search`): build on them, don't re-argue them.
- The code paths: entry points, data model, callers of what will change, existing tests, how similar
  features are built here. Copy the local pattern.
- What already exists that does part of this: helpers in the repo, the standard library, the platform,
  installed dependencies, in that order, before anything new.

## 2. Draft (architect)
- **Changes**, file by file.
- **Data**: new fields or tables, migrations, existing rows, backfill.
- **Interfaces**: signatures, request and response shapes, errors. Errors say what failed, how to fix it,
  a stable code and the context; failure is never reported as success.
- **Failure modes**: for each new path, what can fail, whether it is handled, whether a test covers it, what
  the user sees, whether it is logged. Unhandled, untested and silent together is a critical gap.
- **Proof**: which tests show it works, at which level.
- **Rollout and undo**: flag, migration order, compatibility, rollback.
- **Not in scope**: what this plan deliberately leaves out.
- A new module boundary: sketch two different designs and pick one, in a sentence each.

## 3. Argue (skeptic, then architect)
- The skeptic attacks: a simpler way, the wrong size, hidden coupling, what breaks for existing users or
  data, what is untested, what hurts in six months.
- The architect answers each point: change the plan or say why not. At most two rounds.
- You sort what is left:
  - mechanical (one right answer): decide it;
  - taste (reasonable people differ): decide it, and show the user what you chose;
  - changes to what the user asked for: never decide alone; ask.

## 4. Fit
- More than about 8 files or 2 new modules: split into steps that each ship and test on their own.
- Size 3: tell the user the plan in a few lines and wait for a yes on anything hard to undo.

## 5. At the end of the work
- Check the plan against what was built: each item done, partial, not done, or changed (and why). List any
  behaviour change nobody planned. The review uses this.

## Memory
- Each real choice is a decision: `torsyn_record` kind `decision`, rationale = why it beat the other option.
