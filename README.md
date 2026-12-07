<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/hero-dark.svg">
    <img src="assets/hero-light.svg" alt="torsyn: immune system and memory for AI coding agents" width="100%">
  </picture>
</p>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/tags-dark.svg">
    <img src="assets/tags-light.svg" alt="MIT license. Python 3.10 or newer. Zero dependencies. Runs locally. No API key. No extra model." width="100%">
  </picture>
</p>

<p align="center">
  <b>Teach your AI coding agent once. It remembers, and it gets stopped before it repeats the mistake.</b>
</p>

---

## What it is

AI coding agents forget. You tell one "no, we use pnpm here, not npm", it says sorry, and next week a new chat runs `npm install` again. Notes files like `CLAUDE.md` help, but agents skim them, and nothing stops the mistake.

Torsyn gives your agent a memory for your corrections and an immune system against repeating them. You correct the agent the way you already do; the agent saves the lesson itself. Every later chat starts with your lessons, and an action that repeats a corrected mistake is blocked before it runs. You never have to mention Torsyn.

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

Open Claude Code, Codex, OpenCode, Cursor, Gemini CLI or whatever agent you code with, paste the prompt below, and let it work. It installs Torsyn, switches it on for every project, checks that it works, and tells you if there is anything left for you to do (usually: restart the app).

```text
Install Torsyn for me (https://github.com/arkemislabs/torsyn) and switch it on for all my projects.

1. Check that Python 3.10 or newer is installed (try `python3 --version`, then `python --version`;
   on Windows also `py --version`). If it isn't, stop and tell me how to install it.
2. Install the `torsyn` command with the first tool that is available:
   pipx install --force https://github.com/arkemislabs/torsyn/archive/refs/heads/main.zip
   uv tool install --force https://github.com/arkemislabs/torsyn/archive/refs/heads/main.zip
   python -m pip install --user --upgrade https://github.com/arkemislabs/torsyn/archive/refs/heads/main.zip
3. Run `torsyn setup`. If the `torsyn` command isn't found, run `python -m torsyn setup` with the
   same Python you installed it with.
4. If the tool you are running in is not in setup's report, run `torsyn setup --manual` and do
   those steps yourself in your own config files.
5. Run `torsyn doctor` and fix anything marked [!!].
6. Tell me in plain words what was set up and what I still need to do, for example restart the app,
   or in Codex run /hooks once and trust Torsyn's hooks.
```

<details>
<summary>Rather do it yourself? Three commands.</summary>

```powershell
pipx install https://github.com/arkemislabs/torsyn/archive/refs/heads/main.zip
```

```powershell
torsyn setup
```

```powershell
torsyn doctor
```

Then restart your coding app. `torsyn setup --remove` takes out everything setup added.
</details>

After that, Torsyn is simply on. Every new chat starts with your lessons, in every project, without you asking.

## How it works

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/how-it-works-dark.svg">
    <img src="assets/how-it-works-light.svg" alt="How it works: you teach your agent; the agent saves the lesson in Torsyn. Torsyn keeps project and personal lessons, puts them in front of the agent in every chat, and checks each command and edit, blocking one that repeats a corrected mistake." width="100%">
  </picture>
</p>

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

Lessons are not frozen. Torsyn keeps them current the way a good teammate would:

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/keeps-up-dark.svg">
    <img src="assets/keeps-up-light.svg" alt="At the start of every chat the agent reads a short profile: lessons about you, the project's rules, its facts and decisions, what happened recently, and what may be out of date. Over time, lessons with an end date stop by themselves, a newer version replaces an older one and keeps it as history, and facts nobody touched for months are flagged." width="100%">
  </picture>
</p>

- **A profile, not a pile.** Every chat opens with a short read, grouped: about you, this project's rules, its facts and decisions ("we chose Postgres for JSONB"), what was saved or blocked lately, and what ends soon.
- **Lessons can end.** "Don't touch billing during the freeze" can be saved until a date; after it, the lesson stops applying by itself.
- **Newer beats older, and history stays.** When the agent saves something that may contradict an older lesson, it is shown the older one and decides. A replaced lesson is kept as an older version, so you can always see what changed and when.
- **Old facts get flagged, not trusted.** A fact nobody has touched for six months is marked as possibly out of date, so the agent checks the code first. Rules don't go stale: a convention holds until someone changes it.

### See all your lessons

`torsyn graph` opens a map of everything Torsyn knows: your preferences, the project's rules, facts and decisions, and the history of what was replaced. Click any lesson to see your original words, the check, the examples it was tested on, and how often it fired.

<p align="center"><img src="assets/graph.png" alt="The lesson map: columns for your preferences, project rules, facts and decisions, and history, with a line from an old lesson to the one that replaced it." width="100%"></p>

## Example

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/example-dark.svg">
    <img src="assets/example-light.svg" alt="Today you say: no, never force-push, use --force-with-lease, and the agent saves the lesson. Three weeks later a new chat tries git push --force; it is blocked before it runs and the agent is told why. It runs git push --force-with-lease instead, without you saying anything." width="100%">
  </picture>
</p>

## Works with

| Coding tool | Remembers lessons | Saves new lessons | Blocks repeat mistakes |
|---|:---:|:---:|:---:|
| Claude Code (terminal, desktop app, VS Code, JetBrains) | ✅ | ✅ | ✅ |
| Codex | ✅ | ✅ | ✅ (after you trust the hooks once with `/hooks`) |
| OpenCode | ✅ | ✅ | not yet |
| Cursor | ✅ | ✅ | not yet |
| Gemini CLI | ✅ | ✅ | not yet |
| Any other tool that supports MCP | ✅ | ✅ | not yet |

Blocking needs the tool to let Torsyn look at a command before it runs. Claude Code and Codex allow that today; for the others the agent still gets your lessons and records new ones.

<details>
<summary>What <code>torsyn setup</code> changes on your computer</summary>

Only the tools it finds, and every change is marked so `torsyn setup --remove` can take it out again. Files it can't read safely (for example JSON with comments) are left alone and reported.

| Tool | What it adds |
|---|---|
| Claude Code | Three hooks in `~/.claude/settings.json` (lesson list at the start of a chat, a one-line reminder, the check before each tool use), permission for Torsyn's tools, and the Torsyn tool server for all projects. |
| Codex | The same three hooks in `~/.codex/hooks.json`, the tool server in `~/.codex/config.toml`, and a short note in `~/.codex/AGENTS.md`. |
| OpenCode | The tool server in `~/.config/opencode/opencode.json` and a short note in its `AGENTS.md`. |
| Cursor | The tool server in `~/.cursor/mcp.json`. |
| Gemini CLI | The tool server in `~/.gemini/settings.json` and a short note in `~/.gemini/GEMINI.md`. |

Your lessons live in two places: each project's `.torsyn/library.json` (created the first time you teach the agent something in that project) and your personal `~/.torsyn/library.json`.
</details>

## Looking at your lessons

Mostly you do nothing: correct the agent and it takes care of the rest. You can also just ask it: "show me the Torsyn lessons", or "that rule is wrong, drop it". From a terminal:

| Command | What it does |
|---|---|
| `torsyn doctor` | Check that Torsyn is installed and switched on |
| `torsyn list` | Show the lessons for the project you're in, plus your personal ones |
| `torsyn graph` | Open a map of all your lessons in the browser |
| `torsyn review` | See lessons that ended, facts that may be out of date, checks that never fired |
| `torsyn log` | Show what was blocked recently |
| `torsyn test` | Re-check every rule against its examples (handy in CI) |
| `torsyn mode <id> warn` | Warn instead of block for one rule |
| `torsyn disable <id>` | Turn a rule off (it stays in the history) |
| `torsyn setup --remove` | Switch Torsyn off everywhere |

## How well it works

We tested it with real Claude agents having ordinary conversations:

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

When the agent saves a lesson that updates an older one ("staging moved to PostgreSQL 16"), Torsyn shows it the older lesson **15 times out of 16**, and wrongly points at an unrelated lesson **1 time in 12** ([bench/run_related.py](bench/run_related.py), frozen before the first run).

One honest limit: a rule only sees the command or the text being written. It can't tell which git branch you're on, and it can't tell old code from new code inside an edit. Full results: [bench/results.txt](bench/results.txt).

## Good to know

- **Private.** Everything stays on your machine and in your repos. Nothing is sent anywhere, and no extra AI model is used: the agent you already chat with does the thinking.
- **Never breaks your agent.** If Torsyn hits an error, it steps aside, lets the action through, and logs the error.
- **The code wins.** If a lesson clearly contradicts the current code, the agent is told to trust the code and tell you.
- **Your home folder is never treated as a project**, so personal lessons never end up in a random folder.

## More detail

- [docs/design.md](docs/design.md): how it works inside, and the research it builds on.
- Torsyn builds on ideas from [TellOnce](https://github.com/YujunZhou/tellonce), which first turned corrections into tested checks. Torsyn blocks earlier, before the action runs, works across coding tools, and shares lessons with your team.

## Contributing

Issues and pull requests are welcome. To run the tests:

```powershell
pip install -e ".[dev]"
```

```powershell
python -m pytest -q
```

## License

MIT. See [LICENSE](LICENSE).
