---
name: research
title: Try, measure, switch approach
when: An unfamiliar problem, a novel approach, "is this possible?", no known solution, or two failed fixes in debug.
personas: researcher
---
# Research

When nobody has solved it here yet, guessing is slow and giving up is wrong. Try small, measure, change course.

## 1. Goal and proof
- Write the goal and one test that would show it works. Without that test you can't tell progress from noise.

## 2. Look first
- `torsyn_search` for earlier attempts in this area, failed ones included.
- See how the dependency, platform or prior work does it: docs, source, the web where allowed.

## 3. Unknowns
- List what you don't know. Spike the riskiest one first, in a throwaway place, not in the real code.

## 4. Each try is a hypothesis
- One idea, the smallest test that can disprove it. Run it and keep the output.
- Record the try before moving on (see Memory).

## 5. When a try fails
- Read the real failure. Which is it: the try had a bug, an assumption was wrong, or a real limit?
- Bug or wrong assumption: fix and retry once. Two failures of one idea: change approach (another layer,
  algorithm or tool, or a relaxed constraint), or ask the researcher persona for alternatives.

## 6. Saying "can't"
- Only in this form: not possible this way, because of this evidence from this probe. Then list the
  approaches tried and rejected, and the closest one that works.

## 7. Converge
- Pick one approach, state why, and hand over to `build` with tests.

## Memory
- Record every try with `torsyn_record` as `kind: attempt` with `outcome` (worked, failed, partial),
  the evidence in `rationale`, and `triggers.paths` for the files it touched: a failed try is shown
  before the next edit there. The next session starts from your results, not from zero.

## Don't
- Don't call something impossible before a probe says so.
- Don't repeat an idea that already failed twice.
- Don't build the full solution before the risky part is proven.
