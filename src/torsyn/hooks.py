"""Claude Code hook entry points: the parts of Torsyn a tool call cannot do.

Torsyn is agent-native. The chat agent decides what is a lesson and records it through the MCP server
(`torsyn mcp`); the hooks only
  * SessionStart: show the agent every lesson (an index within a budget) and how to record new ones,
  * UserPromptSubmit: a one-line reminder to record anything the user teaches,
  * PreToolUse: block tool calls that break an enforced check, and remind the agent of lessons whose
    triggers (files / commands it named when recording) match, once per session.
Hooks fail OPEN: any internal error is logged to .torsyn/errors.log and the agent continues untouched.
Enforcement is fully local: no network, no model call.
"""

from __future__ import annotations

import json
import os
import sys
import traceback
from pathlib import Path
from typing import Any

from torsyn import checks
from torsyn.library import TORSYN_DIR, Library, now_iso
from torsyn.llm import DISABLE_ENV
from torsyn.memory import Memory

CONFIG_FILE = "config.json"
# remind: the one-line reminder on every user message. index_chars: budget for the lesson index shown at
# session start. tool_inject_k: lessons shown before one tool call.
DEFAULT_CONFIG = {"remind": True, "index_chars": 4000, "tool_inject_k": 2}

# Agents follow stale instruction files over the code 90% of the time; one precedence sentence fixes most
# of it (arXiv 2610.30571). Every memory injection carries it.
PRECEDENCE = "If the repo's current state clearly contradicts a lesson, trust the repo and tell the user."


# ---------------------------------------------------------------- helpers

def find_root(payload: dict[str, Any]) -> Path | None:
    """Project root = nearest ancestor (of CLAUDE_PROJECT_DIR / cwd) holding a .torsyn dir."""
    starts = [os.environ.get("CLAUDE_PROJECT_DIR"), payload.get("cwd"), os.getcwd()]
    for s in starts:
        if not s:
            continue
        p = Path(s).resolve()
        for cand in (p, *p.parents):
            if (cand / TORSYN_DIR).is_dir():
                return cand
    return None


def load_config(root: Path) -> dict[str, Any]:
    cfg = dict(DEFAULT_CONFIG)
    path = root / TORSYN_DIR / CONFIG_FILE
    if path.exists():
        try:
            cfg.update(json.loads(path.read_text(encoding="utf-8")))
        except (OSError, ValueError):
            pass
    return cfg


def _log_error(root: Path | None, where: str) -> None:
    if root is None:
        return  # not a Torsyn project: never litter the cwd
    try:
        with open(root / TORSYN_DIR / "errors.log", "a", encoding="utf-8") as f:
            f.write(f"[{now_iso()}] {where}\n{traceback.format_exc()}\n")
    except OSError:
        pass


# ---------------------------------------------------------------- PreToolUse

def _is_proposal_file(tool_input: dict[str, Any]) -> bool:
    fp = str(tool_input.get("file_path") or "").replace("\\", "/")
    parts = fp.rsplit("/", 2)
    return len(parts) >= 2 and parts[-2] == TORSYN_DIR and parts[-1].startswith("proposal") and fp.endswith(".json")


def pre_tool_use(payload: dict[str, Any], root: Path) -> dict[str, Any] | None:
    tool = payload.get("tool_name", "")
    tool_input = payload.get("tool_input") or {}
    if _is_proposal_file(tool_input):
        return None  # the agent is recording a rule; its example cases must not trip existing rules
    lib = Library.load(root)
    blocks: list[str] = []
    warns: list[str] = []
    fired: list[tuple[str, str]] = []
    for rule in lib.enforced():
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

    if fired:
        mem = Memory(root)
        try:
            for rid, decision in fired:
                mem.log(rid, tool, decision, json.dumps(tool_input)[:500])
            mem.mark_used([rid for rid, _ in fired])
        finally:
            mem.close()

    if blocks:
        reason = (
            "Blocked by Torsyn: this repeats a mistake the team already corrected.\n"
            + "\n".join(blocks)
            + "\nDo it the corrected way. If you believe the rule is wrong here, explain why to the user "
            "instead of working around it; if the user agrees, change it with torsyn_record (supersede) or "
            "torsyn_retire."
        )
        out: dict[str, Any] = {
            "hookSpecificOutput": {
                "hookEventName": "PreToolUse",
                "permissionDecision": "deny",
                "permissionDecisionReason": reason,
            }
        }
        return out
    notes = []
    if warns:
        notes.append("Torsyn warning (team lessons this call may break):\n" + "\n".join(warns))
    lessons = just_in_time(payload, root, lib, tool, tool_input, exclude={rid for rid, _ in fired})
    if lessons:
        notes.append(lessons)
    if notes:
        return {"hookSpecificOutput": {"hookEventName": "PreToolUse", "additionalContext": "\n\n".join(notes)}}
    return None


def just_in_time(payload: dict[str, Any], root: Path, lib: Library, tool: str, tool_input: dict[str, Any],
                 exclude: set[str]) -> str:
    """Lessons that matter for THIS file or command, shown once per session right before the action."""
    cfg = load_config(root)
    sid = payload.get("session_id")
    # enforced rules speak for themselves when violated; don't remind about them on every call
    exclude = exclude | {r.id for r in lib.enforced()}
    mem = Memory(root)
    try:
        hits = mem.recall_for_tool(lib, tool, tool_input, k=int(cfg["tool_inject_k"]), session_id=sid, exclude=exclude)
        if hits:
            mem.mark_seen(sid, [h.rule.id for h in hits])
            mem.mark_used([h.rule.id for h in hits])
    finally:
        mem.close()
    if not hits:
        return ""
    lines = [f"- {h.rule.requirement} ({h.why})" for h in hits]
    what = "command" if tool == "Bash" else "file"
    return f"Torsyn: team lessons for this {what}:\n" + "\n".join(lines) + "\n" + PRECEDENCE


# ---------------------------------------------------------------- UserPromptSubmit

REMINDER = ("Torsyn: if this message corrects you or teaches something lasting (a rule, convention, preference or "
            "fact), record it with the torsyn_record tool after handling it.")


def user_prompt_submit(payload: dict[str, Any], root: Path) -> dict[str, Any] | None:
    """The agent judges whether the message is a lesson; this only keeps the habit alive in long sessions."""
    if not str(payload.get("prompt") or "").strip() or not load_config(root).get("remind", True):
        return None
    return {"hookSpecificOutput": {"hookEventName": "UserPromptSubmit", "additionalContext": REMINDER}}


# ---------------------------------------------------------------- SessionStart

HOW_TO_RECORD = (
    "When the user corrects you, states a rule, convention or preference, or asks you to remember something "
    "lasting, record it with the torsyn_record tool after handling their request; one-off instructions ('for now', "
    "'this time') are not lessons. To change or drop a lesson, use its id (torsyn_record supersede, torsyn_retire)."
)


def session_start(payload: dict[str, Any], root: Path) -> dict[str, Any] | None:
    """New, resumed, cleared or compacted context: show the agent every lesson and reset the
    once-per-session reminders."""
    cfg = load_config(root)
    lib = Library.load(root)
    mem = Memory(root)
    try:
        mem.reset_session(payload.get("session_id"))
        lines, omitted = mem.index_lines(lib, max_chars=int(cfg.get("index_chars", 4000)))
    finally:
        mem.close()
    n_enf = len(lib.enforced())
    out = [f"Torsyn is active in this repo: {len(lib.live())} team lessons, {n_enf} enforced (a tool call that "
           "breaks an enforced one is blocked)."]
    if lines:
        out.append("Follow these; judge for yourself which apply to the task. " + PRECEDENCE)
        out.extend(lines)
    if omitted:
        out.append(f"{omitted} more lessons are not listed: use torsyn_search with the topic when one might apply.")
    out.append(HOW_TO_RECORD)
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
        root = find_root(payload)
        if root is None:
            return 0
        handler = HANDLERS.get(event)
        if handler is None:
            return 0
        out = handler(payload, root)
        if out:
            sys.stdout.write(json.dumps(out))
    except Exception:  # noqa: BLE001 - fail open by design
        _log_error(root, f"hook {event}")
    return 0
