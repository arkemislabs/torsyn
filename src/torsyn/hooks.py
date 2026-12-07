"""Hook entry points (Claude Code and Codex share this format): the parts of Torsyn a tool call cannot do.

Torsyn is agent-native. The chat agent decides what is a lesson and records it through the MCP server
(`torsyn mcp`); the hooks only
  * SessionStart: show the agent every lesson (an index within a budget) and how to record new ones,
  * UserPromptSubmit: a one-line reminder to record anything the user teaches,
  * PreToolUse: block tool calls that break an enforced check, and remind the agent of lessons whose
    triggers (files / commands it named when recording) match, once per session.
Lessons come from the project's library (if the folder has one) plus the personal library in ~/.torsyn,
so hooks installed once for the user work in every folder.
Hooks fail OPEN: any internal error is logged to errors.log and the agent continues untouched.
Enforcement is fully local: no network, no model call.
"""

from __future__ import annotations

import json
import os
import re
import sys
import traceback
from pathlib import Path
from typing import Any

from torsyn import checks
from torsyn.library import PERSONAL, TORSYN_DIR, Library, find_project, home_dir, now_iso
from torsyn.llm import DISABLE_ENV
from torsyn.memory import Memory

CONFIG_FILE = "config.json"
# remind: the one-line reminder on every user message. index_chars: budget for the lesson index shown at
# session start. tool_inject_k: lessons shown before one tool call.
DEFAULT_CONFIG = {"remind": True, "index_chars": 4000, "tool_inject_k": 2, "stale_days": 180}

# Agents follow stale instruction files over the code 90% of the time; one precedence sentence fixes most
# of it (arXiv 2610.30571). Every memory injection carries it.
PRECEDENCE = "If the repo's current state clearly contradicts a lesson, trust the repo and tell the user."


# ---------------------------------------------------------------- helpers

def work_dir(payload: dict[str, Any]) -> Path | None:
    for s in (payload.get("cwd"), os.environ.get("CLAUDE_PROJECT_DIR"), os.getcwd()):
        if s:
            return Path(s)
    return None


def find_root(payload: dict[str, Any]) -> Path | None:
    """The project (nearest folder holding a .torsyn/) the agent works in, or None."""
    # the folder the tool reports wins over the hook process's own working directory
    for s in (os.environ.get("CLAUDE_PROJECT_DIR"), payload.get("cwd") or os.getcwd()):
        root = find_project(s)
        if root is not None:
            return root
    return None


def state_dir(root: Path | None) -> Path:
    return root / TORSYN_DIR if root is not None else home_dir()


def load_config(root: Path | None) -> dict[str, Any]:
    """Defaults, then the personal config, then the project's."""
    cfg = dict(DEFAULT_CONFIG)
    for d in (home_dir(), state_dir(root) if root is not None else None):
        path = d / CONFIG_FILE if d is not None else None
        if path is not None and path.exists():
            try:
                cfg.update(json.loads(path.read_text(encoding="utf-8")))
            except (OSError, ValueError):
                pass
    return cfg


def _log_error(root: Path | None, where: str) -> None:
    try:
        d = state_dir(root)
        d.mkdir(parents=True, exist_ok=True)
        with open(d / "errors.log", "a", encoding="utf-8") as f:
            f.write(f"[{now_iso()}] {where}\n{traceback.format_exc()}\n")
    except OSError:
        pass


# ---------------------------------------------------------------- tool calls from any harness

_PATCH_FILE = re.compile(r"^\*\*\* (Add|Update|Delete) File: (.+?)\s*$")


def tool_calls(tool: str, tool_input: dict[str, Any]) -> list[tuple[str, dict[str, Any]]]:
    """Normalize one harness tool call into Torsyn's (Bash / Write / Edit) calls. Codex edits files with
    one `apply_patch` call that can touch several files; each file becomes its own Write or Edit."""
    ti = tool_input if isinstance(tool_input, dict) else {}
    if tool in ("exec_command", "shell", "local_shell", "shell_command"):
        cmd = ti.get("command", ti.get("cmd", ""))
        return [("Bash", {"command": " ".join(map(str, cmd)) if isinstance(cmd, list) else str(cmd or "")})]
    if tool != "apply_patch":
        return [(tool, ti)]
    patch = str(ti.get("command") or ti.get("input") or ti.get("patch") or "")
    calls: list[tuple[str, dict[str, Any]]] = []
    cur: tuple[str, str] | None = None
    added: list[str] = []
    removed: list[str] = []

    def flush() -> None:
        if cur is None:
            return
        kind, path = cur
        if kind == "Add":
            calls.append(("Write", {"file_path": path, "content": "\n".join(added)}))
        else:
            calls.append(("Edit", {"file_path": path, "old_string": "\n".join(removed), "new_string": "\n".join(added)}))

    for line in patch.splitlines():
        m = _PATCH_FILE.match(line)
        if m:
            flush()
            cur, added, removed = (m.group(1), m.group(2)), [], []
        elif cur is not None and line.startswith("+"):
            added.append(line[1:])
        elif cur is not None and line.startswith("-"):
            removed.append(line[1:])
    flush()
    return calls or [("Edit", {"file_path": "", "old_string": "", "new_string": patch})]


# ---------------------------------------------------------------- PreToolUse

def _is_proposal_file(tool_input: dict[str, Any]) -> bool:
    fp = str(tool_input.get("file_path") or "").replace("\\", "/")
    parts = fp.rsplit("/", 2)
    return len(parts) >= 2 and parts[-2] == TORSYN_DIR and parts[-1].startswith("proposal") and fp.endswith(".json")


def pre_tool_use(payload: dict[str, Any], root: Path | None) -> dict[str, Any] | None:
    raw_tool = payload.get("tool_name", "")
    raw_input = payload.get("tool_input") or {}
    calls = [(t, ti) for t, ti in tool_calls(raw_tool, raw_input) if not _is_proposal_file(ti)]
    if not calls:
        return None  # the agent is recording a rule; its example cases must not trip existing rules
    lib = Library.view(root)
    blocks: list[str] = []
    warns: list[str] = []
    fired: list[tuple[str, str]] = []
    for rule in lib.enforced():
        for tool, tool_input in calls:
            try:
                result = checks.evaluate(rule.check or {}, tool, tool_input)
            except checks.CheckSpecError:
                continue  # a broken check never blocks ("unknown" is not a violation)
            if result != checks.VIOLATE:
                continue
            msg = (rule.check or {}).get("message", "")
            line = f"[{rule.id}] {rule.requirement}" + (f" {msg}" if msg and msg not in rule.requirement else "")
            (blocks if rule.mode == "block" else warns).append(line)
            fired.append((rule.id, "deny" if rule.mode == "block" else "warn"))
            break

    if fired:
        mem = Memory(root)
        try:
            for rid, decision in fired:
                mem.log(rid, raw_tool, decision, json.dumps(raw_input)[:500])
            mem.mark_used([rid for rid, _ in fired])
        finally:
            mem.close()

    if blocks:
        reason = (
            "Blocked by Torsyn: this repeats a mistake that was already corrected.\n"
            + "\n".join(blocks)
            + "\nDo it the corrected way. If you believe the rule is wrong here, explain why to the user "
            "instead of working around it; if the user agrees, change it with torsyn_record (supersede) or "
            "torsyn_retire."
        )
        return {
            "hookSpecificOutput": {
                "hookEventName": "PreToolUse",
                "permissionDecision": "deny",
                "permissionDecisionReason": reason,
            }
        }
    notes = []
    if warns:
        notes.append("Torsyn warning (lessons this call may break):\n" + "\n".join(warns))
    lessons = just_in_time(payload, root, lib, calls, exclude={rid for rid, _ in fired})
    if lessons:
        notes.append(lessons)
    if notes:
        return {"hookSpecificOutput": {"hookEventName": "PreToolUse", "additionalContext": "\n\n".join(notes)}}
    return None


def just_in_time(payload: dict[str, Any], root: Path | None, lib: Library, calls: list[tuple[str, dict[str, Any]]],
                 exclude: set[str]) -> str:
    """Lessons that matter for THIS file or command, shown once per session right before the action."""
    cfg = load_config(root)
    sid = payload.get("session_id")
    # enforced rules speak for themselves when violated; don't remind about them on every call
    exclude = exclude | {r.id for r in lib.enforced()}
    k = int(cfg["tool_inject_k"])
    mem = Memory(root)
    hits = []
    try:
        for tool, tool_input in calls:
            for h in mem.recall_for_tool(lib, tool, tool_input, k=k, session_id=sid, exclude=exclude):
                if len(hits) < k and h.rule.id not in {x.rule.id for x in hits}:
                    hits.append(h)
        if hits:
            mem.mark_seen(sid, [h.rule.id for h in hits])
            mem.mark_used([h.rule.id for h in hits])
    finally:
        mem.close()
    if not hits:
        return ""
    lines = [f"- {h.rule.requirement} ({h.why})" for h in hits]
    what = "command" if calls[0][0] == "Bash" else "file"
    return f"Torsyn: lessons for this {what}:\n" + "\n".join(lines) + "\n" + PRECEDENCE


# ---------------------------------------------------------------- UserPromptSubmit

REMINDER = ("Torsyn: if this message corrects you or teaches something lasting (a rule, convention, preference or "
            "fact), record it with the torsyn_record tool after handling it.")


def user_prompt_submit(payload: dict[str, Any], root: Path | None) -> dict[str, Any] | None:
    """The agent judges whether the message is a lesson; this only keeps the habit alive in long sessions."""
    if not str(payload.get("prompt") or "").strip() or not load_config(root).get("remind", True):
        return None
    return {"hookSpecificOutput": {"hookEventName": "UserPromptSubmit", "additionalContext": REMINDER}}


# ---------------------------------------------------------------- SessionStart

HOW_TO_RECORD = (
    "When the user corrects you, states a rule, convention or preference, or asks you to remember something "
    "lasting, record it with the torsyn_record tool after handling their request; one-off instructions ('for now', "
    "'this time') are not lessons. Lessons about this project go to the project (shared with the team); the user's "
    "own preferences for all projects take scope \"personal\". Knowledge about the code is kind \"fact\"; a "
    "choice and why it was made is kind \"decision\"; something that only holds for a while takes \"until\". "
    "To change or drop a lesson, use its id (torsyn_record supersede, torsyn_retire)."
)


def session_start(payload: dict[str, Any], root: Path | None) -> dict[str, Any] | None:
    """New, resumed, cleared or compacted context: show the agent every lesson and reset the
    once-per-session reminders."""
    cfg = load_config(root)
    lib = Library.view(root)
    mem = Memory(root)
    try:
        mem.reset_session(payload.get("session_id"))
        lines, omitted = mem.profile(lib, max_chars=int(cfg.get("index_chars", 4000)),
                                     stale_days=float(cfg.get("stale_days", 180)))
    finally:
        mem.close()
    live = lib.live()
    n_personal = sum(1 for r in live if r.scope == PERSONAL)
    out = [f"Torsyn is on: {len(live) - n_personal} project lessons, {n_personal} personal, "
           f"{len(lib.enforced())} enforced (a tool call that breaks an enforced one is blocked)."]
    if lines:
        out.append("Follow these; judge for yourself which apply to the task. " + PRECEDENCE)
        out.extend(lines)
    if omitted:
        out.append(f"{omitted} more lessons are not listed: use torsyn_search with the topic when one might apply.")
    out.append(HOW_TO_RECORD)
    wd = work_dir(payload)
    if wd is not None:
        out.append(f"Pass project_dir \"{wd.as_posix()}\" to Torsyn tools.")
    return {"hookSpecificOutput": {"hookEventName": "SessionStart", "additionalContext": "\n".join(out)}}


HANDLERS = {
    "pre-tool-use": pre_tool_use,
    "user-prompt-submit": user_prompt_submit,
    "session-start": session_start,
}


def run(event: str, stdin_text: str | None = None) -> int:
    """Entry point used by `python -m torsyn hook <event>`. Always exits 0 (fail open)."""
    root: Path | None = None
    if os.environ.get(DISABLE_ENV):
        return 0  # we are inside Torsyn's own compile call: never recurse
    try:
        raw = sys.stdin.read() if stdin_text is None else stdin_text
        payload = json.loads((raw or "{}").lstrip("﻿"))  # Windows shells may prepend a BOM
        if not isinstance(payload, dict):
            return 0
        root = find_root(payload)
        handler = HANDLERS.get(event)
        if handler is None:
            return 0
        out = handler(payload, root)
        if out:
            sys.stdout.write(json.dumps(out))
    except Exception:  # noqa: BLE001 - fail open by design
        _log_error(root, f"hook {event}")
    return 0
