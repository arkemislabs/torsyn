"""Deterministic check engine.

A check spec decides, for one tool call, whether a rule is violated. It never calls a model,
so it is fast enough to run on every PreToolUse event. See docs/design.md for the DSL.
"""

from __future__ import annotations

import fnmatch
import json
import re
from dataclasses import dataclass
from functools import lru_cache
from typing import Any

VIOLATE = "violate"
COMPLY = "comply"
NA = "na"

FIELDS = ("command", "content", "old_content", "file_path", "any")
MAX_PATTERN = 500
MAX_INPUT = 200_000


class CheckSpecError(ValueError):
    """The check spec is malformed."""


@lru_cache(maxsize=1024)
def _compile(pattern: str) -> re.Pattern[str]:
    if len(pattern) > MAX_PATTERN:
        raise CheckSpecError(f"regex longer than {MAX_PATTERN} chars")
    try:
        return re.compile(pattern, re.MULTILINE)
    except re.error as e:
        raise CheckSpecError(f"bad regex (as received, after JSON decoding): {pattern}  -> {e}") from e


def extract_fields(tool_name: str, tool_input: dict[str, Any]) -> dict[str, str | None]:
    """Map a harness tool call onto Torsyn's virtual fields. A field the call doesn't carry is None and
    no regex is tested against it (a Bash call has no file_path; matching it as "" would let a negative
    lookahead in `unless` silently exempt every Bash call)."""
    ti = tool_input or {}
    fields: dict[str, str | None] = {f: None for f in FIELDS}
    if ti.get("file_path") is not None or ti.get("path") is not None:
        fields["file_path"] = str(ti.get("file_path") or ti.get("path") or "")
    if tool_name == "Bash":
        fields["command"] = str(ti.get("command") or "")
    elif tool_name == "Write":
        fields["content"] = str(ti.get("content") or "")
    elif tool_name == "Edit":
        fields["content"] = str(ti.get("new_string") or "")
        fields["old_content"] = str(ti.get("old_string") or "")
    elif tool_name == "MultiEdit":
        edits = ti.get("edits") or []
        fields["content"] = "\n".join(str(e.get("new_string") or "") for e in edits if isinstance(e, dict))
        fields["old_content"] = "\n".join(str(e.get("old_string") or "") for e in edits if isinstance(e, dict))
    else:
        if "content" in ti or "new_string" in ti:
            fields["content"] = str(ti.get("content") or ti.get("new_string") or "")
        if "command" in ti:
            fields["command"] = str(ti.get("command") or "")
    try:
        fields["any"] = json.dumps(ti, ensure_ascii=False, sort_keys=True)
    except (TypeError, ValueError):
        fields["any"] = str(ti)
    return {k: (v[:MAX_INPUT] if v is not None else None) for k, v in fields.items()}


def _norm_path(p: str) -> str:
    return p.replace("\\", "/")


def _path_matches(path: str, globs: list[str]) -> bool:
    path = _norm_path(path)
    for g in globs:
        g = _norm_path(g)
        # "**/" means zero or more dirs: "src/**/*.py" matches "src/x.py", "**/x" matches "x";
        # the "*/" prefix below also lets relative globs match absolute paths.
        candidates = {g, g.removeprefix("**/"), g.replace("/**/", "/")}
        for cand in candidates:
            if fnmatch.fnmatch(path, cand) or fnmatch.fnmatch(path, "*/" + cand):
                return True
    return False


def _any_hit(entries: list[dict[str, str]], fields: dict[str, str]) -> bool:
    for e in entries:
        field = e.get("field", "any")
        if field not in FIELDS:
            raise CheckSpecError(f"unknown field {field!r}")
        value = fields[field]
        if value is not None and _compile(e["regex"]).search(value):
            return True
    return False


def validate_spec(spec: dict[str, Any]) -> None:
    """Raise CheckSpecError if the spec can't be evaluated."""
    if not isinstance(spec, dict):
        raise CheckSpecError("spec must be an object")
    tools = spec.get("tools")
    if not tools or not isinstance(tools, list):
        raise CheckSpecError("spec.tools must be a non-empty list")
    match = spec.get("match")
    if not match or not isinstance(match, list):
        raise CheckSpecError("spec.match must be a non-empty list")
    for e in match + list(spec.get("unless") or []):
        if not isinstance(e, dict) or "regex" not in e:
            raise CheckSpecError("each match/unless entry needs a regex")
        if e.get("field", "any") not in FIELDS:
            raise CheckSpecError(f"unknown field {e.get('field')!r}")
        _compile(e["regex"])
    when = spec.get("when") or {}
    if "path_glob" in when and not isinstance(when["path_glob"], list):
        raise CheckSpecError("when.path_glob must be a list")


def evaluate(spec: dict[str, Any], tool_name: str, tool_input: dict[str, Any]) -> str:
    """Return VIOLATE, COMPLY or NA for one tool call."""
    if tool_name not in spec.get("tools", []):
        return NA
    fields = extract_fields(tool_name, tool_input)
    globs = (spec.get("when") or {}).get("path_glob") or []
    if globs and not _path_matches(fields["file_path"] or "", globs):
        return NA
    if not _any_hit(spec["match"], fields):
        return COMPLY
    if _any_hit(list(spec.get("unless") or []), fields):
        return COMPLY
    return VIOLATE


@dataclass
class CaseResult:
    case: dict[str, Any]
    got: str
    ok: bool


def run_cases(spec: dict[str, Any], cases: list[dict[str, Any]]) -> list[CaseResult]:
    out = []
    for c in cases:
        try:
            got = evaluate(spec, c.get("tool", ""), c.get("input") or {})
        except CheckSpecError as e:
            got = f"error: {e}"
        expect = c.get("expect")
        if expect == VIOLATE or str(got).startswith("error"):
            ok = got == expect
        else:
            # "comply", "na" and "ok" all mean "must not fire"; agents found the distinction pure busywork
            ok = got in (COMPLY, NA)
        out.append(CaseResult(c, got, ok))
    return out
