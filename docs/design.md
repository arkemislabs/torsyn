# Torsyn: design (1.0, one Rust binary: memory, immune system, crew, lean output)

## Intent
AI coding agents repeat mistakes, destroy work now and then, and work the same way on a typo as on a
migration. Their "memory" is a set of notes (CLAUDE.md, rule files) that agents follow roughly 80% of the
time, and their process is whatever the prompt suggests. Torsyn turns each human correction into an
**antibody** (a check that runs before the agent acts) or a **memory** (shown when relevant), guards against
destructive commands nobody had to teach, and gives the agent an engineering process sized to the request.

**Agent-native:** the chat agent drives Torsyn with its own judgment, through an MCP server and hooks. It
decides what is a lesson, records it, judges which lessons apply, sizes each request and reads the
playbooks it needs. Torsyn's own code does only what an agent cannot: deterministic checks before a tool
call, validating recorded checks against their cases, putting lessons and playbooks in front of the agent
at the right moments, and shortening tool output before it enters the context. No keyword guessing, no
extra model, no API key.

## Goals
- Correct once, enforced everywhere: block repeat mistakes *before* the tool call runs (PreToolUse).
- Never destroy work by accident: a built-in guard denies the catastrophic and asks on the recoverable.
- Work sized to the request: a one-line hint on every prompt; playbooks and personas on demand.
- Pay only for context that matters: long command output is shortened, the original one call away.
- Team-shared and reviewable: the library is a plain JSON file in the repo, so changes go through review.
- Fail open: Torsyn never breaks the agent. Errors are logged and the call is allowed (one exception: a
  broken lessons file never lets a command the guard denies through).
- One small binary: no runtime, no dependencies to install, hooks fast enough to run on every call.

## Non-goals
- Cloud sync, dashboard, billing.
- Semantic (LLM-judged) runtime checks. Enforcement stays deterministic and fast.
- Running the crew's process for the agent. Torsyn supplies the hint, the cards and the personas; the
  agent does the work. Hooks that force a process (gstack's contract hooks) were measured to work but
  tie Torsyn to one harness; left for later.

## Research applied
| Source | What we took |
|---|---|
| TellOnce (arXiv 2606.13174, MIT repo YujunZhou/tellonce) | Correction → atomic rule → resolve against the library → compile → validate with labeled cases; never weaken a rule to make it checkable; "unknown" never blocks. |
| Accumulated behavioral rules (arXiv 2607.13091) | Rule fields: scope, rationale, traced-to source quote. Refine in place. |
| Generative Agents (Park et al. 2023) | Ranking = relevance + importance + usage. |
| ACE (agentic context engineering) | Rules don't decay with age; usage counts replace recency. |
| LongMemEval (Wu et al.) | Index each memory under the words people use to ask for it: the agent writes `keywords` and `triggers`. |
| Point-of-use evaluation (arXiv 2611.01718) | Irrelevant or repeated memory is the main failure: the agent judges relevance; reminders once per session. |
| Stale instruction files (arXiv 2610.30571) | One precedence sentence ("trust the repo") on every injection. |
| Zep / Graphiti | Facts carry validity; superseding keeps history. |
| BM25F | Field-weighted keyword relevance without embeddings. |
| gstack (MIT, garrytan/gstack) | Only what it measured: a one-line routing hint loaded the right skill in 58/60 sessions vs 0/60; its review evidence rules (blocker = path:line + quote verified on disk + trigger + callers checked; "no findings" is valid; a reviewer that didn't run is missing coverage); test rules (value bar, fail before / pass after, zero tests run = fail); the guard's deny / ask / allow split, git discards asked only when work would be lost, and its benchmark (98.1% caught, 0.39% false asks). Dropped: 224 binaries, the TypeScript runtime, telemetry, section mazes. |
| Vercel agent-skills (no license: ideas only), web-interface-guidelines and writing-guidelines (MIT) | Rule cards instead of one 28k-token compiled guide; outdated React advice corrected (memo under React Compiler 1.0, `ssr: false` in server layouts); gaps filled: accessibility, i18n, security, forms. |
| caveman (Apache-2.0, JuliusBrussee/caveman) | Style rules save little; shortening tool output saves the most (-16% input, -43% cost on its tasks). Its fail-closed rules: small input, file reads and "show everything" pass through; deterministic; the original kept by hash and retrievable. |

**Where TellOnce differs:** it enforces at `Stop` (after the agent's turn). Torsyn enforces at
`PreToolUse` (before the action), keeps the library in a reviewable repo file, and treats memory and
enforcement as one system.

## Architecture
```
torsyn (one binary, ~4.5 MB; the pip wheel carries only it)
  crates/guard    destructive-command guard: own Bash / PowerShell / cmd parser, no dependencies
  crates/shrink   tool-output shortener + store of originals (sha256-named files)
  src/            memory, checks, hooks, MCP server, setup, crew

<repo>/.torsyn/library.json     project lessons: committed, team-shared
<repo>/.torsyn/memory/<id>.json  the librarian's memories, one file each: committed, team-shared
<repo>/.torsyn/state.json       local: usage counters, per-session seen set, verified_at, shown times,
                                usefulness counts, digest offsets, archive status (gitignored)
<repo>/.torsyn/events.jsonl     local: blocks, warnings, guard decisions (gitignored)
<repo>/.torsyn/freeze.json      local: the edit boundary, if any (gitignored)
<repo>/.torsyn/memory.cache     local: the parsed node files, reused while no file in memory/ changed
                                name, size or time; hooks read it instead of every node (gitignored)
<repo>/.torsyn/playbooks/*.md   optional project playbooks (override built-ins by name)
~/.torsyn/library.json          personal lessons; also where lessons go outside any project
~/.torsyn/outputs/              originals of shortened output, kept 7 days / 200 MB

MCP server (JSON-RPC 2.0 over stdio, protocol 2025-06-18)
  torsyn_record    validate (cases through the real checker, lint, duplicates) -> save or NOT SAVED + reasons
  torsyn_search    BM25F over the library for an agent-written query; the agent judges
  torsyn_list / torsyn_show / torsyn_retire
  torsyn_playbook  no name: sizing card + menu; a name: that playbook or persona brief
  torsyn_output    the full text of a shortened output, or the lines matching a query
  torsyn_digest    the condensed episode of a session for the librarian (8 tools in all)

hooks (Claude Code; Codex gets all but PostToolUse)
  SessionStart      lesson profile (4,000-char budget) + how to record + freeze note + crew card;
                    prunes the output store
  UserPromptSubmit  one line: size the request (crew 0-3), record lessons
  PreToolUse        freeze -> guard -> enforced lesson checks -> point-of-use lessons
                    deny returns at once; ask still runs the lessons (a lesson block wins, with both reasons)
                    Codex has no "ask": it becomes deny
  PostToolUse       Bash / PowerShell output shortened -> updatedToolOutput (Claude Code only)
  Stop              after real work, asks for a torsyn-librarian run (gate below)

`torsyn setup` (once per computer; idempotent, marked, `--remove` undoes it)
  Claude Code   hooks in ~/.claude/settings.json, MCP at user scope, allow mcp__torsyn,
                10 persona subagents in ~/.claude/agents/torsyn-*.md
  Codex         hooks in ~/.codex/hooks.json (apply_patch split into one Write/Edit per file),
                [mcp_servers.torsyn] in config.toml, 10 agents in ~/.codex/agents/torsyn-*.toml, a note in AGENTS.md
  OpenCode / Cursor / Gemini CLI   MCP server + a note in the global instructions file
  files that are not plain JSON are never rewritten; an agent file setup did not write is never replaced
```

## The crew
- **Sizing.** 0 answer, 1 change (the matching playbook), 2 feature (plan, build, review by one reviewer,
  qa if it runs), 3 high stakes: auth, permissions, money, personal data, migrations, deleting data,
  concurrency, deploys, public APIs (think, plan with architect and skeptic, build, a full review panel in
  parallel, qa, ship). The agent judges; the user's "quick" or "full crew" overrides. The hint rides on
  every prompt because prose instructions alone were measured not to route (gstack: 0/60).
- **Playbooks** (`crew/playbooks/*.md`, compiled in): rule cards with front matter `name`, `title`, `when`,
  `personas`. Read on demand through one MCP tool, so their text costs nothing until a step needs it.
- **Personas** (`crew/personas/*.md`): front matter `name`, `title`, `description`, `tools` (or inherit),
  `reports` (findings / objections / plan / checks). Reviewers share `_findings.md`: search Torsyn first,
  what counts as blocking, the evidence gate, the report format. Installed as subagents where the tool
  has them; elsewhere the agent does one pass per role with the persona's brief.

## The guard
Parses each command like a shell (quotes, chains, substitutions, heredocs, nested `bash -c` /
`pwsh -Command` / `cmd /c`, `cd`), looks through wrappers (`sudo`, `env`, `npx`, ...) and judges each
simple command by what it would destroy. Data never triggers (commit messages, echo, grep patterns).
Deny: recursive deletes of `/`, home, system or top-level personal folders; force push or delete of the
default branch; disk wipes. Ask: other recursive deletes outside scratch, deletes outside the project,
git discards over uncommitted work, history rewrites, destructive SQL and infrastructure, pipes to a
shell, encoded or obfuscated commands. Scratch (temp folders, build output and caches inside the project)
is free. One optional `git status` (1.5 s timeout); 37 µs per command on average otherwise. Rules,
corpus and measurements: `crates/guard/README.md`.

**Freeze:** `torsyn freeze <dir>` writes the boundary to the state folder; PreToolUse denies any edit
(`Write`, `Edit`, `MultiEdit`, `NotebookEdit`, Codex patches) and any shell write (redirections, `tee`,
`rm`, `mv`, `cp`, `sed -i`, `Set-Content`, ...) that lands outside it, resolving `..`, `~`, drive letters
and symlinks.

## Lean output
PostToolUse hands Bash / PowerShell stdout and stderr to `torsyn-shrink`. Compressors: terminal redraws,
repeated lines, logs (errors plus first and last lines kept), test runs (pytest, cargo, jest, vitest, go,
junit: counts plus every failure), builds, diffs (context collapsed), git log, search results (grouped by
path). Fail closed: under 512 bytes, file reads, exhaustive requests, already shortened text, savings under
25% or any panic leave the output untouched. The original is stored under its sha256 handle unless it
looks like it holds a secret (then nothing is shortened, because the agent couldn't get it back).
Measured: 57% smaller over 15 recorded fixtures (`crates/shrink/tests/bench.rs`).

## Memory
1. **Profile at session start**: the budgeted index grouped into about the user, the project's rules, its
   facts and decisions, then recently (saved / blocked in 14 days, ending soon), then may-be-out-of-date.
2. **Point of use**: triggers the agent wrote (path globs, command words) repeat a lesson right before a
   matching tool call, once per session.
3. **Search beyond the budget**: `torsyn_search` runs the retrieval pipeline (below: the hot set, the BM25F
   index with code-aware tokens, stemmer and a background-prose discount, then the significance gate).
   With `all=true` it searches the archive too and skips the gate; when only archived memories match,
   the default search says how many and to pass `all=true`.
4. **Kinds**: rule, fact, decision, attempt, concept. Only rules carry a check.
5. **Time**: `expires_at` from `until`; past it a lesson is not live. `torsyn review --prune` retires them.
6. **Contradictions, judged by the agent**: after an add, up to 3 saved lessons about the same thing are
   shown; the agent retires the old one with `replaced_by`, or asks the user. Bench: 15/16 updates found,
   1/12 false notes (`torsyn bench related`).
7. **History**: `superseded_by` chains; `torsyn_show` returns older versions with dates and the quote.
8. **Forgetting without deleting**: facts untouched for `stale_days` (180) are flagged. Rules never go stale.
9. **Map**: `torsyn graph` writes one self-contained HTML page.

## Graph memory and the librarian
Full spec: `docs/superpowers/specs/2026-12-08-graph-memory-design.md`. Summary of what is built.

- **Nodes and links.** Every memory is a `Rule`. `attempt` carries an `outcome` (worked / failed / partial)
  and the evidence; `concept` is an area with path globs. Links `{rel, to}` live on the node they start
  from: `about`, `depends_on`, `caused_by`, `fixes`, `see_also`, `derived_from`, plus `superseded_by`. Rust
  validates every write: targets exist and are live, no self-links, concepts have a glob, attempts have an
  outcome, personal memories never link into a project.
- **Storage.** The librarian's nodes are one JSON file each in `.torsyn/memory/`; `Library::view` merges
  them with `library.json`. Counters and times that change often stay in `state.json`, so a committed
  file changes only when the memory does.
- **Episode.** `torsyn_digest` / `torsyn digest [--session ID] [--done --end N]` reads the transcript
  (Claude Code or Codex) from the last offset and returns at most `digest_chars` (12,000): user messages,
  one line per tool call, failure heads and tails, files edited, failed commands, up to 15 candidate
  memories, and every secret-flagged line replaced by `[secret line removed]`. `--done` advances the offset.
- **When it runs.** The Stop hook counts tool calls, edits and failures itself. It asks for
  `torsyn-librarian` only when `stop_hook_active` is false, `librarian` is on, and since the last digest
  there were at least `librarian_min_tools` (8) calls with an edit or a failure, or 30 calls of any kind.
  Unfinished sessions are listed at session start, at most 3. The librarian's checks are forced to warn.
- **Retrieval.** Hot set (`hot_max` 2,000, ranked by activation B = ln sum t^-0.5 plus log expected
  usefulness) -> BM25 -> significance gate (Gumbel fit of null-query scores per length, p < 0.01, in union
  with the lexical gate, recalibrated when the live count moves 10%) -> personalized PageRank by local push
  (teleport 0.15, epsilon 1e-4) -> Thompson-sampled usefulness (Beta posterior from the librarian's
  verdicts) -> budgeted submodular selection with a redundancy penalty. Exempt from archiving: enforced
  rules, personal lessons, importance >= 0.9, concepts.
- **Writes.** MinHash (64 values over word 3-shingles, 16 bands x 4 rows) finds duplicates (Jaccard >= 0.9,
  reported as "possible duplicate of X" after every `torsyn_record` and librarian write) and clusters (>= 0.5). A cluster of 5+ is merged by description length: accepted only when the merged
  text is shorter than the members, which become history linked by `derived_from`.
- **Context.** Small libraries get the flat index. Past `index_chars`, session start shows the area map
  (enforced and personal rules, one line per concept with counts, other lessons by importance). The newest
  three open conflicts are shown inside `index_chars`; a conflict closes when the librarian `resolve`s it or
  one of its memories is superseded, retired or archived. The librarian never supersedes or merges an
  enforced rule or a personal lesson. Before a tool call on a file inside a concept, or one a failed
  attempt's own triggers name, its failed attempts are shown once per session.
- **Research.** `crew/playbooks/research.md` and `crew/personas/researcher.md`: spike the riskiest unknown,
  record each try as an attempt, change approach after two failures of one idea.
- **Measured.** `torsyn bench scale` (results in `bench/scale/results.json`, table in the README): recall
  stays at 1.0 on fresh needles and in the archive, but recall of old memories by the default `torsyn_search`
  (and `torsyn recall`) falls to 0.21 at 10,000 and 0.02 at 100,000 items (it searches the 2,000 most active; `torsyn_search` with `all=true`
  reaches the rest), retrieval latency and write time grow roughly linearly with size,
  the first query on a library pays a one-time calibration, and common-word irrelevant queries are still
  injected on small libraries. The episode is at least 10x smaller than the transcript on the padded test
  input in `tests/digest.rs` only; no rate is claimed for real sessions. The librarian's token cost is an
  estimate, and the saving from avoided repeats is not measured.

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
Virtual fields: `command` (Bash, PowerShell, Codex shell), `content` (Write.content / Edit.new_string /
MultiEdit new strings), `old_content` (Edit.old_string), `file_path`, `any` (whole tool input as JSON).
Result per rule: `violate` | `comply` | `na`. Regexes run on fancy-regex, which matches Python `re` for the
patterns agents write (look-around and backreferences included); differences are listed in `src/checks.rs`.

## Decisions (made here, as the builder's calls)
- **Rust, one binary, shipped as a pip wheel** (maturin, `bindings = "bin"`): installs anywhere Python
  does, starts in milliseconds (hooks run on every tool call: ~25-35 ms each including process start,
  against ~240 ms for the Python 0.5), and needs no runtime. Release wheels for Linux, macOS and Windows
  are built by `.github/workflows/release.yml`; `cargo install` covers the rest.
- **State moved from SQLite to plain files** (`state.json`, `events.jsonl`). Usage history from 0.5 starts
  over; the library itself is unchanged and read as before.
- The UserPromptSubmit line runs on every message (~40 tokens): agents forget standing instructions in
  long sessions, and the routing measurements say a hint beats prose. `"crew": false` drops the sizing
  part; `"remind": false` drops the line.
- In-chat learning has no blind reviewer: the agent writing the rule would be grading itself. Mechanical
  validation (cases through the real checker) still gates every check. The headless `torsyn learn` of 0.5
  (a second model) is gone: no extra model.
- A guard "ask" in Claude Code shows the reason to the user and lets them approve; in headless runs (`-p`)
  Claude Code treats "ask" as deny, which is the safe side.
- Persona subagents in Claude Code get read and search tools plus Torsyn's (reviewers) or inherit all
  tools (QA, which runs the app); Codex agents inherit Codex's tools.
