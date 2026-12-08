# Graph memory, the librarian, and the research playbook

Status: draft for approval, 2026-12-08.

## Why

Agents forget what was tried, repeat approaches that already failed, and call unfamiliar problems "not
possible" without having tried. Torsyn's memory holds what the user teaches (rules, facts, decisions), but
only when the chat agent remembers to record it, and its session-start index is a flat list that drops
lessons once the library outgrows the budget.

The user wants three things:

1. **Graph memory**: lessons linked to each other and to areas of the code, so recall is richer.
2. **Cheaper, richer context**: the agent gets the right memory at the right moment, not everything at once.
3. **Engineer-researcher reasoning**: on unseen or novel problems the agent tries, measures, fails, fixes or
   switches approach, and never says "not possible" without evidence from a real attempt.

The user decided (2026-12-08) that depending on a model is fine and wanted: a model makes the workflow
dynamic instead of brittle. They chose approach A below: a librarian subagent.

## Goals

- A model (the librarian) turns each substantial session into memory: new lessons the main agent forgot to
  record, attempts (what was tried, the outcome, why), code concepts, and links between them.
- The librarian never reads raw transcripts: Torsyn condenses a session into a short episode first.
- Session-start context stays within a fixed budget however large the library grows, and failed attempts
  for an area reach the agent when it starts working in that area.
- A `research` playbook and a `researcher` persona that make "try, measure, switch approach" the default for
  novel problems, and record every attempt.
- Works in Claude Code and Codex, with no API key and no background service.
- **Scales without decay** (user requirement, 2026-12-08): retrieval quality holds and per-session cost
  stays bounded as memory grows from hundreds to 100,000 items, shown by published scaling curves.

## Non-goals

- A code-structure graph (functions, calls via tree-sitter). Code concepts come from the librarian instead.
- Embeddings, a vector store, a graph database. claude-mem's own eval found keyword search matched or beat
  its hybrid search; Torsyn keeps BM25 and adds link expansion.
- A background worker or headless `claude -p` (approach B), a direct API call (approach C).
- Storing raw tool input or output.

## Anti-goals (a failure even if it works)

- The librarian adds a blocking rule the user never stated.
- Any tool call gets slower. All model work happens once per task, at the end.
- Secrets end up in memory.
- A Stop-hook loop, or the user waiting on memory work after every small answer.
- Memory that argues with the repo: the PRECEDENCE sentence ("trust the repo") stays on every injection.

## Approaches considered

| | How | Trade-off |
|---|---|---|
| **A. Librarian subagent** (chosen) | The Stop hook asks the main agent to start a `torsyn-librarian` subagent on a condensed episode of the session. | Runs on the user's own model and plan, no key, no service, same in Claude Code and Codex. Adds one subagent run per substantial task. |
| B. Background worker | A hook starts headless `claude -p` on a cheap model (claude-mem's design). | Runs even if the agent ignores the hook, but bills separately, breaks when the CLI login expires, needs a worker; claude-mem's issue tracker shows this is where most failures come from. |
| C. Direct API | Torsyn calls a small model itself. | Cheapest per call, but needs an API key, which Torsyn keeps out of its main flow. |

## Design

### 1. Data model and storage

Storage (decided by the user): the librarian's memory is shared with the team in git, **one file per
memory** under `<repo>/.torsyn/memory/<id>.json`. New files never conflict in a merge, and teammates learn
from each other's failed approaches.

- Lessons the main agent records with `torsyn_record` stay in `library.json` as today; the librarian's
  attempts, concepts and lessons go to `.torsyn/memory/`. `Library::view` loads both as one set of `Rule`s,
  and links may cross between them inside a project.
- Fields that change often stay out of git, in the local `state.json`: `verified_at`, the session ids an
  item came from, and use counts (already local today). The committed file only changes when the memory
  itself changes.
- The personal library (`~/.torsyn/library.json`) keeps only personal lessons. Personal memories never link
  to a project's concepts (a path glob means nothing in another repo); validation rejects such links.
- A librarian lesson the main agent supersedes or retires is marked in its own file, as today's history.

Every memory is a `Rule`. Changes:

- `kind` gains `attempt` and `concept` (today: rule, fact, decision).
  - **attempt**: `requirement` says what was tried and for what goal; new field `outcome`
    (`worked` | `failed` | `partial`); `rationale` says why it worked or failed, with the evidence (the error,
    the measurement).
  - **concept**: an area of the code ("payments: Stripe webhooks, retried with idempotency keys").
    `requirement` is a one-line summary (240 chars max); `triggers.paths` are its globs. Concepts are what
    the session-start map groups by.
- New field `links`: `[{rel, to}]`, stored on the node it starts from. `rel` is one of
  `about` (to a concept), `depends_on`, `caused_by`, `fixes`, `see_also`. `superseded_by` stays as it is.
- `verified_at` (local state, not committed): the last time an agent confirmed the memory against the
  code. Staleness (today based on use) also resets on verification.
- The session an item came from is kept in local state; the committed `source` keeps the quote and date.
- Superseded and retired nodes stay (bi-temporal history, as today) and are filtered out of search and
  maps by default.

Rust validates every write: link targets exist and are live, `rel` is in the vocabulary, no self-links,
concepts need at least one path glob, attempts need an outcome.

### 2. The episode: `torsyn_digest`

New MCP tool (and `torsyn digest` CLI). Input: a session id. Torsyn reads the session transcript from where
the last digest stopped and returns a condensed episode within a budget (default 12,000 characters):

- user messages (each capped), the assistant's prose (capped, head and tail),
- one line per tool call (tool and its key argument: command, file path),
- for failed tool calls only: the first and last lines of the error, with an "elided N lines" marker,
- files edited, commands that failed, and tool-call counts,
- secrets dropped: any line the `shrink` secret detector flags is replaced by `[secret line removed]` (it
  detects, it cannot redact parts of a line).

It also returns up to 15 **candidates**: live memories found by BM25 over the episode text plus every
memory linked to a concept whose paths cover a touched file, each as `id (kind) one line`.

`torsyn_digest` with `done: true` advances the session's offset. If the librarian fails before that, the
same episode is offered again next time.

Claude Code transcripts are JSONL at the hook payload's `transcript_path`. Codex keeps its session
"rollout" JSONL under `~/.codex/sessions/`; the parser handles both formats.

### 3. When the librarian runs

- **Stop hook** (new event for both agents). Stop fires at the end of every turn, so the gate must keep
  small turns free. The hook reads the transcript from the last digest offset (Rust, no model) and counts
  tool calls, edits and failed commands itself; no new per-tool-call hooks, because Read and Grep pass
  through no hook today and Codex has no PostToolUse. It asks for a librarian run only when all of these
  hold:
  - `stop_hook_active` is false (no loops),
  - the `librarian` config is on (default on),
  - since the last digest: at least `librarian_min_tools` (8) tool calls **and** at least one edit or
    failed command; or at least 30 tool calls of any kind.

  A one-line fix or a question therefore never starts the librarian; its work accumulates until a turn
  passes the gate. It then returns `decision: block` with a one-line reason: start `torsyn-librarian` for
  session `<id>` (in the background where the agent supports it), then finish.
- **Catch-up at session start**: sessions that ended without a digest (closed window, crash, gate ignored)
  are listed in the session-start context with the same one-line request, at most 3 sessions.

### 4. The librarian (`crew/personas/librarian.md`)

A new persona, rendered as a subagent for Claude Code and Codex like the other eight. Tools:
`torsyn_digest`, `torsyn_search`, `torsyn_show`, plus Read and Grep to verify against the code. It does not
get `torsyn_record`: it writes only through `torsyn_digest` with `apply: [operations]` (Graphiti-style: the
model returns operations, Rust validates and writes). Operations: `create`, `same_as` (add the source to an
existing memory), `supersede`, `link`, `conflict`, then `done`. Writes that arrive through `apply` are
tagged as the librarian's and any check in them is forced to `warn`, so the warn-only rule is enforced in
Rust, not left to the prompt. (In Claude Code the persona's tool list makes `torsyn_record` unreachable; in
Codex, where tool lists may not restrict, a librarian write without `apply` is an ordinary write and the
main-agent rules apply.) Model: the session's own by default; `librarian_model` in config can name a cheaper one where the
agent supports it.

It works through the episode in this order:

1. **Lessons the user taught** that are not in memory yet (corrections, rules, preferences, facts).
2. **Attempts**: each approach tried, its outcome and the evidence. Skipped: routine steps that worked
   first time.
3. **Concepts**: an area the session learned how it works, when no concept covers it yet.
4. **Links** between the new nodes, the candidates and concepts.

For each new memory it answers one combined question against the candidates (from Graphiti): is it new, the
same as a candidate (then it only adds the source and `verified_at`), a replacement for one (`supersede`),
or a contradiction of one the repo cannot settle (then it records a `conflict` note that the next session
start shows the main agent, who asks the user).

Rules it must follow:
- Record only what the episode shows; one atomic memory per item; no narration of what the agent did.
- Never write a `block`-mode check. A checkable rule the user stated gets a check in `warn` mode with
  cases; making it block is for the main agent with the user.
- Skip anything already in memory unchanged.
- Finish with `torsyn_digest done: true` and a one-line count ("3 attempts, 1 lesson, 1 concept").

Rust adds a cheap duplicate check before every save (exact normalized text, then trigram similarity of at
least 0.9) and returns "possible duplicate of X" so the librarian can decide.

### 5. Context: the area map and just-in-time attempts

Where each kind shows up:

| Surface | rule / fact / decision | failed or partial attempt | worked attempt | concept |
|---|---|---|---|---|
| Flat session-start index | yes (as today) | no | no | no |
| Area map (counts) | counted | counted | no | one line each |
| Just-in-time recall before a tool call | by triggers (as today) | yes, via its concept | no | its line |
| `torsyn_search` | yes | yes | yes | yes |
| `torsyn_list` | yes | with `all=true` | with `all=true` | with `all=true` |
| Staleness | yes | no (history) | no (history) | yes |
| `torsyn graph` page | yes | own column | own column | own column |

So recording attempts and concepts never crowds the flat index.

- **Session start**: when the flat index fits the budget (`index_chars`, 4,000), nothing changes. When it
  does not, the index becomes a map:
  - enforced and personal rules in full lines first (they matter everywhere),
  - one line per concept: `payments (src/pay/**): 6 lessons, 2 failed attempts, 1 decision — torsyn_show c_…`,
  - remaining unlinked lessons by importance, until the budget is used,
  - open conflicts.
- **Before a tool call** (existing trigger recall): when the agent touches a file covered by a concept, the
  hook also shows that concept's line and its failed attempts ("tried X: failed because Y"), once per
  session per concept, within `tool_inject_k`.
- **`torsyn_show` on a concept** returns its neighbourhood: linked lessons, decisions and attempts, one line
  each. No new tool, so the tool list cost from the trim stays put.
- **`torsyn_search`**: BM25 as today, then one hop along links; neighbours join with a lower score (rank
  fusion), superseded nodes filtered out.

### 5b. Scaling core: quality and cost that do not degrade with size

Graph and vector memories get worse and dearer as they grow: more distractors, more near-duplicates,
wider graph fan-out, more to compare on every write (EndlessMemory, NeurIPS 2026; scale-conditioned
evaluation, arXiv 2605.07313). Each failure gets its own mechanism, with a bound:

| As memory grows | Mechanism | Bound |
|---|---|---|
| Write-time duplicate checks cost more | MinHash signatures with LSH banding over word 3-shingles; candidates only from matching bands, then exact Jaccard | Expected constant work per write |
| History piles up | **Consolidation by description length (MDL):** the librarian proposes merging a cluster (found by LSH and shared links) into one general memory plus its listed exceptions; Rust accepts when the merged text is shorter than the sum of the members; members become history linked by `derived_from` | Live memory grows with distinct knowledge, not with sessions |
| Stale items crowd out useful ones | **Activation** (ACT-R base level, Anderson & Schooler 1991): `B = ln Σ (t_j)^-d`, d = 0.5, over the times an item was shown or confirmed; plus **usefulness**, a Beta(α, β) posterior updated by the librarian's verdict for each memory shown in a session (helped / ignored / wrong). A capacity `hot_max` (default 2,000) keeps the highest `B + ln E[useful]`; the rest moves to the archive, reached only by explicit search. Enforced rules, personal lessons and importance ≥ 0.9 are never archived | Search and session work scale with `hot_max`, not total size |
| Graph expansion fans out | **Personalized PageRank by local push** (Andersen, Chung & Lang 2006) seeded with the BM25 hits, teleport 0.15, residual threshold ε = 1e-4, degree-normalized | Work ≤ 1/(0.15·ε) pushes, independent of graph size; hubs cannot dominate |
| More items, more false hits | **Size-aware significance gate:** for the current library, the top scores of null queries (the library's own items used as pseudo-queries against everything else) are fitted to a Gumbel distribution; a hit is injected only when its p-value is below 0.01, recalibrated when the library changes by 10% | The false-hit rate stays fixed as size grows; nothing relevant means nothing injected |
| Near-duplicates fill the slots | **Budgeted submodular selection:** coverage of the query's terms and linked concepts with a redundancy penalty, cost-benefit greedy under the token budget, compared with the best single item | At least ½(1 − 1/e) ≈ 0.32 of the best set's value with unequal costs (Khuller, Moss & Naor 1999), (1 − 1/e) ≈ 0.63 when items cost the same; never over budget |
| Some memories are noise | The Beta posterior ranks them down; **Thompson sampling** occasionally shows an uncertain new memory so a good one can prove itself | Quality rises with use |

Where it runs: the gate, push and selection run in every retrieval (session-start map, just-in-time
recall, `torsyn_search`), in Rust, no model call. LSH runs on every write. Activation and usefulness are
updated from `events.jsonl` (which memories were shown) and the librarian's verdicts in `apply`
(operation `verdict`). Consolidation runs inside a librarian run when LSH reports a cluster of 5 or more
live items in one concept. Per-memory counters (shown times, α, β) live in local state, like use counts
today. Archive status is computed from them on each machine, not committed: it depends on local use, so
committing it would churn files and differ between teammates.

### 6. Research reasoning

- **`crew/playbooks/research.md`**. When: an unfamiliar problem, a novel approach, "is this possible?", no
  known solution, or after two failed fixes in `debug`. Steps:
  1. State the goal and a test that would show it works.
  2. Look first: `torsyn_search` for attempts in this area; how the dependency, platform or prior work
     solves it (docs, source, the web where allowed).
  3. List the unknowns; spike the riskiest one first, in a throwaway place.
  4. Each try is a hypothesis with the smallest test; record it as an attempt with its outcome and evidence.
  5. On failure, read the real failure and classify it: the try had a bug, an assumption was wrong, or a
     real limit. Fix and retry once; after two failures of one idea, change approach (another layer,
     algorithm, tool, or a relaxed constraint), or ask the researcher persona for alternatives.
  6. "Not possible" is only ever said as: not possible this way, because of this evidence from a probe;
     here are the approaches tried and rejected, and the closest one that works.
  7. Converge: pick, then hand over to `build` with tests.
- **`crew/personas/researcher.md`**: given the goal, constraints and what failed, proposes 3–5 genuinely
  different approaches, including unconventional ones, each with the cheapest experiment that would kill
  it. It reads and searches; it does not edit.
- The sizing card and `CREW_REMINDER` gain one sentence: try before calling anything impossible (research
  playbook). `debug`'s "When stuck" points to `research`.

### 7. Cost and savings (to be measured, not claimed)

- A librarian run: about 3k tokens of episode, 1.5k of candidates, 3k of instructions and tools, 1–2k of
  output. Roughly $0.03 per substantial task on Sonnet 5.5; less on a cheaper `librarian_model`.
- The episode is expected to be 10–20x smaller than the raw transcript; the build measures it on real
  sessions.
- Session-start context stays at most `index_chars` whatever the library size.
- **Scaling benchmark** (extends `bench.rs`): libraries of 100, 1k, 10k and 100k items (real lessons plus
  generated distractors from the same code areas) with planted needles and known-irrelevant queries.
  Reported at each size: recall@k, precision of what was injected, false-injection rate on irrelevant
  queries, tokens injected, latency, write cost. The README publishes these curves, not a multiplier.
- The main saving is avoided repeats of failed approaches. It is measured with the A/B harness (same task,
  with and without memory of a failed attempt) once the CLI login is back; the README states only measured
  numbers.

### 8. Config

`librarian` (default true), `librarian_min_tools` (8), `librarian_model` (unset = the session's), `digest_chars`
(12,000). All in the existing `config.json`.

### 9. Testing

- Transcript parsing for Claude Code and Codex from fixture files; redaction; budget and elision.
- Stop gate: loop guard, thresholds, catch-up list.
- Validation: links, kinds, outcome, warn-only checks from the librarian.
- Search with link expansion; session-start map snapshot at several library sizes.
- Persona rendering: 10 agents for each agent tool.
- Scaling core: LSH recall of near-duplicates against brute force; push results against exact PageRank on
  small graphs; Gumbel gate false-hit rate within tolerance on synthetic nulls; greedy selection never over
  budget; activation and archive never touching exempt items; MDL merge rejected when not shorter.
- Doctor reports the Stop hook.

## Decided by the user

- Model-driven memory is welcome (2026-12-08).
- Approach A, the librarian subagent.
- The librarian's memory is shared in git, one file per memory under `.torsyn/memory/`.
- Quality and cost must not degrade with size: the scaling core (section 5b) and published curves.

## My calls (correct any of these)

- Hand-recorded lessons stay in `library.json`; only the librarian writes per-memory files.
- Often-changing fields (`verified_at`, session ids, use counts) stay local, out of git.
- The librarian's checks are warn-only, enforced in Rust through `torsyn_digest apply`.
- The Stop gate counts from the transcript, not from new per-tool-call hooks, and needs real work (8+
  tool calls with an edit or failure, or 30+ calls).
- Attempts and concepts stay out of the flat index (see the table in section 5).
- Codex parity, at the cost of a second transcript parser.
- Relation vocabulary of five plus `superseded_by` and `derived_from` (for merges), and no `valid_at`:
  git already dates the code.
- Scaling constants: d = 0.5, `hot_max` 2,000, teleport 0.15, ε = 1e-4, gate p < 0.01, consolidation at
  clusters of 5+. The benchmark may tune them; the published curves use the shipped values.
- No embeddings in the scaling core either; the benchmark decides whether they are ever worth adding.

## Left to the builder

- The exact episode text format and per-part caps.
- Duplicate thresholds beyond the stated ones.
- Where in `memory.rs` link expansion sits, and the rank-fusion constant.
- Wording of the playbook, personas and reminders (paraphrased, short, in Torsyn's voice).

## To verify while building

- The Stop hook's exact input and output fields in Claude Code and Codex (`transcript_path`,
  `stop_hook_active`, `decision`/`reason`), and how Claude Code labels a blocking Stop reason in its UI.
- Whether a background subagent started just before stopping keeps running in each agent.
- Where Codex writes session rollouts and whether its hook payload names the file.

## References

- Graphiti (Apache-2.0): bi-temporal facts, combined duplicate/contradiction question, BM25 plus graph hops.
- claude-mem (Apache-2.0): budgeted startup index, index first and details on demand, skip rules for the
  summarizer; and what to avoid: per-tool-call model calls, raw tool I/O storage, a background worker.
- Ideas only; no code or prompt text copied.
