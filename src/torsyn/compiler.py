"""Compile a human correction into an antibody (enforced check) or a guidance memory.

Pipeline (after TellOnce, arXiv 2606.13174):
  1. Resolve the correction against similar existing rules: add / revise / supersede /
     temporary / reject / unclear.
  2. Rewrite it as atomic rules. Enforceable ones get a deterministic check spec plus labeled
     cases (violate / comply / na).
  3. Validate: every case must pass through the real checker, AND a blind reviewer (who never
     sees the check) must label the cases the same way. Up to 3 revision rounds.
  4. Rules that never validate are kept as guidance memories. The compiler must not weaken a
     rule just to make it checkable.
"""

from __future__ import annotations

import json
import re
from dataclasses import dataclass, field
from typing import Any

from torsyn import checks
from torsyn.library import ACTIVE, GUIDANCE, Library, Rule, new_id, now_iso
from torsyn.llm import LLM
from torsyn.memory import Memory

MAX_ROUNDS = 3

# ---------------------------------------------------------------- schemas

_FIELD_ENUM = list(checks.FIELDS)
_EXPECT_ENUM = [checks.VIOLATE, checks.COMPLY, checks.NA]

_PATTERN = {
    "type": "object",
    "properties": {"field": {"type": "string", "enum": _FIELD_ENUM}, "regex": {"type": "string"}},
    "required": ["field", "regex"],
    "additionalProperties": False,
}

_CASE = {
    "type": "object",
    "properties": {
        "tool": {"type": "string", "enum": ["Bash", "Write", "Edit"]},
        "command": {"type": "string"},
        "file_path": {"type": "string"},
        "content": {"type": "string"},
        "expect": {"type": "string", "enum": _EXPECT_ENUM},
        "why": {"type": "string"},
    },
    "required": ["tool", "command", "file_path", "content", "expect", "why"],
    "additionalProperties": False,
}

COMPILE_SCHEMA = {
    "type": "object",
    "properties": {
        "decision": {"type": "string", "enum": ["add", "revise", "supersede", "temporary", "reject", "unclear"]},
        "target_rule_id": {"type": "string"},
        "reason": {"type": "string"},
        "rules": {
            "type": "array",
            "items": {
                "type": "object",
                "properties": {
                    "requirement": {"type": "string"},
                    "rationale": {"type": "string"},
                    "scope": {"type": "string"},
                    "kind": {"type": "string", "enum": ["rule", "fact"]},
                    "importance": {"type": "number"},
                    "enforceable": {"type": "boolean"},
                    "check": {
                        "type": "object",
                        "properties": {
                            "tools": {"type": "array", "items": {"type": "string", "enum": ["Bash", "Write", "Edit", "MultiEdit"]}},
                            "path_glob": {"type": "array", "items": {"type": "string"}},
                            "match": {"type": "array", "items": _PATTERN},
                            "unless": {"type": "array", "items": _PATTERN},
                            "message": {"type": "string"},
                        },
                        "required": ["tools", "path_glob", "match", "unless", "message"],
                        "additionalProperties": False,
                    },
                    "cases": {"type": "array", "items": _CASE},
                },
                "required": ["requirement", "rationale", "scope", "kind", "importance", "enforceable", "check", "cases"],
                "additionalProperties": False,
            },
        },
    },
    "required": ["decision", "target_rule_id", "reason", "rules"],
    "additionalProperties": False,
}

REVIEW_SCHEMA = {
    "type": "object",
    "properties": {
        "labels": {
            "type": "array",
            "items": {
                "type": "object",
                "properties": {
                    "index": {"type": "integer"},
                    "label": {"type": "string", "enum": _EXPECT_ENUM},
                    "why": {"type": "string"},
                },
                "required": ["index", "label", "why"],
                "additionalProperties": False,
            },
        },
        "faithful": {"type": "boolean"},
        "notes": {"type": "string"},
    },
    "required": ["labels", "faithful", "notes"],
    "additionalProperties": False,
}

COMPILE_SYSTEM = """You turn a developer's correction of an AI coding agent into durable rules.

Output a decision:
- add: a new, reusable rule.
- revise / supersede: it changes an existing rule (set target_rule_id). Use supersede when the old rule is now wrong.
- temporary: it only applies to the current task ("for now", "this time"). Store nothing.
- reject: not a correction or not reusable (a one-off request, a question, praise).
- unclear: the intended behaviour or scope can't be determined. Store nothing.

For add/revise/supersede, rewrite the correction as ATOMIC rules (one behaviour each). Quote-faithful:
never broaden, narrow or weaken what the developer said. kind="fact" for knowledge (e.g. "staging DB is X"),
kind="rule" for behaviour. importance 0..1 (1 = security/data loss, 0.5 = convention, 0.2 = style).

A rule is enforceable only if a violation is visible in a single tool call (Bash command, or file
content/path written by Write/Edit). Then fill `check`:
- tools: which tools can violate it.
- path_glob: restrict to files (e.g. ["**/*.py"]); [] for no restriction.
- match: regexes (Python syntax) that detect the VIOLATION. field is one of
  command | content | old_content | file_path | any.
- unless: regexes that exempt an otherwise-matching call. [] if none.
- message: one sentence telling the agent what to do instead.
Keep regexes precise: block the mistake, not neighbouring legitimate work. Prefer word boundaries.
If a rule is not enforceable, set enforceable=false and give check empty lists and an empty message.

For every enforceable rule give 4-9 labeled cases: at least 2 "violate", 2 "comply" (similar but
allowed), and 1 "na" (a tool call the rule doesn't cover). For Bash cases fill command; for
Write/Edit fill file_path and content. Unused fields are "".
"""

REVIEW_SYSTEM = """You audit test cases for a coding-agent rule. You do not see how the rule is enforced.
For each case, decide independently whether the tool call VIOLATES the rule, COMPLIES with it, or the
rule is NOT APPLICABLE (na) to that call. Judge only by the rule text and the original correction.
Also say whether the rule text is faithful to the developer's correction (not broader, narrower or weaker)."""



# ---------------------------------------------------------------- validation

_JSON_ESCAPES = set('"\\/bfnrtu')
_HEX = set("0123456789abcdefABCDEF")


def repair_json_escapes(raw: str) -> str:
    """Double every backslash that does not start a valid JSON escape.

    Agents write regexes like "\\s+" inside JSON; shells (and people) often deliver "\\s" with one
    backslash, which is invalid JSON. Doubling the stray ones recovers what was meant.
    """
    out: list[str] = []
    i, n = 0, len(raw)
    while i < n:
        ch = raw[i]
        if ch != "\\":
            out.append(ch)
            i += 1
            continue
        nxt = raw[i + 1] if i + 1 < n else ""
        if nxt == "u" and all(c in _HEX for c in raw[i + 2:i + 6]) and len(raw[i + 2:i + 6]) == 4:
            out.append(raw[i:i + 6])
            i += 6
        elif nxt and nxt in _JSON_ESCAPES and nxt != "u":
            out.append(ch + nxt)
            i += 2
        else:
            out.append("\\\\")
            i += 1
    return "".join(out)


def _fix_regex_controls(obj: Any) -> Any:
    """A single-escaped \\b or \\f in JSON silently decodes to a control character; in a regex
    the author meant the regex escape. Restore it (control chars never belong in these regexes)."""
    if isinstance(obj, dict):
        return {k: (v.replace("\x08", "\\b").replace("\x0c", "\\f") if k == "regex" and isinstance(v, str)
                    else _fix_regex_controls(v)) for k, v in obj.items()}
    if isinstance(obj, list):
        return [_fix_regex_controls(v) for v in obj]
    return obj


def strip_json_comments(raw: str) -> str:
    """Remove // and /* */ comments and trailing commas outside strings (agents copy the commented template)."""
    out: list[str] = []
    i, n = 0, len(raw)
    in_str = False
    while i < n:
        ch = raw[i]
        if in_str:
            out.append(ch)
            if ch == "\\" and i + 1 < n:
                out.append(raw[i + 1])
                i += 2
                continue
            if ch == '"':
                in_str = False
            i += 1
        elif ch == '"':
            in_str = True
            out.append(ch)
            i += 1
        elif raw.startswith("//", i):
            j = raw.find("\n", i)
            i = n if j < 0 else j
        elif raw.startswith("/*", i):
            j = raw.find("*/", i + 2)
            i = n if j < 0 else j + 2
        elif ch == "," and _closes_next(raw, i + 1):
            i += 1  # trailing comma, outside any string (inside one it is regex text: {12,})
        else:
            out.append(ch)
            i += 1
    return "".join(out)


def _closes_next(raw: str, j: int) -> bool:
    """True if the next thing after position j, skipping whitespace and comments, closes an object/array."""
    n = len(raw)
    while j < n:
        if raw[j].isspace():
            j += 1
        elif raw.startswith("//", j):
            k = raw.find("\n", j)
            j = n if k < 0 else k
        elif raw.startswith("/*", j):
            k = raw.find("*/", j + 2)
            j = n if k < 0 else k + 2
        else:
            return raw[j] in "}]"
    return False


def loads_proposal(raw: str) -> tuple[dict[str, Any], bool]:
    """Parse an agent's proposal leniently. Returns (proposal, repaired)."""
    repaired = False
    raw = strip_json_comments(raw)
    try:
        data = json.loads(raw)
    except json.JSONDecodeError as first:
        try:
            data = json.loads(repair_json_escapes(raw))
            repaired = True
        except json.JSONDecodeError:
            lo = max(first.pos - 40, 0)
            raise ValueError(
                f"invalid JSON at line {first.lineno} col {first.colno}: {first.msg}. "
                f"Near: {raw[lo:first.pos + 40]!r}"
            ) from first
    if not isinstance(data, dict):
        raise ValueError("proposal must be a JSON object")
    return _fix_regex_controls(data), repaired


def case_to_input(case: dict[str, Any]) -> tuple[str, dict[str, Any]]:
    tool = case.get("tool", "")
    if isinstance(case.get("input"), dict):  # already in stored form
        return tool, case["input"]
    if tool == "Bash":
        return tool, {"command": case.get("command", "")}
    if tool == "Write":
        return tool, {"file_path": case.get("file_path", ""), "content": case.get("content", "")}
    if tool == "Edit":
        return tool, {"file_path": case.get("file_path", ""), "old_string": "", "new_string": case.get("content", "")}
    if tool == "MultiEdit":
        return tool, {"file_path": case.get("file_path", ""),
                      "edits": [{"old_string": "", "new_string": case.get("content", "")}]}
    return tool, {k: v for k, v in case.items() if k not in ("tool", "expect", "why")}


def to_spec(check: dict[str, Any]) -> dict[str, Any]:
    spec: dict[str, Any] = {
        "tools": list(check.get("tools") or []),
        "match": list(check.get("match") or []),
        "unless": list(check.get("unless") or []),
        "message": check.get("message", ""),
    }
    globs = check.get("path_glob") or (check.get("when") or {}).get("path_glob")
    if globs:
        spec["when"] = {"path_glob": [globs] if isinstance(globs, str) else list(globs)}
    return spec


_ANCHOR = re.compile(r"(?<!\\)[\^$]")
_CHAR_CLASS = re.compile(r"\[(?:\\.|[^\]\\])*\]")
_MULTILINE_FLAG = re.compile(r"\(\?[a-zA-Z]*m[a-zA-Z]*[:)]")
MULTILINE_FIELDS = {"content", "old_content", "any"}


def describe_check(spec: dict[str, Any]) -> str:
    """The check exactly as stored, so an agent sees what actually runs."""
    lines = [f"tools: {', '.join(spec.get('tools') or [])}"]
    if (spec.get("when") or {}).get("path_glob"):
        lines.append(f"only files: {', '.join(spec['when']['path_glob'])}")
    for key, label in (("match", "fires if"), ("unless", "allowed if")):
        for m in spec.get(key) or []:
            lines.append(f"{label} {m.get('field')} =~ {m.get('regex')}")
    return "\n      ".join(lines)


def lint_warnings(rule: dict[str, Any]) -> list[str]:
    """Legal checks that probably don't do what the agent meant. Shown, never blocking."""
    if not isinstance(rule.get("check"), dict):
        return []
    spec = to_spec(rule["check"])
    warns = []
    for key in ("match", "unless"):
        for m in spec.get(key) or []:
            rx, field = str(m.get("regex", "")), m.get("field")
            outside_classes = _CHAR_CLASS.sub("", rx)  # [$^] are literals there
            if field in MULTILINE_FIELDS and _ANCHOR.search(outside_classes) and not _MULTILINE_FLAG.search(rx):
                warns.append(f"{key} {field}: {rx!r} uses ^ or $, which anchor the start/end of the WHOLE text; "
                             "add (?m) to anchor each line")
            if key == "unless" and field in MULTILINE_FIELDS:
                warns.append(f"unless {field}: one allowed pattern anywhere in the file/edit exempts all of it")
    return warns


def case_summary(rule: dict[str, Any]) -> str:
    cases = rule.get("cases") or []
    v = sum(1 for c in cases if c.get("expect") == checks.VIOLATE)
    return f"{len(cases)} cases passed ({v} violate, {len(cases) - v} ok)"


def stored_cases(cases: list[dict[str, Any]]) -> list[dict[str, Any]]:
    out = []
    for c in cases:
        tool, ti = case_to_input(c)
        out.append({"tool": tool, "input": ti, "expect": c.get("expect"), "why": c.get("why", "")})
    return out


def mechanical_problems(rule: dict[str, Any]) -> list[str]:
    """Problems found by running the cases through the real checker."""
    problems: list[str] = []
    if not isinstance(rule.get("check"), dict):
        return ["enforceable rule has no check (omit enforceable or add a check)"]
    spec = to_spec(rule["check"])
    try:
        checks.validate_spec(spec)
    except checks.CheckSpecError as e:
        return [f"check spec invalid: {e}"]
    cases = rule.get("cases") or []
    expects = [c.get("expect") for c in cases]
    # A check must be shown to fire (>=2 violate) and to stay quiet (>=2 comply-or-na). TellOnce asks
    # for comply AND na, but agents testing path-scoped rules found "comply" often has no natural case.
    quiet = sum(1 for e in expects if e in (checks.COMPLY, checks.NA, "ok"))
    if expects.count(checks.VIOLATE) < 2 or quiet < 2:
        problems.append(
            f"need at least 2 \"violate\" cases and 2 \"ok\" cases (must not fire); "
            f"got {expects.count(checks.VIOLATE)} violate, {quiet} ok"
        )
    failed = False
    for res in checks.run_cases(spec, stored_cases(cases)):
        if not res.ok:
            failed = True
            c = res.case
            problems.append(
                f"case {c['tool']} {json.dumps(c['input'], ensure_ascii=False)[:200]} expected {c['expect']} "
                f"but checker said {res.got}"
            )
    if failed:
        problems.append(f"check as stored (Python re.search on the raw text): {describe_check(spec)}")
    return problems


def review_problems(llm: LLM, correction: str, rule: dict[str, Any]) -> list[str]:
    """Blind reviewer: labels the cases without seeing the check."""
    cases = rule.get("cases") or []
    listing = "\n".join(
        f"{i}. tool={c['tool']} command={c['command']!r} file_path={c['file_path']!r} content={c['content'][:400]!r}"
        for i, c in enumerate(cases)
    )
    user = (
        f"Developer's correction:\n{correction}\n\nRule:\n{rule['requirement']}\n(scope: {rule['scope']})\n\n"
        f"Cases:\n{listing}"
    )
    out = llm(REVIEW_SYSTEM, [{"role": "user", "content": user}], REVIEW_SCHEMA)
    problems: list[str] = []
    if not out.get("faithful", True):
        problems.append(f"reviewer: rule text not faithful to the correction: {out.get('notes', '')}")
    labels = {int(l["index"]): l for l in out.get("labels", [])}
    for i, c in enumerate(cases):
        lab = labels.get(i)
        if lab is None:
            problems.append(f"reviewer skipped case {i}")
        elif lab["label"] != c["expect"]:
            problems.append(f"case {i}: you labeled {c['expect']}, blind reviewer says {lab['label']} ({lab['why']})")
    return problems


# ---------------------------------------------------------------- compile

@dataclass
class CompileResult:
    decision: str
    reason: str
    added: list[Rule] = field(default_factory=list)
    superseded: list[str] = field(default_factory=list)
    rounds: int = 0
    problems: list[str] = field(default_factory=list)


def _similar_block(lib: Library, mem: Memory | None, correction: str) -> str:
    hits = mem.recall(lib, correction, k=5) if mem else []
    if not hits:
        return "(no similar existing rules)"
    return "\n".join(f"- {h.rule.id}: {h.rule.requirement} [{h.rule.status}]" for h in hits)


def compile_correction(
    correction: str,
    lib: Library,
    llm: LLM,
    mem: Memory | None = None,
    context: str = "",
    by: str = "",
    review: bool = True,
) -> CompileResult:
    similar = _similar_block(lib, mem, correction)
    user = f"Correction from the developer:\n{correction}\n\nRecent context:\n{context or '(none)'}\n\nSimilar existing rules:\n{similar}"
    messages: list[dict[str, Any]] = [{"role": "user", "content": user}]

    proposal: dict[str, Any] = {}
    problems_by_rule: dict[int, list[str]] = {}
    rounds = 0
    for rounds in range(1, MAX_ROUNDS + 1):
        proposal = llm(COMPILE_SYSTEM, messages, COMPILE_SCHEMA)
        if proposal["decision"] in NO_OP_DECISIONS:
            return CompileResult(proposal["decision"], proposal.get("reason", ""), rounds=rounds)
        problems_by_rule = validate_proposal(proposal, llm if review else None, correction)
        if not problems_by_rule:
            break
        feedback = "Your proposal failed validation. Fix the checks or cases (do not weaken the rule):\n" + "\n".join(
            f"rule {i} ({proposal['rules'][i]['requirement']}): " + "; ".join(p) for i, p in problems_by_rule.items()
        )
        messages = messages + [
            {"role": "assistant", "content": json.dumps(proposal)},
            {"role": "user", "content": feedback},
        ]

    result = apply_proposal(proposal, lib, correction, problems_by_rule, by=by)
    result.rounds = rounds
    return result


NO_OP_DECISIONS = ("temporary", "reject", "unclear")


def _wants_check(r: dict[str, Any]) -> bool:
    return bool(r.get("enforceable", r.get("check") is not None)) and r.get("kind", "rule") == "rule"


def validate_proposal(proposal: dict[str, Any], reviewer: LLM | None = None, correction: str = "") -> dict[int, list[str]]:
    """Problems per rule index for every rule that wants a check. Empty dict = all valid."""
    problems_by_rule: dict[int, list[str]] = {}
    for i, r in enumerate(proposal.get("rules", [])):
        if not _wants_check(r):
            continue
        probs = mechanical_problems(r)
        if not probs and reviewer is not None:
            probs = review_problems(reviewer, correction, r)
        if probs:
            problems_by_rule[i] = probs
    return problems_by_rule


def apply_proposal(
    proposal: dict[str, Any],
    lib: Library,
    correction: str,
    problems_by_rule: dict[int, list[str]] | None = None,
    by: str = "",
) -> CompileResult:
    """Write a (validated) proposal into the library. Rules whose check failed become guidance."""
    problems_by_rule = problems_by_rule or {}
    result = CompileResult(proposal.get("decision", "add"), proposal.get("reason", ""))
    if result.decision in NO_OP_DECISIONS:
        return result
    source = {"quote": correction[:2000], "at": now_iso(), "by": by}
    new_rules: list[Rule] = []
    for i, r in enumerate(proposal.get("rules", [])):
        enforce = _wants_check(r) and i not in problems_by_rule
        rule = Rule(
            id=new_id(),
            requirement=r["requirement"],
            kind=r.get("kind", "rule"),
            status=ACTIVE if enforce else GUIDANCE,
            scope=r.get("scope", "repo"),
            rationale=r.get("rationale", ""),
            importance=min(max(float(r.get("importance", 0.5)), 0.0), 1.0),
            check=to_spec(r["check"]) if enforce else None,
            cases=stored_cases(r.get("cases") or []) if enforce else [],
            source=source,
            keywords=[str(k) for k in (r.get("keywords") or [])][:30],
            triggers={k: [str(v) for v in (r.get("triggers") or {}).get(k) or []][:20] for k in ("paths", "commands")
                      if (r.get("triggers") or {}).get(k)},
            expires_at=r.get("expires_at") or None,
        )
        if i in problems_by_rule:
            result.problems.extend(problems_by_rule[i])
            rule.tags.append("check-failed-validation")
        new_rules.append(rule)

    target = proposal.get("target_rule_id") or ""
    if result.decision in ("revise", "supersede") and target and lib.get(target) and new_rules:
        lib.supersede(target, new_rules[0])
        result.superseded.append(target)
        lib.extend(new_rules[1:])
    else:
        lib.extend(new_rules)
    result.added = new_rules
    return result

