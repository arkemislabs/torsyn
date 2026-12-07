# Torsyn Immune: design (v0.5, agent-native, on everywhere, memory that keeps up)

## Intent
AI coding agents repeat mistakes. Today their "memory" is a set of notes (CLAUDE.md, rule files)
that agents follow roughly 80% of the time. Torsyn turns each human correction into an
**antibody**: a check that runs before the agent acts and blocks the mistake. Corrections that
can't be checked mechanically become **guidance memories**, which are retrieved and shown to the
agent when they're relevant.

**Agent-native (v0.3):** the chat agent drives Torsyn with its own judgment, through an MCP server.
It decides what is a lesson, records it, and judges which lessons apply. Torsyn's own code does
only what an agent cannot: deterministic enforcement before a tool call, validating checks against
their cases, and putting lessons in front of the agent at the right moments. Keyword guessing
(a regex correction detector, lexical prompt-time injection) is gone: it was the source of both the
missed corrections and the false injections measured in v0.2.

This is the first product layer of Torsyn, the memory and organization layer for agents.

## Goals
- Correct once, enforced everywhere: block repeat mistakes *before* the tool call runs (Claude Code `PreToolUse`).
- Memory the agent judges: an index of every lesson at session start (budgeted), point-of-use reminders on the files and commands the agent named, search beyond the budget; superseded facts dropped.
- Team-shared and reviewable: the library is a plain JSON file in the repo, so changes go through PR review.
- Fail open: Torsyn must never break the agent. Errors are logged and the call is allowed.
- No API key, no extra model. Enforcement and memory are local and offline. Learning runs **in the chat**: the agent that was just corrected already understands the mistake, so it records the rule with the `torsyn_record` MCP tool and Torsyn only validates and stores it. Harness-neutral: any MCP client can record (and `torsyn propose` covers clients without MCP).
- Errorless for the agent: every tool returns a message the agent can act on (never a crash); the server survives malformed input.

## Non-goals (v0.1)
- Cloud sync, dashboard, billing.
- Cursor and Codex adapters. The check engine is harness-neutral; adapters come next.
- Semantic (LLM-judged) runtime checks. Enforcement stays deterministic and fast.

## Research applied
| Source | What we took |
|---|---|
| TellOnce (arXiv 2606.13174, MIT repo YujunZhou/tellonce) | Pipeline: detect correction → atomic rule → resolve against library (add/revise/supersede/temporary/reject/unclear) → compile → validate with labeled cases (compliance, violation, non-applicable) + **blind reviewer**, up to 3 revision rounds, else guidance-only. The compiler may not weaken a rule to make it checkable. "Unknown" never blocks. |
| Accumulated behavioral rules (arXiv 2607.13091) | Rule fields: scope, rationale, traced-to source quote. A more specific rule subsumes a general one. Refine in place. |
| Generative Agents (Park et al. 2023) | Ranking = 0.6 relevance + 0.25 importance + 0.15 usage. |
| ACE (agentic context engineering) | Rules don't decay with age; a usage counter (log of hits) replaces recency. Facts keep 30-day recency. |
| LongMemEval (Wu et al.) | Key expansion: index each memory under the words people will use to ask for it (+5-8 Recall@5 in the paper). The recording agent writes `keywords` and `triggers` (path globs, command words). |
| Point-of-use evaluation (arXiv 2611.01718) | Irrelevant or repeated memory is the main failure. v0.2 fought it with a lexical precision gate (false injection still 0.33); v0.3 hands relevance to the agent (0.00 in the agent test) and keeps reminders to once per session. |
| Stale instruction files (arXiv 2610.30571) | Agents follow outdated notes over the code; one precedence sentence ("trust the repo") on every injection. |
| AgentGuard | Shape of the deterministic pre-action check. |
| Zep / Graphiti (bi-temporal memory) | Facts carry `valid_from` / `invalid_at`; superseding sets `invalid_at` instead of deleting, so history stays auditable. |
| BM25F | Field-weighted keyword relevance (requirement 1.0, keywords 0.7, rationale 0.4, tags 0.4) without embeddings or GPUs. |

**Where TellOnce differs:** it enforces at `Stop` (after the agent's turn). Torsyn enforces at
`PreToolUse` (before the action), keeps the library in a reviewable repo file for team sharing,
and treats memory retrieval and enforcement as one system.

## Architecture
```
<repo>/.torsyn/library.json   project lessons: versioned, committed, team-shared; created at the git
                              root the first time a project lesson is recorded
<repo>/.torsyn/state.sqlite   local: usage counters, per-session seen set, event log (gitignored)
~/.torsyn/library.json        personal lessons (scope "personal"): the user's own preferences, shown in
                              every project; also where lessons go outside any project
                              (the home folder and filesystem root are never projects)

MCP server (the agent drives it; zero dependencies, JSON-RPC 2.0 over stdio, protocol 2025-06-18)
  torsyn_record   validate (cases through the real checker, lint, duplicates, ids) -> save or NOT SAVED + reasons
  torsyn_search   BM25F over the library for an agent-written query; no gate (the agent judges)
  torsyn_list / torsyn_show / torsyn_retire
  tool errors come back as isError results with text; protocol errors as JSON-RPC errors; never exits

`torsyn setup` (once per computer; idempotent, marked, `--remove` undoes it)
  Claude Code   user hooks in ~/.claude/settings.json, MCP at user scope, allow mcp__torsyn
  Codex         same hooks in ~/.codex/hooks.json (apply_patch is split into one Write/Edit per file
                before checks run), [mcp_servers.torsyn] in config.toml, a note in AGENTS.md
  OpenCode / Cursor / Gemini CLI   MCP server + a note in the global instructions file; no blocking
  files that are not plain JSON are never rewritten; the step is reported instead
  install: a prompt the user pastes into any agent; the agent installs, runs setup and `torsyn doctor`

hooks (Claude Code, Codex) - only what a tool call cannot do
  SessionStart      -> index of every live lesson (id, tag, text; 4,000-char budget, importance then
                       usage first) + how to record; resets the session's seen set
  UserPromptSubmit  -> one-line reminder to record lessons (no detection, no retrieval)
  PreToolUse        -> evaluate enforced checks -> deny with reason (or warn)
                       + lessons whose triggers (agent-written globs / command prefixes) match, once per session

fallbacks
  `torsyn propose <file>`  same validation as torsyn_record, for clients without MCP
  `torsyn learn "..."`     headless compile with a separate model (claude -p or API key) + blind reviewer
```

## Memory (v3)
1. **Index at session start.** One line per live lesson, ordered by importance then usage, within
   `index_chars` (default 4,000, about 40 lessons). The agent reads it with full task understanding;
   "push it" after a rebase finds the force-push lesson with no shared word.
2. **Point of use.** Triggers the agent wrote (path globs, command words or prefixes) repeat a lesson
   right before a matching tool call, once per session; the most specific trigger ranks first.
   Word overlap with the path or command no longer triggers anything.
3. **Search beyond the budget.** `torsyn_search` runs the v2 BM25F index (code-aware tokens, stemmer,
   IDF prior of 30 memories, background-prose discount from 19,899 stdlib docstrings) with no gate:
   the agent wrote the query and judges the results, so a miss costs more than a weak hit.
4. **Ranking signals** (index order, search ties): importance (Generative Agents) and usage counts
   (ACE); facts also weigh recency.

**Agent test** (`bench/results.txt`): with only the index of the 35 benchmark lessons, a Sonnet agent
named a right lesson for every answerable situation of held-out sets 3 and 4 and nothing for every
no-answer situation (0.05-0.12 extra lessons per situation). v2 lexical recall on the same sets: hit
0.60-0.70, false injection 0.40-0.46. Caveat: the agent was asked directly; inside long tasks
attention is lower, which is why enforcement does not depend on memory.

Next: a team library past ~40 lessons leans on search; measure how often agents call it unprompted.
ACE-style helpful/harmful feedback could order the index.

## Memory that keeps up (v0.5)
Ideas from Supermemory (user profiles, temporal updates, contradictions, forgetting, a memory graph), rebuilt
for coding agents with Torsyn's rules: local, no API key, no extra model, the chat agent judges.
1. **Profile at session start** (`Memory.profile`): the budgeted index grouped into about the user,
   the project's rules, its facts and decisions, then recently (saved / blocked in 14 days, ending soon),
   then may-be-out-of-date. Same budget and ordering as before; stale items fill last.
2. **Kinds**: rule (how to act), fact (what is true), decision (what was chosen, why in rationale).
   Only rules can carry a check.
3. **Time**: `expires_at` (from `until`: a date or a span like 14d / 6w / 3 months). Past it, a
   lesson is not live: not listed, not enforced. `torsyn review --prune` retires ended lessons.
4. **Contradictions, judged by the agent**: after an add, `related_note` lists up to 3 saved lessons
   about the same thing (the v2 lexical index with the strict overlap gate). Nothing changes on its own;
   the agent retires the old one with `replaced_by`, or asks the user. Bench: 15/16 updates found,
   1/12 false notes (bench/run_related.py, frozen cases, requirement text only).
5. **History**: `superseded_by` chains; `Library.history` walks them; torsyn_show returns older
   versions with dates and the original quote.
6. **Forgetting without deleting**: facts and decisions untouched (not updated, not used) for
   `stale_days` (default 180) are flagged in the profile and in `torsyn review`. Rules never go stale.
7. **Map**: `torsyn graph` writes one self-contained HTML page (no network) from the combined view.

## Check DSL (deterministic)
```json
{
  "tools": ["Bash"],
  "when":   {"path_glob": ["**/*.py"]},
  "match":  [{"field": "command", "regex": "git\\s+push\\b.*(--force|-f\\b)"}],
  "unless": [{"field": "command", "regex": "--force-with-lease"}],
  "message": "Use --force-with-lease, never --force."
}
```
Virtual fields: `command` (Bash), `content` (Write.content / Edit.new_string / MultiEdit new strings),
`old_content` (Edit.old_string), `file_path`, `any` (whole tool input as JSON).
Result per rule: `violate` | `comply` | `na`.

## Decisions left to the builder (made here, as my calls)
- Python package, stdlib only at runtime; `anthropic` is an optional extra used only by the API fallback backend (`llm.py`).
- The UserPromptSubmit reminder runs on every message (~30 tokens) because agents forget standing instructions in long sessions; `"remind": false` in `.torsyn/config.json` turns it off.
- `init` approves the server (`enabledMcpjsonServers`) and allows its tools (`mcp__torsyn`) in the same settings file as the hooks, so recording never interrupts the user with a prompt. The tools write only under `.torsyn/`.
- In-chat learning has no blind reviewer: the agent writing the rule would be grading itself. Mechanical validation (cases through the real checker, minimum case coverage) still gates every check. The headless path keeps the blind reviewer.
- Headless compile model: the developer's Claude Code default, or `claude-sonnet-5-5` on the API (`TORSYN_MODEL` overrides).
- Hooks are written to `.claude/settings.local.json` by default (absolute interpreter path, per machine); `--shared` writes portable commands to `.claude/settings.json`.
