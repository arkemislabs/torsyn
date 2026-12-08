# Graph Memory, Librarian, Scaling Core and Research Playbook Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Torsyn learns from every substantial session through a librarian subagent, stores lessons, attempts and concepts as a linked memory shared in git, and retrieves it with bounded cost and a fixed false-hit rate at any size; plus a research playbook that makes agents try before saying "impossible".

**Architecture:** Memories stay `Rule`s; librarian-written ones live one file each under `.torsyn/memory/`, loaded with `library.json` into one view. A Stop hook condenses the session transcript into an episode (`torsyn_digest`) and asks the agent to run `torsyn-librarian`, which writes only through validated operations. Retrieval runs BM25 on a hot set chosen by activation and usefulness, then a size-aware significance gate, local-push Personalized PageRank over links, and budgeted submodular selection, all in Rust with no model call.

**Tech Stack:** Rust 2021 (workspace `torsyn`, `crates/shrink`), serde_json (preserve_order), chrono. No new crates: hashing, RNG, Beta sampling and statistics are written in-house.

**Spec:** `docs/superpowers/specs/2026-12-08-graph-memory-design.md`

## Global Constraints

- No API key, no background service, no embeddings, no graph database, no new crate dependencies.
- Hooks fail open: any error is logged to `errors.log`, the hook prints nothing and exits 0 (existing `hooks::run` behaviour).
- No tool call gets slower: model work happens only in librarian runs; per-call hooks keep their current matchers.
- The librarian never writes a `block` check: checks from `apply` are forced to `mode: "warn"`.
- Secrets never reach memory: every episode line that `torsyn_shrink::secret::looks_secret` flags becomes `[secret line removed]`.
- Every memory injection keeps `hooks::PRECEDENCE`.
- Committed node files change only when the memory itself changes; `verified_at`, session ids, shown times, usefulness counts, digest offsets and archive status live in local `state.json`.
- Constants: activation decay d = 0.5; `hot_max` 2,000; teleport α = 0.15; push threshold ε = 1e-4; gate p < 0.01, recalibrated when the live count changes by 10%; LSH 16 bands × 4 rows over 64 MinHash values of word 3-shingles; duplicate Jaccard ≥ 0.9; cluster Jaccard ≥ 0.5; consolidation at clusters of 5+; `librarian_min_tools` 8; any-call threshold 30; `digest_chars` 12,000; candidates 15; catch-up at most 3 sessions.
- Exempt from archive: enforced rules, personal lessons, importance ≥ 0.9, concepts.
- Relations: `about`, `depends_on`, `caused_by`, `fixes`, `see_also`, `derived_from`; plus existing `superseded_by`.
- Kinds: `rule`, `fact`, `decision`, `attempt`, `concept`; outcomes `worked`, `failed`, `partial`.
- Text in playbooks, personas and README is paraphrased in Torsyn's voice; nothing copied from Graphiti or claude-mem.
- Commits: author `arkemislabs <340512960+arkemislabs@users.noreply.github.com>`, message ends with `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`. Never stage `reports/`, `research_notes/` or `based-india-pitch.md`.
- Every task ends with `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings` and `cargo test --workspace` green (set `CARGO_TARGET_DIR` to a scratch folder).

## Review Focus

1. **A huge or still-growing transcript** (hundreds of MB, last line half-written): digest and the Stop gate read only from the stored offset, cap the bytes read per call, and stop at the last complete line. Test in Task 11.
2. **A transcript that shrank or was replaced** (compaction, rotation; offset beyond file length): treat as a new file from offset 0, never panic. Test in Task 11.
3. **A broken node file** (invalid JSON, git conflict markers in `.torsyn/memory/x.json`): skipped with a line in `errors.log`; everything else loads and hooks still answer. Test in Task 3.
4. **Teammates' librarians create the same memory on two branches**: after the merge both files load; the next digest lists them as a possible duplicate pair. Test in Task 12.
5. **A tiny library** (fewer than 20 live items, no links): gate falls back to today's lexical gate, PPR returns the seeds, session start shows today's flat index. Test in Task 10.

---

### Task 1: Research playbook, researcher persona, reminders

Independent of every other task.

**Files:**
- Create: `crew/playbooks/research.md`, `crew/personas/researcher.md`
- Modify: `src/crew.rs:17-50` (add `("research", …)` after `debug`, `("researcher", …)` after `qa`), `crew/playbooks/debug.md` ("When stuck" points to `research`), `src/hooks.rs:524` (`CREW_REMINDER`), the sizing card source that `crew::card` renders
- Test: `tests/crew.rs`

**Interfaces:**
- Produces: playbook name `research`, persona name `researcher` (agent file `torsyn-researcher`).

- [ ] **Step 1: Write the failing tests**

```rust
#[test]
fn research_playbook_and_researcher_persona_ship() {
    let pb = torsyn::crew::text("research", None).unwrap();
    assert!(pb.contains("attempt") && pb.contains("not possible this way"));
    let names: Vec<_> = torsyn::crew::installable_personas().into_iter().map(|d| d.name).collect();
    assert!(names.contains(&"researcher".to_string()));
    assert!(torsyn::hooks::CREW_REMINDER.contains("research"));
    assert!(torsyn::crew::text("debug", None).unwrap().contains("research"));
}
```
Update the existing persona-count assertions in `tests/crew.rs` and `tests/setup.rs` from 8 to 9.

- [ ] **Step 2: Run** `cargo test --test crew research_playbook` — expect FAIL (no playbook).
- [ ] **Step 3: Write the files.** `research.md` frontmatter: `name: research`, `title: Try, measure, switch approach`, `when:` unfamiliar problem, novel approach, "is this possible?", no known solution, or two failed fixes in debug; `personas: researcher`. Body: the seven steps of spec section 6, each a short bullet list, plus `## Memory` (record every try as `kind: attempt` with `outcome` and the evidence in `rationale`) and `## Don't`. `researcher.md`: `tools: Read, Grep, Glob, WebSearch, WebFetch, mcp__torsyn__torsyn_search, mcp__torsyn__torsyn_show`, `reports: options`; body per spec section 6 (3–5 genuinely different approaches, each with the cheapest experiment that would kill it; reads, never edits). `CREW_REMINDER` gains one sentence: try before calling anything impossible (research playbook). Keep each file under 2.5k characters.
- [ ] **Step 4: Run** `cargo test --workspace` — expect PASS.
- [ ] **Step 5: Commit** `feat(crew): research playbook and researcher persona`.

### Task 2: Kinds, outcome and links on `Rule`

**Files:**
- Modify: `src/library.rs` (`KINDS`, `Rule`, `RULE_FIELDS`, `to_value`, `from_value`), `src/record.rs:109` (`normalize` accepts the new kinds and fields)
- Test: `tests/core.rs`

**Interfaces:**
- Produces:
  - `pub const KINDS: [&str; 5] = ["rule", "fact", "decision", "attempt", "concept"];`
  - `pub const OUTCOMES: [&str; 3] = ["worked", "failed", "partial"];`
  - `pub const RELATIONS: [&str; 6] = ["about", "depends_on", "caused_by", "fixes", "see_also", "derived_from"];`
  - `#[derive(Clone, Debug, PartialEq)] pub struct Link { pub rel: String, pub to: String }`
  - new `Rule` fields `pub outcome: Option<String>`, `pub links: Vec<Link>`, `pub home: Option<PathBuf>` (not serialized; `Some(file)` for node files, set by Task 3)
  - `pub fn validate_memory(view: &Library, rule: &Rule) -> std::result::Result<(), String>`

- [ ] **Step 1: Write the failing tests**

```rust
#[test] fn attempt_needs_outcome() { /* Rule kind "attempt", outcome None -> validate_memory Err containing "outcome" */ }
#[test] fn concept_needs_a_path() { /* kind "concept", triggers.paths empty -> Err containing "path" */ }
#[test] fn link_rules() {
    // to unknown id -> Err "unknown"; rel "likes" -> Err "relation"; self-link -> Err "itself";
    // link to a superseded rule -> Err "not live";
    // personal rule (scope "personal") with an `about` link to a project concept -> Err "personal"
}
#[test] fn links_and_outcome_round_trip() { /* to_value/from_value keeps links in order and outcome; absent fields are omitted from JSON */ }
```

- [ ] **Step 2: Run** `cargo test --test core` — expect FAIL.
- [ ] **Step 3: Implement.** Serialize `links` as `[{"rel","to"}]` and `outcome` only when present, so existing `library.json` files round-trip byte-identical (assert this with an existing fixture). `normalize` maps the proposal fields `outcome` and `links` through unchanged and rejects an unknown kind with the list of valid ones.
- [ ] **Step 4: Run** `cargo test --workspace` — PASS.
- [ ] **Step 5: Commit** `feat(library): attempt and concept kinds, outcomes and links`.

### Task 3: One file per librarian memory

**Files:**
- Modify: `src/library.rs` (`Library::load`, `Library::save`, `Library::view`, `Library::owner`)
- Test: `tests/core.rs`

**Interfaces:**
- Consumes: `Rule.home` (Task 2).
- Produces: `pub const MEMORY_DIR: &str = "memory";` (under `.torsyn/`); `pub fn node_path(root: &Path, id: &str) -> PathBuf`; node ids from `new_id("m")`. `Library::load(root)` returns `library.json` rules then node files sorted by id, each node with `home = Some(path)`; `Library::save()` writes rules with `home == None` to `library.json` and each node to its own file **only when its serialized text differs from the file**. Existing `supersede`, `retire`, `revise`, `owner` work unchanged on nodes.

- [ ] **Step 1: Write the failing tests**

```rust
#[test] fn nodes_load_with_library() { /* library.json with r_1 + memory/m_1.json -> view has both, m_1.home is Some */ }
#[test] fn save_routes_rules_home_and_leaves_unchanged_nodes_alone() {
    // revise m_1 -> only memory/m_1.json mtime/text changes; library.json text unchanged; m_2.json untouched
}
#[test] fn broken_node_file_is_skipped_and_logged() {
    // memory/m_bad.json = "<<<<<<< HEAD\n{" -> load Ok, m_bad absent, errors.log line names the file
}
```

- [ ] **Step 2: Run** — FAIL.
- [ ] **Step 3: Implement** with `atomic_write` for node files; log skips through the same `errors.log` writer the hooks use.
- [ ] **Step 4: Run** `cargo test --workspace` — PASS.
- [ ] **Step 5: Commit** `feat(library): librarian memories stored one file each`.

### Task 4: Local state for the new signals

**Files:**
- Modify: `src/state.rs`
- Test: unit tests in `src/state.rs`

**Interfaces:**
- Produces new `State` fields (all serialized under their own keys, absent keys load as empty, unknown keys preserved is not required):
  - `verified: BTreeMap<String, String>` (id -> ISO time)
  - `origin: BTreeMap<String, String>` (id -> session id)
  - `shown: BTreeMap<String, Vec<String>>` (id -> ISO times, newest last, capped at 50)
  - `useful: BTreeMap<String, (f64, f64)>` (id -> Beta α, β; default (1.0, 1.0))
  - `digests: BTreeMap<String, Digest>` where `pub struct Digest { pub transcript: String, pub offset: u64, pub agent: String /* "claude" | "codex" */, pub tools: u32, pub edits: u32, pub failures: u32, pub updated: String }`
  - `conflicts: Vec<Conflict>` where `pub struct Conflict { pub ids: Vec<String>, pub note: String, pub at: String }`
  - `gate: Option<GateCal>` where `pub struct GateCal { pub mu: f64, pub beta: f64, pub live: usize, pub at: String }`
  - `impl State { pub fn mark_shown(&mut self, id: &str, at: &str); pub fn verdict(&mut self, id: &str, v: Verdict); }` with `pub enum Verdict { Helped, Ignored, Wrong }`: Helped α += 1; Wrong β += 1; Ignored β += 0.25.

- [ ] **Step 1: Tests:** `state_round_trips_new_fields`, `old_state_file_loads` (a v1 file with only usage/seen), `shown_is_capped_at_50`, `verdict_updates_beta`.
- [ ] **Step 2–4:** fail, implement, pass.
- [ ] **Step 5: Commit** `feat(state): local signals for usefulness, digests and calibration`.

### Task 5: MinHash and LSH; duplicate check on write

**Files:**
- Create: `src/scale/mod.rs`, `src/scale/lsh.rs`
- Modify: `src/lib.rs` (`pub mod scale;`), `src/record.rs` (`related_note` adds "possible duplicate of <id>")
- Test: unit tests in `src/scale/lsh.rs`, `tests/core.rs`

**Interfaces:**
- Produces:
  - `pub fn shingles(text: &str) -> HashSet<u64>` (3-word shingles over `memory::tokenize`, FNV-1a 64-bit hashed)
  - `pub fn signature(sh: &HashSet<u64>) -> [u32; 64]` (64 seeded hash functions, min over shingles; empty set -> all `u32::MAX`)
  - `pub fn jaccard(a: &HashSet<u64>, b: &HashSet<u64>) -> f64`
  - `pub struct Lsh { /* 16 bands × 4 rows */ }`, `impl Lsh { pub fn new() -> Lsh; pub fn insert(&mut self, id: &str, sig: &[u32; 64]); pub fn candidates(&self, sig: &[u32; 64]) -> Vec<String>; }`
  - `pub fn near_duplicates(view: &Library, text: &str, min_jaccard: f64) -> Vec<(String, f64)>` (live items only, exact Jaccard on candidates)

- [ ] **Step 1: Tests:**
  - `lsh_finds_what_brute_force_finds`: 500 generated texts with 50 planted near-copies (one word changed); every pair with exact Jaccard ≥ 0.9 is among `candidates` (recall 1.0), and candidates per query average below 20.
  - `record_reports_possible_duplicate`: recording a lesson that differs by one word from a live one returns text containing `possible duplicate of r_`.
- [ ] **Step 2–4:** fail, implement, pass.
- [ ] **Step 5: Commit** `feat(scale): MinHash LSH duplicate detection`.

### Task 6: Activation, usefulness, Thompson sampling, hot set

**Files:**
- Create: `src/scale/activation.rs`, `src/scale/rng.rs`
- Test: unit tests in those files

**Interfaces:**
- Produces:
  - `pub struct XorShift(u64)` with `new(seed: u64)`, `next_f64(&mut self) -> f64` in (0,1)
  - `pub fn sample_beta(a: f64, b: f64, rng: &mut XorShift) -> f64` (two Gamma draws, Marsaglia–Tsang; shape < 1 boosted by U^(1/a))
  - `pub fn base_level(ages_days: &[f64], d: f64) -> f64` = `ln Σ max(t, 1/24)^-d`; empty -> `f64::NEG_INFINITY`
  - `pub fn keep_score(b: f64, alpha: f64, beta: f64) -> f64` = `b + ln(alpha / (alpha + beta))`
  - `pub fn hot_set(view: &Library, st: &State, now: Time, hot_max: usize) -> HashSet<String>`: live items; presentations are `shown` times plus `created_at`; exempt items always in; the rest by `keep_score` descending until `hot_max`.

- [ ] **Step 1: Tests:**
  - `beta_sampler_mean_and_variance`: 20,000 draws of Beta(2,5) and Beta(0.5,0.5) match mean and variance within 2%.
  - `power_law_recency_and_frequency`: an item shown 10 times last week outranks one shown once last week, which outranks one shown once a year ago.
  - `hot_set_caps_and_keeps_exempt`: 3,000 items with `hot_max` 2,000 -> exactly 2,000 non-exempt plus all exempt; an enforced rule with no use stays in.
- [ ] **Step 2–4:** fail, implement, pass.
- [ ] **Step 5: Commit** `feat(scale): activation, usefulness and the hot set`.

### Task 7: Personalized PageRank by local push

**Files:**
- Create: `src/scale/ppr.rs`
- Test: unit tests in `src/scale/ppr.rs`

**Interfaces:**
- Produces:
  - `pub struct Graph { pub ids: Vec<String>, pub adj: Vec<Vec<usize>> }` and `pub fn graph(view: &Library, hot: &HashSet<String>) -> Graph`: undirected edges from `links` between live hot items (not `superseded_by`), plus an `about` edge between a memory and a concept whose `triggers.paths` cover any of the memory's `triggers.paths`.
  - `pub fn local_push(g: &Graph, seeds: &[(usize, f64)], alpha: f64, eps: f64) -> Vec<(usize, f64)>`: lazy-walk push of Andersen–Chung–Lang; seeds normalized to sum 1; push u while `r[u] >= eps * max(deg(u),1)`; a node of degree 0 moves all its residual to `p`; returns non-zero `p` sorted descending.

- [ ] **Step 1: Tests:**
  - `push_matches_power_iteration`: random graph of 200 nodes, 3 seeds; every `p` within `eps * deg` of 2,000-step power iteration of the same lazy walk.
  - `push_work_is_independent_of_graph_size`: count pushes for the same seed neighbourhood embedded in graphs of 1k and 100k nodes; counts equal and ≤ `1/(alpha*eps)`.
  - `isolated_seed_returns_itself`.
- [ ] **Step 2–4:** fail, implement, pass.
- [ ] **Step 5: Commit** `feat(scale): local-push personalized PageRank`.

### Task 8: Size-aware significance gate

**Files:**
- Create: `src/scale/gate.rs`
- Test: unit tests in `src/scale/gate.rs`

**Interfaces:**
- Consumes: `memory::Index::search`, `State.gate`.
- Produces:
  - `pub fn statistic(top_score: f64, query_tokens: &[String], idx: &Index) -> f64` = top BM25 score divided by the query's maximum attainable score `Σ idf(t) · (k1 + 1)` over distinct query tokens (in [0,1]).
  - `pub struct Gumbel { pub mu: f64, pub beta: f64 }`, `pub fn fit(samples: &[f64]) -> Option<Gumbel>` (method of moments: `beta = s·√6/π`, `mu = mean − 0.5772·beta`; `None` below 20 samples or zero variance), `impl Gumbel { pub fn p_value(&self, x: f64) -> f64 }` = `1 − exp(−exp(−(x − mu)/beta))`.
  - `pub fn calibrate(idx: &Index, hot_ids: &[usize], rng: &mut XorShift) -> Option<Gumbel>`: up to 200 hot items as pseudo-queries (their requirement text), each scored against the hot set without itself; samples are their statistics.
  - `pub const GATE_P: f64 = 0.01;`

- [ ] **Step 1: Tests:**
  - `gumbel_fit_recovers_parameters`: samples drawn from Gumbel(0.3, 0.05) -> fitted within 5%.
  - `false_hit_rate_constant_across_sizes`: synthetic libraries of 1k and 10k distractors, 200 irrelevant queries each; fraction passing the gate is ≤ 2% at both sizes, while a fixed raw-score threshold lets through at least twice as many at 10k as at 1k.
- [ ] **Step 2–4:** fail, implement, pass.
- [ ] **Step 5: Commit** `feat(scale): size-aware significance gate`.

### Task 9: Budgeted submodular selection

**Files:**
- Create: `src/scale/select.rs`
- Test: unit tests in `src/scale/select.rs`

**Interfaces:**
- Produces:
  - `pub struct Cand { pub idx: usize, pub cost: usize /* chars of its line */, pub weight: f64 /* relevance after PPR and Thompson */, pub covers: Vec<u32> /* query-token ids it matches, plus concept ids it links */, pub shingles: HashSet<u64> }`
  - `pub fn select(cands: &[Cand], budget: usize, lambda: f64) -> Vec<usize>`: objective `F(S) = Σ_f max_{s∈S, f∈covers(s)} weight(s) − lambda · Σ_{s≠t∈S} [jaccard(s,t) ≥ 0.5]·min(weight)`; cost-benefit greedy (gain/cost) while within budget, then return the better of that set and the best single affordable item. `lambda` default 0.5.

- [ ] **Step 1: Tests:**
  - `never_over_budget` (property over 500 random instances).
  - `near_duplicates_do_not_both_get_in`: two copies of the best item plus a distinct second-best -> picks one copy and the distinct item.
  - `within_bound_of_optimum`: 200 random instances of 12 items solved by brute force; greedy value ≥ 0.316 × optimum in all, and ≥ 0.63 × optimum when all costs are equal.
- [ ] **Step 2–4:** fail, implement, pass.
- [ ] **Step 5: Commit** `feat(scale): budgeted submodular selection`.

### Task 10: One retrieval pipeline

**Files:**
- Modify: `src/memory.rs` (new `retrieve`; `recall`, `search`, `recall_for_tool` and `index_lines` callers switch to it), `src/mcp.rs` (`tool_search` output adds "N weaker matches hidden; pass all=true")
- Test: `tests/memory_time.rs`, `tests/mcp.rs`

**Interfaces:**
- Consumes: Tasks 4–9.
- Produces:
  - `pub struct RetrieveOpts { pub budget_chars: usize, pub include_archive: bool, pub gate: bool, pub session_id: Option<String>, pub seed: Option<u64> }`
  - `impl Memory { pub fn retrieve(&mut self, lib: &Library, query: &str, opts: &RetrieveOpts) -> Retrieved }` with `pub struct Retrieved { pub hits: Vec<Hit>, pub hidden: usize }`.
  - Order: hot set (Task 6; skipped when `include_archive`) → BM25 → gate (Task 8; when `opts.gate` and a calibration exists for a live count within 10%, else today's `lexical` gate; recalibrate and store when stale) → PPR from passing hits weighted by relevance (Task 7) → weight × Thompson sample of usefulness (Task 6; `seed` makes it deterministic in tests) → `select` (Task 9). Each returned hit is `mark_shown` in state.
  - `torsyn_search` uses `gate: true`, budget 4,000, and `all=true` switches to `include_archive: true, gate: false`.

- [ ] **Step 1: Tests:**
  - `tiny_library_behaves_as_before` (Review Focus 5): 10 lessons, no links -> same ids, same order as the v1.0 `recall_simple` for the existing recall fixtures.
  - `linked_neighbour_is_found`: a fact linked `caused_by` to the BM25 hit, sharing no words with the query, is returned.
  - `irrelevant_query_returns_nothing` at 2,000 items.
  - `search_reports_hidden_count` in `tests/mcp.rs`.
- [ ] **Step 2–4:** fail, implement, pass; all existing recall and bench tests stay green.
- [ ] **Step 5: Commit** `feat(memory): bounded retrieval pipeline`.

### Task 11: Transcript reading for Claude Code and Codex

**Files:**
- Create: `src/transcript.rs`, `tests/fixtures/transcripts/claude.jsonl`, `tests/fixtures/transcripts/codex.jsonl`
- Test: `tests/transcript.rs`

**Interfaces:**
- Produces:
  - `pub enum Item { User(String), Assistant(String), Call { tool: String, arg: String }, Failed { tool: String, text: String }, Edit { path: String } }`
  - `pub struct Read { pub items: Vec<Item>, pub end: u64, pub reset: bool }`
  - `pub fn read_from(path: &Path, offset: u64, max_bytes: u64, agent: &str) -> Result<Read>`: reads at most `max_bytes` (default 8 MiB) from `offset`, stops at the last complete line, `reset = true` and starts from 0 when the file is shorter than `offset`.
  - `pub fn codex_rollout(session_id: &str) -> Option<PathBuf>`: newest file under `$CODEX_HOME/sessions/**` (default `~/.codex/sessions`) whose name contains the session id.
- Fixtures: build the Claude fixture from a real transcript under `~/.claude/projects/` (cut to ~40 lines, every string replaced with neutral text); build the Codex fixture from a real rollout if one exists on the machine, else from the rollout format in the Codex source; note the source in a comment line of the test.

- [ ] **Step 1: Tests:** `claude_items_parse` (user text, assistant text, Bash call with its command, failed tool result, Edit path), `codex_items_parse`, `half_written_last_line_is_left_for_later` (Review Focus 1), `offset_past_end_resets` (Review Focus 2), `max_bytes_is_respected` (a 50 MB generated file is read in ≤ 8 MiB chunks).
- [ ] **Step 2–4:** fail, implement, pass.
- [ ] **Step 5: Commit** `feat: read Claude Code and Codex transcripts incrementally`.

### Task 12: The episode and its candidates (`torsyn digest`)

**Files:**
- Create: `src/digest.rs`
- Modify: `src/cli.rs`, `src/cli_help.rs` (`torsyn digest [--session ID]`)
- Test: `tests/digest.rs`

**Interfaces:**
- Consumes: Tasks 3, 4, 5, 10, 11.
- Produces:
  - `pub struct Episode { pub session: String, pub text: String, pub candidates: Vec<String> /* "id (kind) line" */, pub duplicates: Vec<(String, String)>, pub clusters: Vec<Vec<String>>, pub end: u64 }`
  - `pub fn episode(root: &Path, session: Option<&str>, chars: usize) -> Result<Option<Episode>>`: session `None` picks the oldest pending digest of this project; text layout: user messages (each ≤ 800 chars), assistant prose (head 300 + tail 300 per message), one line per call `tool: arg` (arg ≤ 160 chars), failed results as first 10 and last 10 lines with `[… N lines elided]`, then `Files edited:` and `Failed commands:`; secret lines replaced; whole text cut to `chars` keeping the last part when over. Candidates: up to 15 from `retrieve` over the text (gate off, include archive off) plus memories linked `about` a concept covering an edited file. `duplicates`: live pairs with Jaccard ≥ 0.9 among candidates and edited-file memories. `clusters`: from Task 14 (empty until then).
  - `pub fn finish(root: &Path, session: &str, end: u64) -> Result<()>` stores the offset.

- [ ] **Step 1: Tests:** `episode_is_within_budget_and_redacted` (fixture with an `AKIA…` key line -> `[secret line removed]`, length ≤ 12,000), `episode_is_at_least_10x_smaller` on the Claude fixture padded with large tool outputs, `merged_branch_duplicates_are_listed` (Review Focus 4: two node files with the same text), `finish_advances_and_next_episode_is_empty`.
- [ ] **Step 2–4:** fail, implement, pass.
- [ ] **Step 5: Commit** `feat: condensed session episodes for the librarian`.

### Task 13: Librarian operations and the `torsyn_digest` tool

**Files:**
- Create: `src/librarian.rs`
- Modify: `src/record.rs` (`record_as`), `src/mcp.rs` (tool 8 `torsyn_digest`; INSTRUCTIONS unchanged), `tests/mcp.rs` (8 tool names)
- Test: `tests/librarian.rs`

**Interfaces:**
- Consumes: Tasks 2–4, 12.
- Produces:
  - `pub enum Origin { Agent, Librarian { session: String } }`; `pub fn record_as(start: Option<&Path>, proposal: &Value, dry_run: bool, origin: Origin) -> Result<Outcome>`; `record(..)` = `record_as(.., Origin::Agent)`. Librarian writes: new node file, every check forced to `mode: "warn"`, `origin` and `verified` set in state.
  - `pub fn apply(root: &Path, session: &str, ops: &[Value]) -> Result<String>`: ops `create {memory}`, `same_as {id}` (sets `verified`), `supersede {id, memory}`, `link {from, rel, to}`, `conflict {ids, note}`, `verdict {id, verdict: helped|ignored|wrong}`, `merge {ids, memory}` (Task 14). All ops validated first (`validate_memory`); any invalid op -> nothing written, error lists each problem with its index. Returns a one-line count.
  - MCP `torsyn_digest` schema: `{session?: string, apply?: array, done?: boolean, project_dir}`; no `apply` -> returns the episode; `done: true` -> `finish`. Description ≤ 200 chars.

- [ ] **Step 1: Tests:** `librarian_check_is_forced_to_warn` (op create with `mode: "block"` -> stored `warn`), `invalid_op_writes_nothing`, `same_as_sets_verified_not_file` (node file text unchanged), `verified_resets_staleness` (`Memory::last_touched` takes the latest of use and `verified`; attempts are never reported stale), `verdicts_update_usefulness`, `conflict_is_stored_locally`, `mcp_lists_eight_tools`.
- [ ] **Step 2–4:** fail, implement, pass.
- [ ] **Step 5: Commit** `feat: librarian operations through torsyn_digest`.

### Task 14: Consolidation by description length

**Files:**
- Create: `src/scale/consolidate.rs`
- Modify: `src/digest.rs` (fill `clusters`), `src/librarian.rs` (`merge` op)
- Test: unit tests, `tests/librarian.rs`

**Interfaces:**
- Produces:
  - `pub fn clusters(view: &Library, min_size: usize, min_jaccard: f64) -> Vec<Vec<String>>`: connected components of live non-exempt items that share an `about` concept and have pairwise LSH-confirmed Jaccard ≥ `min_jaccard` (0.5); components of `min_size` (5) or more.
  - `pub fn mdl_accept(merged: &Rule, members: &[&Rule]) -> bool`: chars of merged requirement + rationale < sum over members.
  - `merge {ids, memory}`: rejected unless `mdl_accept`; on accept creates the merged node with `derived_from` links to each member and supersedes every member by it.

- [ ] **Step 1: Tests:** `cluster_of_five_found`, `four_is_not_a_cluster`, `longer_merge_rejected`, `accepted_merge_supersedes_members_with_derived_from`.
- [ ] **Step 2–4:** fail, implement, pass.
- [ ] **Step 5: Commit** `feat(scale): consolidation by description length`.

### Task 15: Stop hook, catch-up and wiring

**Files:**
- Modify: `src/hooks.rs` (`EVENTS` adds `"stop"`, `handler`, new `stop`; `session_start` stores `transcript_path` and lists catch-up sessions and conflicts; `default_config` adds `librarian: true`, `librarian_min_tools: 8`, `digest_chars: 12000`, `hot_max: 2000`), `src/setup.rs` (`HOOK_EVENTS` adds `("Stop", "stop", None, None)` for both agents; doctor checks it), `src/install.rs` (`EVENTS`)
- Test: `tests/hooks.rs`, `tests/setup.rs`, `tests/install.rs`

**Interfaces:**
- Consumes: Tasks 4, 11.
- Produces: `pub fn stop(payload: &Value, root: Option<&Path>) -> Result<Option<Value>>`. Reads the transcript from the stored offset with `transcript::read_from` to update counters (it does not advance the digest offset). Returns `{"decision": "block", "reason": "<one line>"}` only when `stop_hook_active` is false, `librarian` is on, and (tools ≥ 8 and edits + failures ≥ 1) or tools ≥ 30. Reason text: start `torsyn-librarian` for session `<id>` (in the background where supported), then finish. Session start adds at most 3 lines for pending sessions other than the current one with the same request, and one line per open conflict.

- [ ] **Step 1: Tests:** `stop_quiet_for_small_turn` (3 calls, 1 edit), `stop_asks_after_real_work` (9 calls, 1 edit), `stop_asks_after_30_calls`, `stop_never_loops` (`stop_hook_active: true`), `stop_respects_config_off`, `session_start_lists_pending_sessions_max_3`, `setup_writes_stop_hook_for_claude_and_codex`, doctor reports Stop.
- [ ] **Step 2–4:** fail, implement, pass. Then check the real field names against the current Claude Code and Codex hook docs (`transcript_path`, `stop_hook_active`, `decision`, `reason`) and fix any mismatch in code and tests.
- [ ] **Step 5: Commit** `feat(hooks): Stop hook asks for the librarian after real work`.

### Task 16: The librarian persona

**Files:**
- Create: `crew/personas/librarian.md`
- Modify: `src/crew.rs` (`PERSONAS`; optional `model:` frontmatter rendered into Claude agent files and Codex agent TOML), `src/setup.rs` (fills `model` from config `librarian_model` when set)
- Test: `tests/crew.rs`, `tests/setup.rs`

**Interfaces:**
- Consumes: tool name `torsyn_digest` (Task 13).
- Produces: agent `torsyn-librarian`; persona count 10.

- [ ] **Step 1: Tests:** `librarian_tools_exclude_record` (rendered Claude agent `tools:` contains `mcp__torsyn__torsyn_digest` and not `torsyn_record`), `librarian_model_from_config`, persona counts 10.
- [ ] **Step 2: Run** — FAIL.
- [ ] **Step 3: Write** `librarian.md` per spec section 4: order of work (lessons, attempts, concepts, links), the combined new / same / replaces / contradicts question against candidates, a `verdict` for every memory listed as shown in the episode, a `merge` proposal for each listed cluster when one general memory plus exceptions is shorter, skip rules (no narration, nothing unchanged, no routine first-time successes), warn-only checks, finish with `done: true` and a one-line count. Under 3k characters.
- [ ] **Step 4: Run** `cargo test --workspace` — PASS.
- [ ] **Step 5: Commit** `feat(crew): torsyn-librarian subagent`.

### Task 17: Area map, just-in-time attempts, concept view

**Files:**
- Create: `src/areamap.rs`
- Modify: `src/hooks.rs` (session start uses the map when the flat index overflows `index_chars`; PreToolUse adds concept line and failed attempts once per session per concept within `tool_inject_k`), `src/mcp.rs` (`torsyn_show` on a concept lists its neighbourhood; `torsyn_list` excludes attempts and concepts unless `all=true`), `src/memory.rs` (`index_lines` and `profile` exclude attempts and concepts), `src/graph.rs` + `src/data/graph.html` (columns for attempts and concepts)
- Test: `tests/hooks.rs`, `tests/mcp.rs`

**Interfaces:**
- Consumes: Tasks 2, 3, 6, 10.
- Produces: `pub fn render(view: &Library, st: &State, budget: usize) -> (Vec<String>, usize)`; concept line format `<name> (<first glob>): N lessons, M failed attempts, K decisions — torsyn_show <id>`; enforced and personal rules first, then concepts by summed activation, then unlinked lessons by importance, then conflicts; never over budget.

- [ ] **Step 1: Tests:** `map_used_only_on_overflow` (small library -> today's index byte-identical), `map_fits_budget_at_10k_items`, `editing_file_in_concept_shows_failed_attempts_once`, `worked_attempts_never_injected`, `show_concept_lists_neighbourhood`, `list_hides_attempts_unless_all`.
- [ ] **Step 2–4:** fail, implement, pass.
- [ ] **Step 5: Commit** `feat: area map and just-in-time attempts`.

### Task 18: Scaling benchmark

**Files:**
- Modify: `src/bench.rs` (`torsyn bench scale --sizes 100,1000,10000,100000 [--out FILE]`), `src/cli_help.rs`
- Create: `bench/scale/` generator data if needed (deterministic, seeded)
- Test: `tests/core.rs` (small sizes)

**Interfaces:**
- Consumes: Task 10 `retrieve`.
- Produces: JSON rows `{size, recall_at_5, precision_injected, false_injection_rate, tokens_injected_p50, tokens_injected_max, latency_ms_p50, latency_ms_p95, write_ms_p50}`. Generator: 40 code areas each with its own vocabulary, items written as lessons/facts/attempts in those areas, 2 random links per item within its area; 100 needles (a unique fact plus a query sharing two of its rare words and one paraphrased word); 200 irrelevant queries from words in no item.

- [ ] **Step 1: Test** `scaling_curves_stay_flat` at sizes 100 and 2,000: recall@5 drop ≤ 5 points, false-injection ≤ 2% at both, max tokens ≤ budget at both.
- [ ] **Step 2–4:** fail, implement, pass. Then run the full sizes once in release mode and save the JSON to `bench/scale/results.json`.
- [ ] **Step 5: Commit** `bench: memory scaling curves`.

### Task 19: Docs

**Files:**
- Modify: `README.md` (graph memory, librarian, research playbook, the scaling table from `bench/scale/results.json`, the honest cost line from spec section 7), `docs/design.md`, `src/cli_help.rs`
- Test: `tests/cli.rs` (help lists `digest`)

- [ ] **Step 1:** Write the sections; numbers only from `bench/scale/results.json` and measured episode sizes; no "10x" unless measured.
- [ ] **Step 2:** `cargo test --workspace` — PASS.
- [ ] **Step 3: Commit** `docs: graph memory, librarian and scaling results`.
