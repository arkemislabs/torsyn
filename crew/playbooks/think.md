---
name: think
title: Question the request before building
when: Size 3, or a new product or feature idea whose goal, user or size is unclear.
personas: skeptic
---
# Think

Make sure the right thing gets built at the right size. A wrong goal costs more than any bug.

## 1. Know what is known
- Torsyn decisions and facts for this area (`torsyn_search`), the code that would change, and what the
  user pointed at. Never ask what these already answer.

## 2. Say it back
- Two sentences: who it is for, what changes for them, how you would know it worked.

## 3. Pressure-test (skeptic)
- Give the skeptic your two sentences and the evidence, not your plan. Ask for the strongest reasons it is
  the wrong problem, the wrong size, or already solved.
- For a product idea, the skeptic also asks for evidence of demand, strongest first: people paying or
  pre-paying, a signed commitment, someone using a rough version unprompted, a named person with this
  problem today, then praise (weakest). And: what do they do today instead, and what does that cost them?

## 4. Options
- Two or three real alternatives, from the smallest version that delivers the outcome to the ideal one,
  each with what it costs and what it gives up. Recommend one.
- Then stop: the user picks. Don't start building on your own pick when the choice changes what gets built.

## 5. Ask well
- At most one question at a time: the one whose answer changes the most, with your recommendation.
- If nothing is open, state the plan in three lines and continue.

## Output
- The problem in two sentences; the chosen option; what is out of scope; the next concrete step.

## Memory
- The user's answers about goals, users and scope are decisions: `torsyn_record` kind `decision` with their
  reason. The next agent builds on them instead of asking again.

## Don't
- Ask a list of questions; argue with a recorded decision without new evidence; use this for size 0-2 work.
