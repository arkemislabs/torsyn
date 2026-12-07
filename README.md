# Torsyn

**Teach your AI coding agent once. It remembers, and it gets stopped before it repeats the mistake.**

You tell your coding agent "no, we use pnpm here, not npm". It says sorry. Next week, a new session runs `npm install` again. Notes files like `CLAUDE.md` help, but agents skim them, and nothing actually stops the mistake.

Torsyn fixes that. When you correct the agent, the agent writes the lesson down for itself. If the lesson can be checked automatically, Torsyn also blocks the wrong action before it runs, in every future session, for everyone on your team.

It works with [Claude Code](https://claude.com/claude-code) today. It runs on your machine, needs no account or API key, and has no dependencies beyond Python.

## What it does

- **Learns from you as you work.** Correct the agent the way you normally would. The agent saves the lesson and tells you in one line what it saved. Passing remarks like "skip the tests for now" are not saved.
- **Stops repeat mistakes.** Lessons that can be checked (a command, a file, some code) become small rules. Before the agent runs a command or edits a file, Torsyn checks it against them and blocks it if it breaks one. Each rule is tested on examples before it is saved, so a broken rule can't sneak in.
- **Reminds the agent at the right moment.** Every new session starts with a short list of the team's lessons. A lesson about database migrations is repeated right before the agent touches a migration file.
- **Shared with your team.** Lessons live in one file in your repo, `.torsyn/library.json`. Commit it, and everyone's agent learns from everyone's corrections. Changes show up in code review like any other file.

## Example

> **You:** no, never force-push. Use --force-with-lease.
>
> **Agent:** Fixed. Saved a rule to Torsyn: never force-push; use --force-with-lease (blocks `git push --force` and `git push -f`).

Weeks later, in a new session, the agent tries `git push --force origin main`. Torsyn blocks it before it runs and tells the agent why. The agent uses `--force-with-lease` instead.

## Install

You need Python 3.10 or newer and Claude Code.

```powershell
pip install git+https://github.com/arkemislabs/torsyn
```

Then, in the root of your project:

```powershell
torsyn init
```

Restart Claude Code in that project. That's it: correct your agent as usual.

`torsyn init` sets up three things in your project:
- `.torsyn/library.json`: your team's lessons. Commit this file.
- `.mcp.json`: tells Claude Code about Torsyn's tools for saving and finding lessons.
- `.claude/settings.local.json`: tells Claude Code to run Torsyn's checks before each tool use and when a session starts.

To share the setup with your team, run `torsyn init --shared` and commit those files too. `torsyn uninstall` removes everything Torsyn added.

## Using it

Mostly you don't need to do anything: correct the agent and it takes care of the rest. If you want to look or tidy up:

| Command | What it does |
|---|---|
| `torsyn list` | Show all lessons |
| `torsyn log` | Show what was blocked recently |
| `torsyn test` | Re-check every rule against its examples (handy in CI) |
| `torsyn mode <id> warn` | Warn instead of block for one rule |
| `torsyn disable <id>` | Turn a rule off (it stays in the history) |
| `torsyn remember "..."` | Add a lesson by hand |

You can also just ask the agent: "show me the Torsyn lessons", or "that rule is wrong, drop it".

## How well it works

We tested it with real Claude agents having ordinary conversations:

- They saved **17 out of 17** real lessons, including plain facts like "fyi the web app targets Node 20".
- They saved **0 out of 14** things that only sounded like rules ("don't worry about the lint for now", "never mind, revert that").
- The rules they wrote got **32 out of 35** test actions right (block or allow).
- Asked which saved lessons mattered for a new request, they picked the right ones **every time**, and picked nothing when nothing applied.

One honest limit: a rule only sees the command or the text being written. It can't tell which git branch you're on, and it can't tell old code from new code inside an edit. The full results are in [bench/results.txt](bench/results.txt).

## Good to know

- **Private by default.** Everything stays on your machine and in your repo. Nothing is sent anywhere.
- **Never breaks your agent.** If Torsyn hits an error, it steps aside and lets the action through, and logs the error to `.torsyn/errors.log`.
- **The repo wins.** If a lesson clearly contradicts the current code, the agent is told to trust the code and tell you.
- **Other tools.** The lesson tools follow the open MCP standard, so they work in other agents (Cursor, Codex); automatic blocking there is planned.

## More detail

- [docs/design.md](docs/design.md): how it works inside, and the research it builds on.
- Torsyn builds on ideas from [TellOnce](https://github.com/YujunZhou/tellonce), which first turned corrections into tested checks. Torsyn blocks earlier, before the action runs, and shares lessons across a team.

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
