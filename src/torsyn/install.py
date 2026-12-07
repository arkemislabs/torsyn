"""`torsyn init`: create .torsyn/, register the MCP server and wire the hooks into Claude Code (idempotent).

* .mcp.json: the `torsyn` MCP server the chat agent uses to record and find lessons.
* .claude/settings(.local).json: the hooks, plus approval of that server and its tools, so recording a
  lesson never stops the agent with a permission prompt (the tools only touch .torsyn/).
"""

from __future__ import annotations

import json
import sys
from pathlib import Path
from typing import Any

from torsyn.library import TORSYN_DIR, Library

MARKER = "-m torsyn hook"
EVENTS = {
    "PreToolUse": ("pre-tool-use", "Bash|Edit|Write|MultiEdit"),
    "UserPromptSubmit": ("user-prompt-submit", None),
    "SessionStart": ("session-start", None),
}


def _command(event_arg: str, shared: bool) -> str:
    py = "python" if shared else f'"{sys.executable}"'
    return f"{py} {MARKER} {event_arg}"


def _strip_ours(entries: list[dict[str, Any]]) -> list[dict[str, Any]]:
    kept = []
    for entry in entries:
        hooks = [h for h in entry.get("hooks", []) if MARKER not in str(h.get("command", ""))]
        if hooks:
            kept.append({**entry, "hooks": hooks})
    return kept


def settings_path(root: Path, shared: bool) -> Path:
    return root / ".claude" / ("settings.json" if shared else "settings.local.json")


def _read(path: Path) -> dict[str, Any]:
    if not path.exists():
        return {}
    text = path.read_text(encoding="utf-8").strip()
    return json.loads(text) if text else {}


def _write(path: Path, data: dict[str, Any]) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(data, indent=2) + "\n", encoding="utf-8")


SERVER = "torsyn"
TOOL_PERMISSION = "mcp__torsyn"


def mcp_path(root: Path) -> Path:
    return root / ".mcp.json"


def install_mcp(root: Path, shared: bool = False) -> Path:
    path = mcp_path(root)
    data = _read(path)
    servers = data.setdefault("mcpServers", {})
    servers[SERVER] = {
        "type": "stdio",
        "command": "python" if shared else sys.executable,
        "args": ["-m", "torsyn", "mcp"],
    }
    _write(path, data)
    return path


def _approve(data: dict[str, Any]) -> None:
    enabled = data.setdefault("enabledMcpjsonServers", [])
    if SERVER not in enabled:
        enabled.append(SERVER)
    allow = data.setdefault("permissions", {}).setdefault("allow", [])
    if TOOL_PERMISSION not in allow:
        allow.append(TOOL_PERMISSION)


def _unapprove(data: dict[str, Any]) -> None:
    if SERVER in data.get("enabledMcpjsonServers", []):
        data["enabledMcpjsonServers"].remove(SERVER)
        if not data["enabledMcpjsonServers"]:
            del data["enabledMcpjsonServers"]
    perms = data.get("permissions", {})
    if TOOL_PERMISSION in perms.get("allow", []):
        perms["allow"].remove(TOOL_PERMISSION)
        if not perms["allow"]:
            del perms["allow"]
        if not perms:
            del data["permissions"]


def install_hooks(root: Path, shared: bool = False) -> Path:
    path = settings_path(root, shared)
    data = _read(path)
    hooks = data.setdefault("hooks", {})
    for event, (arg, matcher) in EVENTS.items():
        entries = _strip_ours(hooks.get(event, []))
        entry: dict[str, Any] = {"hooks": [{"type": "command", "command": _command(arg, shared), "timeout": 10}]}
        if matcher:
            entry["matcher"] = matcher
        entries.append(entry)
        hooks[event] = entries
    _approve(data)
    _write(path, data)
    return path


def uninstall_hooks(root: Path) -> list[Path]:
    changed = []
    for shared in (False, True):
        path = settings_path(root, shared)
        if not path.exists():
            continue
        data = _read(path)
        hooks = data.get("hooks", {})
        for event in list(hooks):
            entries = _strip_ours(hooks[event])
            if entries:
                hooks[event] = entries
            else:
                del hooks[event]
        if not hooks:
            data.pop("hooks", None)
        _unapprove(data)
        _write(path, data)
        changed.append(path)
    mp = mcp_path(root)
    if mp.exists():
        data = _read(mp)
        if data.get("mcpServers", {}).pop(SERVER, None) is not None:
            if not data["mcpServers"]:
                del data["mcpServers"]
            if data:
                _write(mp, data)
            else:
                mp.unlink()
            changed.append(mp)
    return changed


def user_level_on(home: Path | None = None) -> bool:
    """`torsyn setup` already switched Torsyn on for every project of this user."""
    path = (home or Path.home()) / ".claude" / "settings.json"
    try:
        return MARKER in path.read_text(encoding="utf-8")
    except OSError:
        return False


def init(root: Path, shared: bool = False, home: Path | None = None) -> list[str]:
    root = root.resolve()
    notes = []
    tdir = root / TORSYN_DIR
    tdir.mkdir(exist_ok=True)
    lib = Library.load(root)
    if not lib.path.exists():
        lib.save()
        notes.append(f"created {lib.path.relative_to(root)} (commit this: it is the team's shared library)")
    gi = tdir / ".gitignore"
    if not gi.exists():
        gi.write_text("state.sqlite*\nerrors.log\nconfig.json\nproposal*.json\n", encoding="utf-8")
        notes.append(f"created {gi.relative_to(root)}")
    if not shared and user_level_on(home):
        notes.append("Torsyn is already on for all your projects (torsyn setup), so no project hooks were added")
        return notes
    path = install_hooks(root, shared)
    notes.append(f"hooks installed in {path.relative_to(root)}")
    mp = install_mcp(root, shared)
    notes.append(f"MCP server registered in {mp.relative_to(root)}"
                 + ("" if shared else " (uses this machine's Python; run init --shared for a portable one)"))
    return notes
