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

- **13 playbooks**, read when a step starts: think, plan, build, ui, react, backend, debug, tests, review, qa, ship, docs, lean. They are short rule cards, not essays: each rule says what to do, when, and how to check it.
- **8 personas**: skeptic, architect, correctness, security, performance, maintainer, design and qa. In Claude Code and Codex, setup installs them as subagents (`torsyn-security` and so on), so a review panel runs in parallel, each reviewer with a fresh view of the diff. In other tools the agent takes each role in its own pass.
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
| Claude Code | Four hooks in `~/.claude/settings.json` (lessons and the crew card at the start of a chat, the one-line hint, the check before each command and edit, the output shortener), permission for Torsyn's tools, the Torsyn tool server for all projects, and 8 subagents in `~/.claude/agents/torsyn-*.md`. |
| Codex | Three hooks in `~/.codex/hooks.json`, the tool server in `~/.codex/config.toml`, 8 agents in `~/.codex/agents/torsyn-*.toml`, and a short note in `~/.codex/AGENTS.md`. |
| OpenCode | The tool server in `~/.config/opencode/opencode.json` and a short note in its `AGENTS.md`. |
| Cursor | The tool server in `~/.cursor/mcp.json`. |
| Gemini CLI | The tool server in `~/.gemini/settings.json` and a short note in `~/.gemini/GEMINI.md`. |

Your lessons live in each project's `.torsyn/library.json` (created the first time you teach the agent something there) and in your personal `~/.torsyn/library.json`. Shortened command output is kept in `~/.torsyn/outputs/` for 7 days.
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
| `torsyn crew [name]` | List the playbooks and personas, or print one |
| `torsyn freeze <folder>` / `torsyn unfreeze` | Limit the agent's edits to one folder, and lift it |
| `torsyn test` | Re-check every rule against its examples (handy in CI) |
| `torsyn mode <id> warn` | Warn instead of block for one rule |
| `torsyn disable <id>` | Turn a rule off (it stays in the history) |
| `torsyn setup --remove` | Switch Torsyn off everywhere |

Each part can be switched off in `.torsyn/config.json` (one project) or `~/.torsyn/config.json` (everywhere): `{"crew": false}`, `{"guard": false}`, `{"shrink": false}`, `{"remind": false}`.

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
