"""`torsyn setup`: turn Torsyn on for every project, in every coding tool found on this computer.

What each tool gets:
* Claude Code (CLI, desktop app, IDE extensions share ~/.claude): user hooks (lesson list at session start,
  one-line reminder, blocking before tool calls), the MCP server at user scope, and permission for its tools.
* Codex: the same hooks in ~/.codex/hooks.json (Codex uses Claude Code's hook format), the MCP server in
  ~/.codex/config.toml, and a short note in ~/.codex/AGENTS.md. Codex asks the user to trust new hooks once.
* OpenCode, Cursor, Gemini CLI: the MCP server, plus a short note in the tool's global instructions file
  where it has one. They get memory and recording; automatic blocking needs hooks they don't offer.

Every change is idempotent and marked, so `torsyn setup --remove` takes out exactly what was added.
Files that can't be parsed are never rewritten: the step is reported for the user (or agent) to do.
"""

from __future__ import annotations

import json
import os
import shutil
import subprocess
import sys
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any, Callable

from torsyn.install import MARKER, _strip_ours

SERVER = "torsyn"
TOOL_PERMISSION = "mcp__torsyn"
MD_START = "<!-- torsyn:start -->"
MD_END = "<!-- torsyn:end -->"
TOML_START = "# >>> torsyn (added by `torsyn setup`; `torsyn setup --remove` takes it out)"
TOML_END = "# <<< torsyn"

INSTRUCTIONS_MD = f"""{MD_START}
## Torsyn: lessons from the user's corrections
- At the start of each task, if no Torsyn lesson list is in your context yet, call the `torsyn_list` tool (pass
  `project_dir`) and follow the lessons that apply. If the current code clearly contradicts one, trust the code
  and tell the user.
- When the user corrects you, states a rule, convention or preference, or asks you to remember something
  lasting, record it with `torsyn_record` after handling the request. One-off instructions ("for now", "this
  time") are not lessons. The user's preferences for every project take `scope: "personal"`.
{MD_END}
"""

HOOK_EVENTS = {  # event -> (torsyn hook argument, Claude Code matcher, Codex matcher)
    "SessionStart": ("session-start", None, None),
    "UserPromptSubmit": ("user-prompt-submit", None, None),
    "PreToolUse": ("pre-tool-use", "Bash|Edit|Write|MultiEdit", "Bash|apply_patch|Edit|Write"),
}


@dataclass
class Report:
    tool: str
    found: bool
    done: list[str] = field(default_factory=list)
    todo: list[str] = field(default_factory=list)


# ---------------------------------------------------------------- small file helpers

def _read_json(path: Path) -> dict[str, Any] | None:
    """{} for a missing or empty file, None if it exists but isn't plain JSON (never rewrite that)."""
    if not path.exists():
        return {}
    text = path.read_text(encoding="utf-8-sig").strip()
    if not text:
        return {}
    try:
        data = json.loads(text)
    except ValueError:
        return None
    return data if isinstance(data, dict) else None


def _write_json(path: Path, data: dict[str, Any]) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    tmp = path.with_suffix(path.suffix + ".torsyn-tmp")
    tmp.write_text(json.dumps(data, indent=2) + "\n", encoding="utf-8")
    os.replace(tmp, path)


def upsert_block(path: Path, block: str) -> bool:
    """Put (or refresh) the marked block in a text file. Returns True if the file changed."""
    old = path.read_text(encoding="utf-8") if path.exists() else ""
    new = remove_block_text(old).rstrip()
    new = (new + "\n\n" if new else "") + block
    if new == old:
        return False
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(new, encoding="utf-8")
    return True


def remove_block_text(text: str, start: str = MD_START, end: str = MD_END) -> str:
    while start in text:
        a = text.index(start)
        if end not in text[a:]:
            break
        b = text.index(end, a) + len(end)
        before, after = text[:a].rstrip(), text[b:].lstrip()
        text = before + "\n\n" + after if before and after else before or after
        text = text.rstrip() + "\n" if text.strip() else ""
    return text


def remove_block(path: Path, start: str = MD_START, end: str = MD_END) -> bool:
    if not path.exists():
        return False
    old = path.read_text(encoding="utf-8")
    new = remove_block_text(old, start, end)
    if new == old:
        return False
    if new.strip():
        path.write_text(new, encoding="utf-8")
    else:
        path.unlink()
    return True


def _toml_str(s: str) -> str:
    return f"'{s}'" if "'" not in s and "\n" not in s else json.dumps(s)


# ---------------------------------------------------------------- setup

class Setup:
    def __init__(self, home: Path | None = None, python: str | None = None,
                 which: Callable[[str], str | None] = shutil.which, run: Callable[..., Any] = subprocess.run):
        self.home = Path(home) if home else Path.home()
        self.python = python or sys.executable
        self.which = which
        self.run_cmd = run

    # ---------- shared pieces
    def server_argv(self) -> list[str]:
        return [self.python, "-m", "torsyn", "mcp"]

    def hook_command(self, event_arg: str) -> str:
        return f'"{self.python}" {MARKER} {event_arg}'

    def _hooks_into(self, data: dict[str, Any], codex: bool) -> None:
        hooks = data.setdefault("hooks", {})
        for event, (arg, claude_matcher, codex_matcher) in HOOK_EVENTS.items():
            entries = _strip_ours(hooks.get(event, []))
            entry: dict[str, Any] = {"hooks": [{"type": "command", "command": self.hook_command(arg), "timeout": 10}]}
            matcher = codex_matcher if codex else claude_matcher
            if matcher:
                entry["matcher"] = matcher
            entries.append(entry)
            hooks[event] = entries

    @staticmethod
    def _hooks_out(data: dict[str, Any]) -> None:
        hooks = data.get("hooks", {})
        for event in list(hooks):
            kept = _strip_ours(hooks[event])
            if kept:
                hooks[event] = kept
            else:
                del hooks[event]
        if not hooks:
            data.pop("hooks", None)

    # ---------- Claude Code
    def claude(self, remove: bool = False) -> Report:
        cdir = self.home / ".claude"
        exe = self.which("claude")
        rep = Report("Claude Code", cdir.is_dir() or exe is not None)
        if not rep.found:
            return rep
        settings = cdir / "settings.json"
        data = _read_json(settings)
        if data is None:
            rep.todo.append(f"{settings} isn't plain JSON, so it was left alone. Add Torsyn's hooks by hand "
                            "(see `torsyn setup --manual`).")
        else:
            if remove:
                self._hooks_out(data)
                allow = data.get("permissions", {}).get("allow", [])
                if TOOL_PERMISSION in allow:
                    allow.remove(TOOL_PERMISSION)
                rep.done.append(f"removed hooks and tool permission from {settings}")
            else:
                self._hooks_into(data, codex=False)
                allow = data.setdefault("permissions", {}).setdefault("allow", [])
                if TOOL_PERMISSION not in allow:
                    allow.append(TOOL_PERMISSION)
                rep.done.append(f"hooks for every project, and permission for Torsyn's tools: {settings}")
            _write_json(settings, data)
        # the MCP server, at user scope (all projects)
        if exe:
            self._quiet([exe, "mcp", "remove", "-s", "user", SERVER])
            if remove:
                rep.done.append("removed the torsyn MCP server (claude mcp remove -s user torsyn)")
            else:
                res = self._quiet([exe, "mcp", "add", "-s", "user", SERVER, "--", *self.server_argv()])
                if res == 0:
                    rep.done.append("MCP server added for all projects (claude mcp add -s user torsyn)")
                else:
                    rep.todo.append("`claude mcp add` failed; run: claude mcp add -s user torsyn -- "
                                    + " ".join(f'"{a}"' if " " in a else a for a in self.server_argv()))
        else:
            cfg = self.home / ".claude.json"
            data = _read_json(cfg)
            if data is None:
                rep.todo.append(f"{cfg} isn't plain JSON; add the MCP server by hand (see `torsyn setup --manual`).")
            else:
                servers = data.setdefault("mcpServers", {})
                if remove:
                    servers.pop(SERVER, None)
                else:
                    servers[SERVER] = {"type": "stdio", "command": self.python, "args": self.server_argv()[1:], "env": {}}
                _write_json(cfg, data)
                rep.done.append(("removed the MCP server from " if remove else "MCP server added for all projects: ")
                                + str(cfg))
        if not remove:
            rep.todo.append("Restart Claude Code (or start a new session) so it loads Torsyn.")
        return rep

    def _quiet(self, argv: list[str]) -> int:
        try:
            res = self.run_cmd(argv, capture_output=True, text=True, timeout=60)
            return int(getattr(res, "returncode", 1))
        except (OSError, subprocess.SubprocessError):
            return 1

    # ---------- Codex
    def codex(self, remove: bool = False) -> Report:
        cdir = Path(os.environ["CODEX_HOME"]) if os.environ.get("CODEX_HOME") else self.home / ".codex"
        rep = Report("Codex", cdir.is_dir() or self.which("codex") is not None)
        if not rep.found:
            return rep
        hooks_file = cdir / "hooks.json"
        data = _read_json(hooks_file)
        if data is None:
            rep.todo.append(f"{hooks_file} isn't plain JSON, so it was left alone.")
        else:
            if remove:
                self._hooks_out(data)
            else:
                self._hooks_into(data, codex=True)
            if data or hooks_file.exists():
                _write_json(hooks_file, data)
            rep.done.append(("removed hooks from " if remove else "hooks (lesson list, reminder, blocking): ")
                            + str(hooks_file))
        config = cdir / "config.toml"
        text = config.read_text(encoding="utf-8") if config.exists() else ""
        text = remove_block_text(text, TOML_START, TOML_END) if TOML_START in text else text
        if not remove:
            if "[mcp_servers.torsyn]" in text:
                rep.todo.append(f"{config} already has its own [mcp_servers.torsyn]; left as is.")
            else:
                block = (f"{TOML_START}\n[mcp_servers.torsyn]\ncommand = {_toml_str(self.python)}\n"
                         f'args = ["-m", "torsyn", "mcp"]\n{TOML_END}\n')
                text = (text.rstrip() + "\n\n" if text.strip() else "") + block
                rep.done.append(f"MCP server: {config}")
        else:
            rep.done.append(f"removed the MCP server from {config}")
        if text.strip() or config.exists():
            config.parent.mkdir(parents=True, exist_ok=True)
            config.write_text(text, encoding="utf-8")
        agents = cdir / "AGENTS.md"
        if remove:
            remove_block(agents)
        else:
            upsert_block(agents, INSTRUCTIONS_MD)
            rep.done.append(f"note for the agent: {agents}")
            rep.todo.append("In Codex, run /hooks once and trust Torsyn's three hooks (Codex asks before running "
                            "new hooks). Then start a new session.")
        return rep

    # ---------- tools with MCP but no compatible hooks
    def _mcp_json_tool(self, name: str, cdir: Path, config: Path, entry: dict[str, Any], key: str,
                       instructions: Path | None, remove: bool, exe: str | None = None) -> Report:
        rep = Report(name, cdir.is_dir() or (exe is not None and self.which(exe) is not None))
        if not rep.found:
            return rep
        data = _read_json(config)
        if data is None:
            rep.todo.append(f"{config} isn't plain JSON (comments?), so it was left alone. Add the MCP server by "
                            "hand (see `torsyn setup --manual`).")
        else:
            servers = data.setdefault(key, {})
            if remove:
                servers.pop(SERVER, None)
                if not servers:
                    data.pop(key, None)
            else:
                servers[SERVER] = entry
            if data or config.exists():
                _write_json(config, data)
            rep.done.append(("removed the MCP server from " if remove else "MCP server: ") + str(config))
        if instructions is not None:
            if remove:
                remove_block(instructions)
            else:
                upsert_block(instructions, INSTRUCTIONS_MD)
                rep.done.append(f"note for the agent: {instructions}")
        if not remove:
            rep.todo.append(f"Restart {name}. It gets memory and recording; automatic blocking needs hooks "
                            f"{name} doesn't offer yet.")
        return rep

    def opencode(self, remove: bool = False) -> Report:
        base = Path(os.environ["XDG_CONFIG_HOME"]) if os.environ.get("XDG_CONFIG_HOME") else self.home / ".config"
        cdir = base / "opencode"
        config = cdir / "opencode.json"
        if not config.exists() and (cdir / "opencode.jsonc").exists():
            rep = Report("OpenCode", True, todo=[f"{cdir / 'opencode.jsonc'} has comments, so it was left alone. "
                                                 "Add the MCP server by hand (see `torsyn setup --manual`)."])
            if not remove:
                upsert_block(cdir / "AGENTS.md", INSTRUCTIONS_MD)
                rep.done.append(f"note for the agent: {cdir / 'AGENTS.md'}")
            return rep
        if not config.exists() and not remove and cdir.is_dir():
            _write_json(config, {"$schema": "https://opencode.ai/config.json"})
        entry = {"type": "local", "command": self.server_argv(), "enabled": True}
        return self._mcp_json_tool("OpenCode", cdir, config, entry, "mcp", cdir / "AGENTS.md", remove, exe="opencode")

    def cursor(self, remove: bool = False) -> Report:
        cdir = self.home / ".cursor"
        rep = self._mcp_json_tool("Cursor", cdir, cdir / "mcp.json",
                                  {"command": self.python, "args": self.server_argv()[1:]}, "mcpServers", None, remove)
        if rep.found and not remove:
            rep.todo.append("Cursor has no global instructions file: Torsyn's MCP server tells the agent how to use "
                            "it. To be sure, add this to Cursor Settings > Rules: \"Use Torsyn: call torsyn_list at the "
                            "start of each task and record lessons with torsyn_record.\"")
        return rep

    def gemini(self, remove: bool = False) -> Report:
        cdir = self.home / ".gemini"
        return self._mcp_json_tool("Gemini CLI", cdir, cdir / "settings.json",
                                   {"command": self.python, "args": self.server_argv()[1:]}, "mcpServers",
                                   cdir / "GEMINI.md", remove, exe="gemini")

    # ---------- all
    TOOLS = ("claude", "codex", "opencode", "cursor", "gemini")

    def all(self, remove: bool = False, only: list[str] | None = None) -> list[Report]:
        reports = []
        for name in self.TOOLS:
            if only and name not in only:
                continue
            try:
                reports.append(getattr(self, name)(remove=remove))
            except Exception as e:  # noqa: BLE001 - one tool's odd config never stops the others
                reports.append(Report(name, True, todo=[f"setup failed: {type(e).__name__}: {e}"]))
        return reports

    def manual(self) -> str:
        argv = self.server_argv()
        return "\n".join([
            "Set up Torsyn by hand in any coding tool:",
            "",
            "1. Add an MCP server (stdio) named torsyn:",
            f"   command: {argv[0]}",
            f"   args:    {' '.join(argv[1:])}",
            "   JSON form: " + json.dumps({"torsyn": {"command": argv[0], "args": argv[1:]}}),
            "",
            "2. If the tool runs hook commands (Claude Code's format: SessionStart, UserPromptSubmit, PreToolUse),",
            "   point them at:",
            *(f"   {event}: {self.hook_command(arg)}" for event, (arg, _, _) in HOOK_EVENTS.items()),
            "",
            "3. Add this to the tool's global instructions file (for example AGENTS.md):",
            "",
            INSTRUCTIONS_MD,
        ])


# ---------------------------------------------------------------- doctor

def doctor(start: Path | None = None, home: Path | None = None) -> tuple[bool, list[str]]:
    """Plain-words health check: is Torsyn installed, reachable, and switched on in each tool?"""
    from torsyn import __version__
    from torsyn.library import Library, find_project, home_dir

    py = sys.executable
    lines = [f"Torsyn {__version__}, Python {sys.version.split()[0]} at {py}"]
    ok = True

    def check(good: bool, text: str) -> None:
        nonlocal ok
        ok = ok and good
        lines.append(("[ok] " if good else "[!!] ") + text)

    env = {**os.environ, "PYTHONIOENCODING": "utf-8"}
    msgs = [{"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18"}},
            {"jsonrpc": "2.0", "id": 2, "method": "tools/list"}]
    try:
        p = subprocess.run([py, "-m", "torsyn", "mcp"], input="\n".join(map(json.dumps, msgs)) + "\n",
                           capture_output=True, text=True, timeout=30, env=env, cwd=str(start or Path.cwd()))
        tools = [t["name"] for line in p.stdout.splitlines() for t in json.loads(line).get("result", {}).get("tools", [])]
        check(len(tools) == 5, f"the MCP server starts and offers {len(tools)} tools")
    except Exception as e:  # noqa: BLE001
        check(False, f"the MCP server did not start: {e}")
    try:
        p = subprocess.run([py, "-m", "torsyn", "hook", "session-start"], input=json.dumps({"cwd": str(start or Path.cwd())}),
                           capture_output=True, text=True, timeout=30, env=env)
        check(p.returncode == 0 and "Torsyn is on" in p.stdout, "the hooks run")
    except Exception as e:  # noqa: BLE001
        check(False, f"the hooks did not run: {e}")

    s = Setup(home)
    h = s.home
    claude_settings = _read_json(h / ".claude" / "settings.json") or {}
    if (h / ".claude").is_dir() or shutil.which("claude"):
        on = MARKER in json.dumps(claude_settings.get("hooks", {}))
        check(on, "Claude Code: " + ("on for every project" if on else "not set up (run `torsyn setup`)"))
    codex_dir = Path(os.environ["CODEX_HOME"]) if os.environ.get("CODEX_HOME") else h / ".codex"
    if codex_dir.is_dir():
        cfg = (codex_dir / "config.toml").read_text(encoding="utf-8") if (codex_dir / "config.toml").exists() else ""
        on = "[mcp_servers.torsyn]" in cfg and MARKER in json.dumps(_read_json(codex_dir / "hooks.json") or {})
        check(on, "Codex: " + ("on (trust the hooks once with /hooks)" if on else "not set up (run `torsyn setup`)"))
    for name, cfg_path, key in (("OpenCode", h / ".config" / "opencode" / "opencode.json", "mcp"),
                                ("Cursor", h / ".cursor" / "mcp.json", "mcpServers"),
                                ("Gemini CLI", h / ".gemini" / "settings.json", "mcpServers")):
        if cfg_path.parent.is_dir():
            on = SERVER in ((_read_json(cfg_path) or {}).get(key) or {})
            check(on, f"{name}: " + ("on (memory and recording)" if on else "not set up (run `torsyn setup`)"))

    proj = find_project(start or Path.cwd())
    lines.append(f"Your personal lessons: {len(Library.personal().live())} (in {home_dir()})")
    if proj:
        lines.append(f"This project's lessons: {len(Library.load(proj).live())} (in {proj})")
    else:
        lines.append("This folder has no project lessons yet; they start when you teach the agent here.")
    return ok, lines
