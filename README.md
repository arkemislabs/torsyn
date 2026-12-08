<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/hero-dark.svg">
    <img src="assets/hero-light.svg" alt="torsyn: immune system, memory and an engineering crew for AI coding agents" width="100%">
  </picture>
</p>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/tags-dark.svg">
    <img src="assets/tags-light.svg" alt="MIT license. One Rust binary. Runs locally. No API key. No extra model." width="100%">
  </picture>
</p>

<p align="center">
  <b>Install it once and prompt as usual. Your agent remembers your corrections, is stopped before it repeats a mistake or destroys work, and works like a small engineering team.</b>
</p>

---

## What it is

AI coding agents forget, and they work the same way on a typo as on a database migration. Tell one "no, we use pnpm here", and next week a new chat runs `npm install` again. Ask for a login page, and it writes code without a plan, a review or a test of the real page. Notes files like `CLAUDE.md` help, but agents skim them, and nothing stops the mistake.

Torsyn is one small program that runs next to your agent. After `torsyn setup` you never mention it:

- **Memory.** Correct the agent the way you already do. It saves the lesson itself, and every later chat starts with it.
- **Immune system.** A command or edit that repeats a corrected mistake is blocked before it runs. So is a command that would destroy work (`rm -rf ~`, a force push to main), whether or not anyone taught it.
- **Librarian.** After real work, a small subagent reads a condensed account of the session and files what is worth keeping: lessons, decisions, areas of the code, and what was tried and failed.
- **Crew.** The agent sizes each request and works at that size: a question gets an answer, a feature gets a plan, a review and a test of the running app, and a risky change gets a panel of reviewers.
- **Lean.** Long command output (passing tests, build noise) is cut down before the agent reads it, so it costs less on every later turn. The full text stays one call away.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/compare-dark.svg">
    <img src="assets/compare-light.svg" alt="Without Torsyn you correct the agent again every few days. With Torsyn you correct it once: the lesson is saved, every chat opens knowing it, and the old mistake is blocked before it runs." width="100%">
  </picture>
</p>

## Install: paste this into your coding agent

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/install-dark.svg">
    <img src="assets/install-light.svg" alt="Install: paste the prompt into your coding agent, it installs the torsyn command, torsyn setup switches it on in every coding tool it finds, and after a restart every chat uses it." width="100%">
  </picture>
</p>

Open Claude Code, Codex, OpenCode, Cursor, Gemini CLI or whatever agent you code with, paste the prompt below, and let it work. It installs Torsyn, switches it on for every project, checks that it works, and tells you what is left for you to do (usually: restart the app).

```text
Install Torsyn for me (https://github.com/arkemislabs/torsyn) and switch it on for all my projects.

1. Install the `torsyn` command. It is one compiled program; Python is only used to install it.
   Use the first of these that works (the release page holds builds for Windows, macOS and Linux):
   pipx install torsyn --pip-args="--no-index --find-links https://github.com/arkemislabs/torsyn/releases/expanded_assets/v1.0.0"
   uv tool install torsyn --no-index --find-links https://github.com/arkemislabs/torsyn/releases/expanded_assets/v1.0.0
   python -m pip install --user torsyn --no-index --find-links https://github.com/arkemislabs/torsyn/releases/expanded_assets/v1.0.0
   If none of those has a build for this computer and Rust is installed:
   cargo install --locked --git https://github.com/arkemislabs/torsyn torsyn
2. Run `torsyn setup`. If the `torsyn` command isn't found, find where the installer put it
   and run it from there.
3. If the tool you are running in is not in setup's report, run `torsyn setup --manual` and do
   those steps yourself in your own config files.
4. Run `torsyn doctor` and fix anything marked [!!].
5. Tell me in plain words what was set up and what I still need to do, for example restart the app,
   or in Codex run /hooks once and trust Torsyn's hooks.
```

<details>
<summary>Rather do it yourself? Three commands.</summary>

```powershell
pipx install torsyn --pip-args="--no-index --find-links https://github.com/arkemislabs/torsyn/releases/expanded_assets/v1.0.0"
```

```powershell
torsyn setup
```

```powershell
torsyn doctor
```

Then restart your coding app. `torsyn setup --remove` takes out everything setup added.
</details>

After that, Torsyn is simply on, in every project, without you asking.

## How it works

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/how-it-works-dark.svg">
    <img src="assets/how-it-works-light.svg" alt="How it works: you teach your agent; the agent saves the lesson in Torsyn. Torsyn keeps project and personal lessons, puts them in front of the agent in every chat, and checks each command and edit, blocking a repeat of a corrected mistake and commands that would destroy work." width="100%">
  </picture>
</p>

The agent you already chat with does all the thinking. Torsyn does only what an agent can't do for itself: it puts the right lessons and playbooks in front of it at the right moment, and checks each command and edit before it runs. No extra model, no API key, nothing leaves your machine.

## The crew

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/crew-dark.svg">
    <img src="assets/crew-light.svg" alt="The crew. Your agent sizes each request from 0 to 3 and works at that size: 0, just answer; 1, the matching playbook; 2, plan, build, review and qa; 3, think, plan, build, a review panel, qa and ship. The panel is eight personas: skeptic, architect, correctness, security, performance, maintainer, design and qa." width="100%">
  </picture>
</p>

Every prompt gets a one-line hint: size this request (0 to 3) and work at that size. The agent judges the size; you can override it ("quick one", "full crew"). A hint on every prompt is what makes this work: in gstack's tests, a one-line routing hint got the right skill loaded in 58 of 60 sessions, against 0 of 60 without it.

- **14 playbooks**, read when a step starts: think, plan, build, ui, react, backend, debug, research, tests, review, qa, ship, docs, lean. They are short rule cards, not essays: each rule says what to do, when, and how to check it.
- **10 personas**: skeptic, architect, correctness, security, performance, maintainer, design, qa, researcher and librarian. In Claude Code and Codex, setup installs them as subagents (`torsyn-security` and so on), so a review panel runs in parallel, each reviewer with a fresh view of the diff. In other tools the agent takes each role in its own pass.
- **Try before calling it impossible.** The `research` playbook is for unfamiliar problems and for a bug that survived two fixes: state a test for success, look for earlier attempts first, spike the riskiest unknown, record each try with its outcome, and change approach after two failures of one idea. "Not possible" is only said as "not possible this way, because of this evidence". The `researcher` persona proposes three to five different approaches, each with the cheapest experiment that would kill it.
- **Reviews have to prove their findings.** A blocking finding needs the file and line, a quote checked against the file on disk, how it gets triggered, and a check of the callers. "No findings" is a valid answer. A reviewer that didn't run counts as missing coverage, never as a pass.
- **Tests have to be real.** Each new test must name the regression it catches and fail before the fix. A run where zero tests ran is a failure.
- **Your project can add its own.** A file in `.torsyn/playbooks/` (or `~/.torsyn/playbooks/` for all your projects) adds a playbook or replaces a built-in one with the same name.

`torsyn crew` lists them all; `torsyn crew review` prints one.

## The guard

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/guard-dark.svg">
    <img src="assets/guard-light.svg" alt="The guard. Blocked, because it would destroy work: rm -rf ~, a force push to main, wiping a disk. Asks you first, because it is costly but recoverable: git reset --hard over unsaved work, DROP TABLE, deleting a folder outside the project, piping a download to a shell. Runs: everything else, including deleting build output." width="100%">
  </picture>
</p>

Every shell command the agent runs (Bash, PowerShell, Codex's shell) is read the way a shell reads it before it runs: quotes, `&&` chains, `cd`, `bash -c`, PowerShell. Catastrophic commands are blocked with a plain reason and a safer way. Costly but recoverable ones ask you first. Codex can't ask, so there they are blocked too. Git commands that discard changes ask only when there is uncommitted work to lose.

**Freeze.** `torsyn freeze src/payments` limits the agent's edits to one folder, shell writes included, until `torsyn unfreeze`. Useful when you want a fix and nothing else touched.

## Lean output

When a command prints a lot (a 400-test run, a build log, a long diff), Torsyn keeps what matters (the failures, the errors, the summary) and folds the rest. The agent sees one marker line at the end:

```text
[torsyn: kept 3.3 KB of 12 KB (pytest summary + failures). Full output: torsyn_output id=out_1f2e3d4c5b6a7980]
```

The agent can fetch the full text, or only the lines that match a word, with the `torsyn_output` tool. Short output, file reads and anything that looks like it holds a secret are left exactly as they were. Originals are kept on your computer for 7 days. This works in Claude Code; Codex doesn't let hooks change what a command printed.

## Memory

- **It learns from you as you work.** Correct the agent the way you normally would. It saves the lesson and tells you in one line what it saved. Passing remarks like "skip the tests for now" are not saved.
- **It stops repeat mistakes.** Lessons that can be checked (a command, a file, some code) become small rules. Each rule is tested on examples before it is saved, so a broken rule can't sneak in.
- **It reminds the agent at the right moment.** A lesson about database migrations shows up right before the agent touches a migration file.
- **It knows what belongs where.** Lessons about a project are saved in that project, in `.torsyn/library.json`; commit it and your whole team's agents learn from it. Your own habits ("explain changes in plain words") are saved once for you and follow you into every project.

### Graph memory and the librarian

The lessons above are the part you teach. The librarian is the part Torsyn learns by watching the work.

- **Five kinds.** `rule`, `fact`, `decision`, `attempt` (what was tried, with an outcome of `worked`, `failed` or `partial`, and the evidence) and `concept` (an area of the code, with its file globs). Memories link to each other with typed links: `about`, `depends_on`, `caused_by`, `fixes`, `see_also` and `derived_from`.
- **One file per memory.** The librarian's memories are JSON files in `.torsyn/memory/`, so two teammates adding memories never conflict in a merge, and everyone's agent learns from everyone's failed attempts. Things that change often (when a memory was last confirmed, how often it was shown, which session it came from) stay out of git, in the local `.torsyn/state.json`.
- **Who writes them.** When a session did real work (at least 8 tool calls and an edit or a failed command, or 30 calls of any kind), the Stop hook asks the agent to start the `torsyn-librarian` subagent. It reads a condensed episode through the `torsyn_digest` tool (also `torsyn digest`): your messages, one line per tool call, the first and last lines of failures, files edited, and any line that looks like a secret replaced by `[secret line removed]`. It then writes memories that only warn, never block. A one-line fix or a question never starts it, and it asks once: the next ask needs new real work after it. Sessions that ended without a digest are offered again at the next session start, at most three. Turn it off with `{"librarian": false}`.
- **Retrieval.** The recent and most-used memories form a hot set (up to 2,000; older ones stay reachable by search). A query goes through keyword ranking (BM25), a significance gate that only lets through hits a library of that size would rarely produce by chance, a walk along the links (personalized PageRank), a small usefulness estimate per memory learned from the librarian's verdicts, and a selection that fits the token budget and avoids near-copies. All of it runs inside the binary, with no model call.
- **Keeping it small.** Near-duplicates are found with MinHash on every write. A cluster of five or more similar memories can be merged into one general memory plus its exceptions, but only when the merged text is shorter than the originals. Stale memories drop out of the hot set, except enforced rules, personal lessons, important memories and concepts.
- **Big libraries get a map.** If the lesson list does not fit session start, you get a short map instead: one line per area with its counts, and the rules that matter everywhere. When the agent edits a file inside an area, the failed attempts in that area ("tried X: failed because Y") are shown right then, once per session.

#### Scaling results

`torsyn bench scale` builds a synthetic library of each size (made-up code areas, shared common words, random links), plants needle memories, and measures retrieval and writes on this machine (release build, Windows). The raw numbers are in `bench/scale/results.json`.

| Library size | recall@5 | recall@5, old memories | recall@5 (full archive) | share of injected hits that were the needle | false injection, unrelated query | false injection, common-word query | retrieval p50 / p95 (per query, needle and irrelevant pooled) | first query | librarian write p50 |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 100 | 1.00 | 1.00 | 1.00 | 0.31 | 0.00 | 0.32 | 0.36 / 7.3 ms | 19 ms | 23 ms |
| 1,000 | 1.00 | 1.00 | 1.00 | 0.20 | 0.00 | 0.83 | 2.2 / 11.3 ms | 176 ms | 63 ms |
| 10,000 | 1.00 | 0.21 | 1.00 | 0.41 | 0.00 | 0.22 | 27 / 33 ms | 1.9 s | 494 ms |
| 100,000 | 1.00 | 0.02 | 1.00 | 0.92 | 0.00 | 0.00 | 260 / 302 ms | 21 s | 5.4 s |

What the table does and does not say:

- **Old memories fall out of the default search in big libraries.** `torsyn_search` (and `torsyn recall`) searches the 2,000 most active memories unless `all=true` is passed; no hook searches on a prompt. In the "old memories" column the needles are old ones: recall@5 is 1.00 at 100 and 1,000 memories, but 0.21 at 10,000 and 0.02 at 100,000. Above about 2,000 live memories, old ones are mostly reached only through `torsyn_search` with `all=true`, which searches the archive and found every needle (1.00 at every size). When only older memories match, the default search says how many and to pass `all=true`.
- **Cost grows with size.** Retrieval latency and the time to write one memory both grow roughly linearly with library size: at 100,000 memories the median retrieval takes 260 ms and a librarian write 5.4 s, because every write reloads the library. Query time is not flat.
- **The first query pays for calibration.** The first query on a library builds the index and calibrates the gate once: 19 ms at 100 memories, 21 s at 100,000.
- **The main recall column used fresh needles.** They are recent, so they sit in the hot set, which is why it is 1.00 everywhere. The numbers are for this synthetic set (needles of two rare words), not a promise for real libraries.
- **Common words still leak on small libraries.** A query made of common words that match no needle was still injected 32% of the time at 100 memories and 83% at 1,000 (22% at 10,000, never at 100,000). Queries with no word in the library, and long off-topic text, were never injected at any size.
- **Precision is modest.** Only 20% to 41% of what was injected at 100 to 10,000 memories was the needle (the rest were same-area memories); it reaches 92% at 100,000.
- Tokens injected per query stayed under the 1,000-token budget (median 20 to 107, largest 133).
- **Hook latency.** Every Bash or Edit call runs the pre-tool-use hook as a new process. Measured on this machine (release build, Windows, median of 5, process start included): about 10 ms in an empty project, 45 to 60 ms with 2,000 memories (in `library.json` or as node files, which hooks read through the local `.torsyn/memory.cache`), 175 to 190 ms with 10,000 node files, and about 125 ms for a call that shows a lesson when `state.json` holds 50 shown times for each of 2,000 memories. It still grows with the library.

#### What it costs

A librarian run is a model run and is not free: the estimate is about 3k tokens of episode, 1.5k of candidates, 3k of instructions and 1 to 2k of output, roughly $0.03 per substantial task on Sonnet 5.5 (an estimate from token counts, not a measurement; `librarian_model` picks a cheaper model). Nothing else added a model call: hooks and retrieval stay in the binary.

The condensing step is measured only on a test input: a recorded session with ten padded `cargo test` calls of 2,000 output rows each, where the episode came out at least ten times smaller than the transcript (`tests/digest.rs`, `episode_is_at_least_10x_smaller`). That is one synthetic case, not a rate for real sessions. The saving this is built for, avoiding repeated failed approaches, has not been measured yet, so no figure is claimed.

### How a correction becomes a check

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/lesson-dark.svg">
    <img src="assets/lesson-light.svg" alt="Your words become a lesson written by your agent, the lesson becomes a plain pattern check, and the check is tested on examples before it is saved; if any example comes out wrong, nothing is saved." width="100%">
  </picture>
</p>

### Where lessons live

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/where-dark.svg">
    <img src="assets/where-light.svg" alt="Project lessons are saved in the repo in .torsyn/library.json, so committing it teaches every teammate's agent. Personal lessons are saved in ~/.torsyn on your computer and follow you into every project." width="100%">
  </picture>
</p>

### Memory that keeps up

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/keeps-up-dark.svg">
    <img src="assets/keeps-up-light.svg" alt="At the start of every chat the agent reads a short profile: lessons about you, the project's rules, its facts and decisions, what happened recently, and what may be out of date. Over time, lessons with an end date stop by themselves, a newer version replaces an older one and keeps it as history, and facts nobody touched for months are flagged." width="100%">
  </picture>
</p>

- **A profile, not a pile.** Every chat opens with a short read, grouped: about you, this project's rules, its facts and decisions ("we chose Postgres for JSONB"), what was saved or blocked lately, and what ends soon.
- **Lessons can end.** "Don't touch billing during the freeze" can be saved until a date; after it, the lesson stops applying by itself.
- **Newer beats older, and history stays.** When the agent saves something that may contradict an older lesson, it is shown the older one and decides. A replaced lesson is kept as an older version.
- **Old facts get flagged, not trusted.** A fact nobody has touched for six months is marked as possibly out of date, so the agent checks the code first. Rules don't go stale.

`torsyn graph` opens a map of everything Torsyn knows. Click any lesson to see your original words, the check, the examples it was tested on, and how often it fired.

<p align="center"><img src="assets/graph.png" alt="The lesson map: columns for your preferences, project rules, facts and decisions, and history, with a line from an old lesson to the one that replaced it." width="100%"></p>

## Example

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/example-dark.svg">
    <img src="assets/example-light.svg" alt="Today you say: no, never force-push, use --force-with-lease, and the agent saves the lesson. Three weeks later a new chat tries git push --force; it is blocked before it runs and the agent is told why. It runs git push --force-with-lease instead, without you saying anything." width="100%">
  </picture>
</p>

## Works with

| Coding tool | Memory | Crew | Blocks mistakes and destructive commands | Lean output |
|---|:---:|:---:|:---:|:---:|
| Claude Code (terminal, desktop app, VS Code, JetBrains) | ✅ | ✅ personas as subagents | ✅ | ✅ |
| Codex | ✅ | ✅ personas as agents | ✅ after you trust the hooks once with `/hooks` (asks become blocks) | no: Codex can't change command output |
| OpenCode | ✅ | ✅ one pass per role | not yet | not yet |
| Cursor | ✅ | ✅ one pass per role | not yet | not yet |
| Gemini CLI | ✅ | ✅ one pass per role | not yet | not yet |
| Any other tool that supports MCP | ✅ | ✅ one pass per role | not yet | not yet |

Blocking needs the tool to let Torsyn look at a command before it runs. Claude Code and Codex allow that today; in the others the agent still gets your lessons, records new ones and uses the crew.

<details>
<summary>What <code>torsyn setup</code> changes on your computer</summary>

Only the tools it finds, and every change is marked so `torsyn setup --remove` can take it out again. Files it can't read safely (for example JSON with comments) are left alone and reported. An agent file of yours with the same name as one of Torsyn's is never overwritten.

| Tool | What it adds |
|---|---|
| Claude Code | Five hooks in `~/.claude/settings.json` (lessons and the crew card at the start of a chat, the one-line hint, the check before each command and edit, the output shortener, and the Stop hook that asks for the librarian), permission for Torsyn's tools, the Torsyn tool server for all projects, and 10 subagents in `~/.claude/agents/torsyn-*.md`. |
| Codex | Four hooks in `~/.codex/hooks.json`, the tool server in `~/.codex/config.toml`, 10 agents in `~/.codex/agents/torsyn-*.toml`, and a short note in `~/.codex/AGENTS.md`. |
| OpenCode | The tool server in `~/.config/opencode/opencode.json` and a short note in its `AGENTS.md`. |
| Cursor | The tool server in `~/.cursor/mcp.json`. |
| Gemini CLI | The tool server in `~/.gemini/settings.json` and a short note in `~/.gemini/GEMINI.md`. |

Your lessons live in each project's `.torsyn/library.json` (created the first time you teach the agent something there), the librarian's memories in `.torsyn/memory/` (one file each; commit them to share), and local counters in `.torsyn/state.json` and in your personal `~/.torsyn/library.json`. Shortened command output is kept in `~/.torsyn/outputs/` for 7 days.
</details>

## Commands

Mostly you do nothing: prompt as usual. You can also just ask the agent ("show me the Torsyn lessons", "that rule is wrong, drop it"). From a terminal:

| Command | What it does |
|---|---|
| `torsyn doctor` | Check that Torsyn is installed and switched on |
| `torsyn list` | Show the lessons for the project you're in, plus your personal ones |
| `torsyn graph` | Open a map of all your lessons in the browser |
| `torsyn review` | See lessons that ended, facts that may be out of date, checks that never fired |
| `torsyn log` | Show what was blocked or asked recently, guard included |
| `torsyn digest [--session ID]` | Print the condensed episode of a session, as the librarian reads it |
| `torsyn crew [name]` | List the playbooks and personas, or print one |
| `torsyn freeze <folder>` / `torsyn unfreeze` | Limit the agent's edits to one folder, and lift it |
| `torsyn test` | Re-check every rule against its examples (handy in CI) |
| `torsyn mode <id> warn` | Warn instead of block for one rule |
| `torsyn disable <id>` | Turn a rule off (it stays in the history) |
| `torsyn setup --remove` | Switch Torsyn off everywhere |

Each part can be switched off in `.torsyn/config.json` (one project) or `~/.torsyn/config.json` (everywhere): `{"crew": false}`, `{"guard": false}`, `{"shrink": false}`, `{"remind": false}`, `{"librarian": false}`.

## How well it works

**Memory**, tested with real Claude agents having ordinary conversations:

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/results-dark.svg">
    <img src="assets/results-light.svg" alt="17 of 17 real lessons saved; 0 of 14 rule-sounding remarks saved by mistake; 32 of 35 test actions judged right; the right lessons picked for a new request every time." width="100%">
  </picture>
</p>

| Test | Result |
|---|---|
| Real lessons the agent saved | **17 of 17**, including plain facts like "fyi the web app targets Node 20" |
| Things that only *sounded* like rules ("don't worry about the lint for now") saved by mistake | **0 of 14** |
| Test actions the agent-written rules judged correctly (block or allow) | **32 of 35** |
| Picking the lessons that matter for a new request | right **every time**, and nothing when nothing applied |
| Showing the older lesson when a new one updates it | **15 of 16**, and a wrong one **1 time in 12** |

**Guard:**

| Test | Result |
|---|---|
| gstack's public set of real incidents, run before tuning on it | caught **46 of 50** destructive commands (gstack's own guard: 49 of 50) |
| The same set after fixing what it showed | caught **50 of 50**, flagged **3 of 51** harmless look-alikes (gstack: 9 of 51) |
| 47,758 shell commands from 1,030 real agent sessions | blocked **0**, asked about **0.54%**, mostly recursive deletes of folders it can't tell are scratch |
| Its own test list of 780 commands | **316 of 316** destructive caught, **0 of 464** harmless asked. We wrote both the rules and this list, so trust the rows above more |
| Time per command | 37 µs on average |

**Lean output:** 57% smaller on 15 recorded outputs (test runs, builds, diffs, logs), with every failure and error line kept.

**Speed:** each hook answers in about 25 to 35 ms, including starting the program (Torsyn 0.5 in Python took about 240 ms). The program is 4.5 MB.

Honest limits:
- A lesson's rule only sees the command or the text being written; it can't tell which git branch you're on.
- The guard reads commands, not scripts: `bash cleanup.sh` is judged by its name, not by what the file does. Commands sent to another machine (`ssh`, `docker exec`) are read as if they ran here.
- The crew depends on the agent following its playbooks; Torsyn makes them easy to follow, it can't force good judgment.

Full results: [bench/results.txt](bench/results.txt) and [crates/guard/README.md](crates/guard/README.md).

## Good to know

- **Private.** Everything stays on your machine and in your repos. Nothing is sent anywhere, and no extra AI model is used.
- **Never breaks your agent.** If Torsyn hits an error, it steps aside, lets the action through, and logs the error. The one exception: a broken lessons file never lets a destructive command through.
- **The code wins.** If a lesson clearly contradicts the current code, the agent is told to trust the code and tell you.
- **Your home folder is never treated as a project**, so personal lessons never end up in a random folder.

## Built on

- [TellOnce](https://github.com/YujunZhou/tellonce) first turned corrections into tested checks. Torsyn blocks earlier, before the action runs, works across coding tools, and shares lessons with your team.
- [gstack](https://github.com/garrytan/gstack) (MIT): the evidence rules for reviews and tests, the size-and-route idea, and the guard's deny / ask / allow split and benchmark. Torsyn keeps what gstack measured to work and rebuilds it as one small program.
- [Vercel's agent skills](https://github.com/vercel-labs/agent-skills), [web interface guidelines](https://github.com/vercel-labs/web-interface-guidelines) and [writing guidelines](https://github.com/vercel-labs/writing-guidelines): the ui, react and docs playbooks start from their ideas, rewritten as rule cards, with outdated React advice corrected and accessibility, i18n and security added.
- [caveman](https://github.com/JuliusBrussee/caveman) (Apache-2.0): the finding that shortening command output saves far more than shortening the agent's prose, and its fail-closed rules for doing it.
- [docs/design.md](docs/design.md): how it works inside, and the research it builds on.

## Contributing

Issues and pull requests are welcome. You need [Rust](https://rustup.rs). To run the tests:

```powershell
cargo test --workspace
```

## License

MIT. See [LICENSE](LICENSE).
