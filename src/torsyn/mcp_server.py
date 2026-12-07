"""Torsyn as an MCP server (stdio): the chat agent drives Torsyn with its own judgment.

The agent decides what is a lesson, records it (`torsyn_record`), finds lessons (`torsyn_search`,
`torsyn_list`, `torsyn_show`) and retires them (`torsyn_retire`). The hooks only do what a tool cannot:
block a tool call that breaks an enforced check, and remind the agent at the right moments.

Zero dependencies: newline-delimited JSON-RPC 2.0 on stdin/stdout, per the MCP stdio transport.
The server never exits on bad input; every problem goes back to the agent as text it can act on.
"""

from __future__ import annotations

import json
import os
import sys
import traceback
from pathlib import Path
from typing import Any, Callable

from torsyn import __version__
from torsyn.library import Library, find_project, home_dir, now_iso
from torsyn.record import CHECK_TOOLS, record, retire

PROTOCOLS = ("2025-06-18", "2025-03-26", "2024-11-05")

INSTRUCTIONS = (
    "Torsyn is the memory and immune system for coding agents here. If no Torsyn lesson list is in your context, "
    "call torsyn_list at the start of a task and follow the lessons that apply. When the user corrects you, "
    "states a rule, convention or preference, or asks you to remember something lasting, record it with "
    "torsyn_record after handling their request (one-off instructions such as 'for now' or 'this time' are not "
    "lessons); the user's own preferences for every project take scope 'personal'. Knowledge about the code is "
    "kind 'fact', a choice and why it was made is kind 'decision', and something that only holds for a while takes "
    "'until'. When a save shows an older lesson about the same thing, decide whether the new one replaces it "
    "(torsyn_retire with replaced_by) or ask the user. Use torsyn_search when you need "
    "a lesson that is not listed. "
    "Enforced checks block tool calls that repeat a corrected mistake."
)

_STR_LIST = {"type": "array", "items": {"type": "string"}}
_PATTERN = {
    "type": "object",
    "properties": {
        "field": {"type": "string", "enum": ["command", "content", "file_path", "old_content", "any"]},
        "regex": {"type": "string"},
    },
    "required": ["field", "regex"],
}
_RULE = {
    "type": "object",
    "properties": {
        "requirement": {"type": "string", "description": "One atomic rule or fact, in the user's words."},
        "kind": {"type": "string", "enum": ["rule", "fact", "decision"],
                 "description": "rule = how to act; fact = what is true about the code or setup; decision = a "
                                "choice that was made and why (put the why in rationale)."},
        "until": {"type": "string", "description": "Optional: when it stops applying, if the user said so "
                                                   "('for this sprint', 'until the migration ships'): a date like "
                                                   "2027-01-31 or a span like 14d, 6w, 3 months. It is then "
                                                   "dropped by itself."},
        "importance": {"type": "number", "description": "0.2 style, 0.5 convention, 1.0 security or data loss."},
        "rationale": {"type": "string", "description": "Why, if the user said."},
        "triggers": {
            "type": "object",
            "description": "Optional: files and commands where this matters. The lesson is then shown to "
                           "the agent right before such a tool call (once per session).",
            "properties": {
                "paths": {**_STR_LIST, "description": "Globs relative to the repo root, e.g. migrations/**, "
                                                      "**/*.tsx. **/ matches zero or more folders."},
                "commands": {**_STR_LIST, "description": "A command word or prefix, e.g. 'git push', 'npm'."},
            },
        },
        "keywords": {**_STR_LIST, "description": "Optional: other words people would search for (synonyms, "
                                                  "tools, task words) that the requirement doesn't say."},
        "check": {
            "type": "object",
            "description": "Only if a regex over a tool call can judge the rule; then it is ENFORCED (the tool "
                           "call is blocked). Facts and judgment calls get no check and are kept as memory.",
            "properties": {
                "tools": {"type": "array", "items": {"type": "string", "enum": list(CHECK_TOOLS)}},
                "path_glob": {**_STR_LIST, "description": "Optional: only fire for these files."},
                "match": {"type": "array", "items": _PATTERN, "description": "Any match = violation."},
                "unless": {"type": "array", "items": _PATTERN, "description": "Optional: any match = allowed."},
                "message": {"type": "string", "description": "What to do instead."},
                "mode": {"type": "string", "enum": ["block", "warn"]},
            },
            "required": ["tools", "match"],
        },
        "cases": {
            "type": "array",
            "description": "Required with a check: at least 2 expect 'violate' and 2 expect 'ok' (the right way, "
                           "or unrelated work that must not fire). Each case is a tool call: "
                           "{tool, command | file_path + content, expect}.",
            "items": {
                "type": "object",
                "properties": {
                    "tool": {"type": "string", "enum": list(CHECK_TOOLS)},
                    "command": {"type": "string"},
                    "file_path": {"type": "string"},
                    "content": {"type": "string"},
                    "old_content": {"type": "string"},
                    "expect": {"type": "string", "enum": ["violate", "ok", "comply", "na"]},
                },
                "required": ["tool", "expect"],
            },
        },
    },
    "required": ["requirement"],
}

RECORD_DESCRIPTION = """Save what the user taught you so every future agent in this repo follows it. Call it after \
handling the user's request whenever they correct you, state a rule, convention or preference, or ask you to \
remember something lasting. Not for one-off instructions ("for now", "this time", "just here").

One atomic rule per item; one message may hold several. A rule without a check is kept as memory (shown to \
agents, never blocks). If the rule is checkable from a tool call, add a check and cases: the check is tested on \
its cases before saving, and enforced afterwards. Enforce the checkable part of a mixed rule and keep the rest \
as memory. A tool call violates when any "match" pattern hits and no "unless" pattern hits; match and unless may \
use different fields (e.g. match content, unless file_path), and path_glob limits which files the check sees. \
Regexes are Python re.search on the raw text, case-sensitive; (?i) and (?m) work; ^ and $ mean start/end of \
the whole text unless (?m). Fields: command = the Bash command; content = text being written (Write, or only \
the new text of an Edit: Edit cases put it in content too); file_path = target file; old_content = text an Edit \
replaces; any = whole tool input. Catch common variants (flag order, long flags, other routes to the same \
mistake; Claude Code commits with -m "$(cat <<'EOF' ...)") without matching unrelated work.

If a listed rule says the same thing or the opposite, use decision "supersede" with its id. If the result says \
NOT SAVED, fix the regex or the cases (never weaken the rule) and call again; dry_run tests without saving. \
Then tell the user in one line what you recorded."""

_PROJECT_DIR = {"type": "string", "description": "Absolute path of the folder you are working in (recommended)."}

TOOLS: list[dict[str, Any]] = [
    {
        "name": "torsyn_record",
        "description": RECORD_DESCRIPTION,
        "inputSchema": {
            "type": "object",
            "properties": {
                "rules": {"type": "array", "items": _RULE, "minItems": 1},
                "decision": {"type": "string", "enum": ["add", "supersede"], "default": "add"},
                "target_rule_id": {"type": "string", "description": "With supersede: the rule this replaces."},
                "scope": {"type": "string", "enum": ["project", "personal"],
                          "description": "project (default inside a repo): saved in the repo, shared with the team. "
                                         "personal: the user's own preference, applies in every project."},
                "correction": {"type": "string", "description": "The user's words, quoted (kept as the source)."},
                "dry_run": {"type": "boolean", "description": "Validate and show the checks; save nothing."},
                "project_dir": _PROJECT_DIR,
            },
            "required": ["rules"],
        },
    },
    {
        "name": "torsyn_list",
        "description": "The lessons for this project and the user's personal ones, with ids. Call it at the start of "
                       "a task if no Torsyn lesson list is in your context yet. all=true lists every lesson.",
        "inputSchema": {"type": "object", "properties": {"all": {"type": "boolean"}, "project_dir": _PROJECT_DIR}},
        "annotations": {"readOnlyHint": True},
    },
    {
        "name": "torsyn_search",
        "description": "Find lessons about a topic. Use several words and synonyms (e.g. "
                       "'database migration schema alembic'). You judge which results apply.",
        "inputSchema": {
            "type": "object",
            "properties": {"query": {"type": "string"}, "k": {"type": "integer", "minimum": 1, "maximum": 30},
                           "project_dir": _PROJECT_DIR},
            "required": ["query"],
        },
        "annotations": {"readOnlyHint": True},
    },
    {
        "name": "torsyn_show",
        "description": "Show one lesson in full: its check, test cases, triggers, where it came from, and the "
                       "older versions it replaced.",
        "inputSchema": {"type": "object", "properties": {"id": {"type": "string"}, "project_dir": _PROJECT_DIR},
                        "required": ["id"]},
        "annotations": {"readOnlyHint": True},
    },
    {
        "name": "torsyn_retire",
        "description": "Turn a lesson off (kept as history). When the user says it is wrong or no longer "
                       "applies, or a newer lesson replaces it (pass replaced_by). To reword a lesson, use "
                       "torsyn_record with decision 'supersede' instead.",
        "inputSchema": {
            "type": "object",
            "properties": {"id": {"type": "string"}, "reason": {"type": "string"},
                           "replaced_by": {"type": "string", "description": "Optional: the id of the newer lesson "
                                                                            "that replaces this one (kept as history)."},
                           "project_dir": _PROJECT_DIR},
            "required": ["id"],
        },
        "annotations": {"destructiveHint": True},
    },
]


class Server:
    def __init__(self, root: Path | None = None):
        self.fixed_root = root

    # ---------------------------------------------------------------- helpers
    def start(self, args: dict[str, Any] | None = None) -> Path:
        """The folder the agent works in: the tool's project_dir, else the server's --root, else the
        project dir the client exported, else the server's working directory."""
        given = str((args or {}).get("project_dir") or "").strip()
        if given and Path(given).is_dir():
            return Path(given)
        if self.fixed_root is not None:
            return self.fixed_root
        env = os.environ.get("CLAUDE_PROJECT_DIR")
        return Path(env) if env and Path(env).is_dir() else Path(os.getcwd())

    def project(self, args: dict[str, Any] | None = None) -> Path | None:
        return find_project(self.start(args))

    def _log(self, where: str) -> None:
        try:
            d = home_dir()
            d.mkdir(parents=True, exist_ok=True)
            with open(d / "errors.log", "a", encoding="utf-8") as f:
                f.write(f"[{now_iso()}] mcp {where}\n{traceback.format_exc()}\n")
        except Exception:  # noqa: BLE001
            pass

    # ---------------------------------------------------------------- tools
    def tool_record(self, args: dict[str, Any]) -> tuple[str, bool]:
        out = record(self.start(args), args, dry_run=bool(args.get("dry_run")))
        return out.text, not out.ok

    def tool_search(self, args: dict[str, Any]) -> tuple[str, bool]:
        from torsyn.memory import Memory, rule_line

        query = str(args.get("query") or "").strip()
        if not query:
            return "query is empty: pass a few words about the topic.", True
        try:
            k = min(max(int(args.get("k") or 8), 1), 30)
        except (TypeError, ValueError):
            k = 8
        root = self.project(args)
        lib = Library.view(root)
        mem = Memory(root)
        try:
            hits = mem.search(lib, query, k=k)
        finally:
            mem.close()
        if not hits:
            return f"No lesson mentions any of those words ({len(lib.live())} lessons in total). Try synonyms, " \
                   "or torsyn_list to see them all.", False
        return "\n".join(rule_line(h.rule) for h in hits), False

    def tool_list(self, args: dict[str, Any]) -> tuple[str, bool]:
        from torsyn.hooks import PRECEDENCE, load_config
        from torsyn.memory import Memory

        root = self.project(args)
        lib = Library.view(root)
        cfg = load_config(root)
        budget = 10**7 if args.get("all") else int(cfg.get("index_chars", 4000))
        mem = Memory(root)
        try:
            lines, omitted = mem.profile(lib, max_chars=budget, stale_days=float(cfg.get("stale_days", 180)))
        finally:
            mem.close()
        if not lines:
            return "No lessons yet. Record one with torsyn_record when the user teaches you something lasting.", False
        tail = [f"{omitted} more: torsyn_search finds them, or torsyn_list with all=true."] if omitted else []
        return "\n".join(["Follow these; judge which apply. " + PRECEDENCE, *lines, *tail]), False

    def tool_show(self, args: dict[str, Any]) -> tuple[str, bool]:
        lib = Library.view(self.project(args))
        rule = lib.get(str(args.get("id") or "").strip())
        if rule is None:
            return f"No rule {args.get('id')!r}. torsyn_list shows the ids.", True
        data = rule.to_dict()
        older = lib.history(rule.id)
        if older:
            data["older_versions"] = [{"id": r.id, "requirement": r.requirement, "from": r.valid_from,
                                       "until": r.invalid_at, "quote": (r.source or {}).get("quote", "")}
                                      for r in older]
        return json.dumps(data, indent=2, ensure_ascii=False), False

    def tool_retire(self, args: dict[str, Any]) -> tuple[str, bool]:
        out = retire(self.start(args), str(args.get("id") or ""), str(args.get("reason") or ""),
                     str(args.get("replaced_by") or ""))
        return out.text, not out.ok

    HANDLERS: dict[str, str] = {
        "torsyn_record": "tool_record",
        "torsyn_search": "tool_search",
        "torsyn_list": "tool_list",
        "torsyn_show": "tool_show",
        "torsyn_retire": "tool_retire",
    }

    # ---------------------------------------------------------------- protocol
    def handle(self, msg: Any) -> dict[str, Any] | None:
        """One JSON-RPC message in, one response out (None for notifications)."""
        if not isinstance(msg, dict) or msg.get("jsonrpc") != "2.0" or not isinstance(msg.get("method"), str):
            if isinstance(msg, dict) and "id" in msg and "method" not in msg:
                return None  # a response to a request we never send: ignore
            return _error(msg.get("id") if isinstance(msg, dict) else None, -32600, "invalid request")
        method, mid, params = msg["method"], msg.get("id"), msg.get("params") or {}
        is_note = "id" not in msg
        try:
            result = self.dispatch(method, params if isinstance(params, dict) else {})
        except _RpcError as e:
            return None if is_note else _error(mid, e.code, e.message)
        except Exception as e:  # noqa: BLE001 - never die on one bad request
            self._log(method)
            return None if is_note else _error(mid, -32603, f"internal error: {e}")
        if is_note:
            return None
        return {"jsonrpc": "2.0", "id": mid, "result": result}

    def dispatch(self, method: str, params: dict[str, Any]) -> Any:
        if method == "initialize":
            asked = str(params.get("protocolVersion") or "")
            return {
                "protocolVersion": asked if asked in PROTOCOLS else PROTOCOLS[0],
                "capabilities": {"tools": {"listChanged": False}},
                "serverInfo": {"name": "torsyn", "version": __version__},
                "instructions": INSTRUCTIONS,
            }
        if method == "ping":
            return {}
        if method.startswith("notifications/"):
            return None
        if method == "tools/list":
            return {"tools": TOOLS}
        if method == "tools/call":
            name = params.get("name")
            handler: Callable[[dict[str, Any]], tuple[str, bool]] | None = (
                getattr(self, self.HANDLERS[name]) if name in self.HANDLERS else None)
            if handler is None:
                raise _RpcError(-32602, f"unknown tool {name!r}")
            args = params.get("arguments") or {}
            if not isinstance(args, dict):
                return _text("arguments must be an object.", True)
            try:
                text, is_error = handler(args)
            except Exception as e:  # noqa: BLE001 - the agent gets the error, the server stays up
                self._log(f"tools/call {name}")
                return _text(f"Torsyn error in {name}: {type(e).__name__}: {e}. Nothing was changed by the "
                             "failing step; check the arguments and try again.", True)
            return _text(text, is_error)
        if method in ("resources/list", "prompts/list"):
            return {method.split("/")[0]: []}
        raise _RpcError(-32601, f"method not found: {method}")


class _RpcError(Exception):
    def __init__(self, code: int, message: str):
        super().__init__(message)
        self.code, self.message = code, message


def _error(mid: Any, code: int, message: str) -> dict[str, Any]:
    return {"jsonrpc": "2.0", "id": mid, "error": {"code": code, "message": message}}


def _text(text: str, is_error: bool = False) -> dict[str, Any]:
    return {"content": [{"type": "text", "text": text}], "isError": is_error}


def serve(root: Path | None = None, stdin: Any = None, stdout: Any = None) -> int:
    """Read messages until stdin closes. Bytes in, bytes out: no platform newline translation."""
    server = Server(root)
    inp = stdin or sys.stdin.buffer
    out = stdout or sys.stdout.buffer
    for raw in inp:
        line = raw.decode("utf-8", "replace").strip().lstrip("﻿") if isinstance(raw, bytes) else raw.strip()
        if not line:
            continue
        try:
            msg = json.loads(line)
        except ValueError:
            reply: Any = _error(None, -32700, "parse error")
        else:
            if isinstance(msg, list):  # batch (2025-03-26)
                reply = [r for r in (server.handle(m) for m in msg) if r is not None] or None
            else:
                reply = server.handle(msg)
        if reply is not None:
            data = json.dumps(reply, ensure_ascii=False).encode("utf-8") + b"\n"
            if hasattr(out, "write"):
                out.write(data)
                out.flush()
    return 0
