"""Record what the agent learned: validate a proposal, then save it (or explain exactly why not).

Shared by the MCP tool `torsyn_record` and the `torsyn propose` CLI fallback. Never raises on bad
input: every problem comes back as text the agent can act on.
"""

from __future__ import annotations

import re
from dataclasses import dataclass, field
from datetime import datetime, timedelta, timezone
from pathlib import Path
from typing import Any

from torsyn.compiler import (_fix_regex_controls, _wants_check, apply_proposal, case_summary, describe_check,
                             lint_warnings, to_spec, validate_proposal)
from torsyn.library import (KINDS, PERSONAL, TORSYN_DIR, Library, ensure_project_dir, find_project, home_dir,
                            parse_time, project_for_writing)

DECISIONS = ("add", "supersede")
RELATED_K = 3
_RELATIVE = re.compile(r"^\s*(\d{1,4})\s*(d|days?|w|weeks?|m|months?)\s*$", re.I)


def parse_until(value: Any) -> tuple[str | None, str]:
    """'2027-01-31', an ISO time, or a span like '30d', '6w', '3 months' -> (UTC ISO time, error)."""
    s = str(value or "").strip()
    if not s:
        return None, ""
    m = _RELATIVE.match(s)
    now = datetime.now(timezone.utc).replace(microsecond=0)
    if m:
        n, unit = int(m.group(1)), m.group(2).lower()[0]
        end = now + timedelta(days=n * {"d": 1, "w": 7, "m": 30}[unit])
    else:
        end = parse_time(s)
        if end is None:
            return None, f"until must be a date like 2027-01-31 or a span like 30d, 6w, 3 months; not {s!r}."
    if end <= now:
        return None, f"until {s!r} is already in the past."
    return end.isoformat(), ""
CHECK_TOOLS = ("Bash", "Write", "Edit", "MultiEdit")


@dataclass
class Outcome:
    ok: bool
    lines: list[str] = field(default_factory=list)
    saved_ids: list[str] = field(default_factory=list)

    @property
    def text(self) -> str:
        return "\n".join(self.lines)


def _fail(*lines: str) -> Outcome:
    return Outcome(False, ["NOT SAVED: " + lines[0], *lines[1:]])


def normalize(proposal: Any) -> tuple[dict[str, Any] | None, str]:
    """Coerce the forgiving shapes agents send into one form. Returns (proposal, error)."""
    if not isinstance(proposal, dict):
        return None, "the proposal must be an object with a \"rules\" list."
    p = _fix_regex_controls(dict(proposal))
    rules = p.get("rules")
    if isinstance(rules, dict):
        rules = [rules]
    if rules is None and p.get("requirement"):  # a single rule passed at the top level
        rules = [{k: v for k, v in p.items() if k not in ("decision", "target_rule_id", "reason", "correction", "scope",
                                                    "project_dir", "dry_run", "until")}]
    if not isinstance(rules, list) or not rules:
        return None, "no rules given. Pass \"rules\": [{\"requirement\": \"...\"}]."
    p["rules"] = rules
    p["decision"] = str(p.get("decision") or ("supersede" if p.get("target_rule_id") else "add")).lower()
    if p["decision"] in ("revise", "replace", "update"):
        p["decision"] = "supersede"
    if p["decision"] not in DECISIONS:
        return None, f"decision must be \"add\" or \"supersede\", not {p['decision']!r}."
    for i, r in enumerate(rules):
        if not isinstance(r, dict) or not str(r.get("requirement") or "").strip():
            return None, f"rule {i} needs a \"requirement\" (the rule in the user's words)."
        r["requirement"] = " ".join(str(r["requirement"]).split())
        kind = str(r.get("kind") or "rule").lower()
        if kind not in KINDS:
            return None, f"rule {i}: kind must be \"rule\", \"fact\" or \"decision\", not {kind!r}."
        r["kind"] = kind
        until, err = parse_until(r.pop("until", None) or r.get("expires_at") or p.get("until"))
        if err:
            return None, f"rule {i}: {err}"
        r["expires_at"] = until
        try:
            r["importance"] = min(max(float(r.get("importance", 0.5)), 0.0), 1.0)
        except (TypeError, ValueError):
            return None, f"rule {i}: importance must be a number from 0 to 1."
        for key in ("keywords",):
            if isinstance(r.get(key), str):
                r[key] = [r[key]]
        trig = r.get("triggers")
        if trig is not None:
            if not isinstance(trig, dict):
                return None, f"rule {i}: triggers must be {{\"paths\": [...], \"commands\": [...]}}."
            for k in ("paths", "commands"):
                if isinstance(trig.get(k), str):
                    trig[k] = [trig[k]]
        chk = r.get("check")
        if chk in ({}, "", None):
            r.pop("check", None)
            r.pop("cases", None)  # cases without a check test nothing
        elif not isinstance(chk, dict):
            return None, f"rule {i}: check must be an object (or left out for memory-only rules)."
        if r.get("check") is not None and kind != "rule":
            return None, (f"rule {i} is a {kind}; {kind}s are memory only. Drop its check, or make it kind "
                          "\"rule\".")
    return p, ""


def _target(start: Path | None, scope: str) -> tuple[Library | None, str]:
    """The library new lessons go to, and a note saying where that is."""
    if scope == PERSONAL:
        return Library.personal(), "your personal library (applies in every project)"
    proj = project_for_writing(start)
    if proj is None:
        if scope == "project":
            return None, (f"no project found at {start} (no git repo or .torsyn folder). Pass project_dir, or "
                          "scope \"personal\" for a lesson that applies everywhere.")
        return Library.personal(), "your personal library (not inside a project, so it applies everywhere)"
    ensure_project_dir(proj)
    return Library.load(proj), f"the project library ({(proj / TORSYN_DIR / 'library.json').as_posix()}, commit it to share)"


def record(start: Path | None, proposal: Any, dry_run: bool = False) -> Outcome:
    """Validate and save. `start` is the folder the agent works in; lessons go to that project's library,
    or to the personal library (scope "personal", or when not inside a project)."""
    p, err = normalize(proposal)
    if p is None:
        return _fail(err)
    scope = str(p.get("scope") or "").lower().strip()
    if scope not in ("", "project", PERSONAL):
        return _fail(f"scope must be \"project\" or \"personal\", not {scope!r}.")
    view = Library.view(find_project(start))
    target = str(p.get("target_rule_id") or "").strip()
    if p["decision"] == "supersede":
        if not target:
            return _fail("supersede needs \"target_rule_id\" (the id of the rule to replace).")
        old = view.get(target)
        if old is None or not old.live:
            live = ", ".join(r.id for r in view.live()[:20]) or "none"
            return _fail(f"there is no live rule {target!r}. Live ids: {live}.")
    else:
        live = {r.requirement.lower(): r.id for r in view.live()}
        for r in p["rules"]:
            dup = live.get(r["requirement"].lower())
            if dup:
                return _fail(f"rule {dup} already says exactly this. Skip it, or pass decision \"supersede\" "
                             f"with target_rule_id \"{dup}\" to replace it.")

    warnings = [f"warning (rule {i}): {w}" for i, r in enumerate(p["rules"]) if _wants_check(r)
                for w in lint_warnings(r)]
    problems = validate_proposal(p)
    if problems:
        lines = ["these checks fail their own cases. Fix the regex or the cases (never weaken the rule) and call "
                 "again. If no regex can judge the rule, leave out check and cases: it is kept as memory."]
        for i, probs in problems.items():
            lines.append(f"rule {i} ({p['rules'][i]['requirement']}):")
            lines.extend(f"  - {x}" for x in probs)
        out = _fail(*lines)
        out.lines.extend(warnings)
        return out

    def summary(i: int, r: dict[str, Any]) -> str:
        if _wants_check(r):
            text = f"rule {i}: enforced, {case_summary(r)}\n  {describe_check(to_spec(r['check']))}"
        else:
            text = f"rule {i}: memory only ({r['kind']})"
        if r.get("expires_at"):
            text += f"\n  applies until {r['expires_at'][:10]}, then it is dropped by itself"
        trig = r.get("triggers") or {}
        where = [*(f"files {g}" for g in trig.get("paths") or []), *(f"commands '{c}'" for c in trig.get("commands") or [])]
        if where:
            text += "\n  shown right before tool calls on: " + ", ".join(where)
        return text

    if dry_run:
        return Outcome(True, ["DRY RUN OK (nothing saved):"] + [summary(i, r) for i, r in enumerate(p["rules"])]
                       + warnings)
    if p["decision"] == "supersede":
        lib, where = Library.owner(find_project(start), target), "the same library as the rule it replaces"
    else:
        lib, where = _target(start, scope)
    if lib is None:
        return _fail(where)
    personal = lib.path == home_dir() / "library.json"
    for r in p["rules"]:
        r["scope"] = PERSONAL if personal else "repo"
    correction = str(p.get("correction") or p["rules"][0]["requirement"])
    res = apply_proposal(p, lib, correction, by="agent")
    lib.save()
    lines = [f"SAVED to {where}."]
    for i, (r, rule) in enumerate(zip(p["rules"], res.added)):
        lines.append(f"{rule.id}: {rule.requirement}")
        lines.append("  " + summary(i, r))
    for old in res.superseded:
        lines.append(f"replaced {old}")
    if p["decision"] != "supersede":
        lines.extend(related_note(start, view, res.added))
    return Outcome(True, lines + warnings, [r.id for r in res.added])


def related_note(start: Path | None, view: Library, added: list) -> list[str]:
    """Lessons already saved that talk about the same thing. The agent judges whether one is now outdated
    or contradicted; nothing is changed here."""
    from torsyn.memory import OVERLAP_MIN_MATCH, Memory, rule_line

    before = Library(path=view.path, rules=[r for r in view.live() if r.id not in {a.id for a in added}],
                     readonly=True)
    if not before.rules:
        return []
    mem = Memory(find_project(start))
    found: dict[str, Any] = {}
    try:
        for rule in added:
            query = " ".join([rule.requirement, *rule.keywords, rule.rationale])
            for h in mem.recall(before, query, k=RELATED_K, min_match=OVERLAP_MIN_MATCH):
                found.setdefault(h.rule.id, h.rule)
    finally:
        mem.close()
    if not found:
        return []
    new = added[0].id
    return ["Already saved and about the same thing (you judge; nothing was changed):",
            *(rule_line(r) for r in list(found.values())[:RELATED_K]),
            f"If the new lesson replaces one, call torsyn_retire with its id and replaced_by \"{new}\". If they "
            "disagree and you can't tell which is right, ask the user."]


def retire(start: Path | None, rule_id: str, reason: str = "", replaced_by: str = "") -> Outcome:
    """Turn a lesson off (kept for history). With replaced_by, it becomes an older version of that lesson."""
    rid = str(rule_id).strip()
    proj = find_project(start)
    lib = Library.owner(proj, rid)
    rule = lib.get(rid) if lib else None
    view = Library.view(proj)
    if lib is None or rule is None or (not rule.live and not rule.expired):
        live = ", ".join(r.id for r in view.live()[:20]) or "none"
        return _fail(f"there is no live rule {rule_id!r}. Live ids: {live}.")
    newer = str(replaced_by or "").strip()
    if newer:
        if newer == rid or view.get(newer) is None or not view.get(newer).live:
            return _fail(f"replaced_by {newer!r} is not a live lesson (it must be the newer one).")
    lib.retire(rule.id, reason=reason, replaced_by=newer or None)
    lib.save()
    text = f"RETIRED {rule.id}: {rule.requirement}"
    return Outcome(True, [text + (f" (now an older version of {newer})" if newer else "")], [rule.id])
