"""`torsyn propose`: the CLI fallback for clients without MCP (same validation as torsyn_record)."""

import json
import os
import subprocess
import sys
from pathlib import Path

from test_hooks import SRC, run_hook
from torsyn.library import ACTIVE, GUIDANCE, SUPERSEDED, Library, Rule

GOOD = {
    "decision": "add",
    "reason": "user said never npm",
    "rules": [{
        "requirement": "Use pnpm, never npm install.",
        "kind": "rule",
        "importance": 0.5,
        "check": {
            "tools": ["Bash"],
            "match": [{"field": "command", "regex": r"\bnpm\s+(i|install|add)\b"}],
            "message": "Use pnpm add / pnpm install.",
        },
        "cases": [
            {"tool": "Bash", "command": "npm install dayjs", "expect": "violate"},
            {"tool": "Bash", "command": "cd web && npm i", "expect": "violate"},
            {"tool": "Bash", "command": "pnpm add dayjs", "expect": "comply"},
            {"tool": "Bash", "command": "npm run build", "expect": "comply"},
            {"tool": "Write", "file_path": "README.md", "content": "npm install", "expect": "na"},
        ],
    }],
}


def propose(project, payload, *extra):
    env = {**os.environ, "PYTHONPATH": SRC, "TORSYN_DISABLE": ""}
    return subprocess.run(
        [sys.executable, "-m", "torsyn", "--root", str(project), "propose", *extra],
        input=json.dumps(payload), capture_output=True, text=True, env=env, timeout=30,
    )


def test_valid_proposal_is_saved_and_enforced(project):
    p = propose(project, GOOD)
    assert p.returncode == 0, p.stdout + p.stderr
    (rule,) = Library.load(project).rules
    assert rule.status == ACTIVE and rule.source["by"] == "agent"
    out = run_hook("pre-tool-use", {"tool_name": "Bash", "tool_input": {"command": "npm install left-pad"}}, project)
    assert out["hookSpecificOutput"]["permissionDecision"] == "deny"


def test_failing_check_is_refused_with_reasons(project):
    bad = json.loads(json.dumps(GOOD))
    bad["rules"][0]["check"]["match"][0]["regex"] = r"npm install"  # misses `npm i`
    p = propose(project, bad)
    assert p.returncode == 1 and "NOT SAVED" in p.stderr and "cd web && npm i" in p.stderr
    assert Library.load(project).rules == []


def test_fact_without_check_becomes_memory(project):
    p = propose(project, {"rules": [{"requirement": "Staging DB is read-only on Fridays", "kind": "fact"}]})
    assert p.returncode == 0
    (rule,) = Library.load(project).rules
    assert rule.status == GUIDANCE and rule.kind == "fact"


def test_supersede_via_propose(project):
    lib = Library.load(project)
    lib.add(Rule(id="r_yarn", requirement="Use yarn for packages"))
    lib.save()
    prop = {**GOOD, "decision": "supersede", "target_rule_id": "r_yarn"}
    assert propose(project, prop).returncode == 0
    lib = Library.load(project)
    assert lib.get("r_yarn").status == SUPERSEDED and len(lib.live()) == 1


def test_single_escaped_regex_is_repaired(project):
    # what arrives after a shell halves the backslashes: "\bnpm\s+..." with ONE backslash each
    raw = json.dumps(GOOD).replace("\\\\", "\\")
    assert r'"\bnpm\s+(i|install|add)\b"' in raw
    p = subprocess.run([sys.executable, "-m", "torsyn", "--root", str(project), "propose"], input=raw,
                       capture_output=True, text=True, env={**os.environ, "PYTHONPATH": SRC}, timeout=30)
    assert p.returncode == 0, p.stdout + p.stderr
    regex = Library.load(project).rules[0].check["match"][0]["regex"]
    assert regex == r"\bnpm\s+(i|install|add)\b"


def test_multiedit_cases_and_relaxed_coverage(project):
    prop = {"rules": [{
        "requirement": "Never hand-edit migrations/",
        "check": {"tools": ["Write", "Edit", "MultiEdit"], "match": [{"field": "file_path", "regex": "(^|/)migrations/"}]},
        "cases": [
            {"tool": "MultiEdit", "file_path": "migrations/env.py", "content": "x=1", "expect": "violate"},
            {"tool": "Edit", "file_path": "app/migrations/v1.py", "content": "y", "expect": "violate"},
            {"tool": "Write", "file_path": "src/models.py", "content": "z", "expect": "comply"},
            {"tool": "Bash", "command": "alembic revision --autogenerate", "expect": "na"},
        ]}]}
    p = propose(project, prop)
    assert p.returncode == 0, p.stdout + p.stderr
    assert Library.load(project).rules[0].status == ACTIVE


# ---------------------------------------------------------------- found by the second agent test round

def test_trailing_comma_repair_keeps_regex_quantifiers():
    from torsyn.compiler import loads_proposal
    data, _ = loads_proposal('{"rules": [{"regex": "[a-z0-9]{12,}", "x": [1, 2,],},]}')
    assert data == {"rules": [{"regex": "[a-z0-9]{12,}", "x": [1, 2]}]}


def test_duplicate_requirement_is_refused(project):
    assert propose(project, GOOD).returncode == 0
    p = propose(project, GOOD)
    assert p.returncode == 1 and "already says exactly this" in p.stderr
    assert len(Library.load(project).rules) == 1


def test_dry_run_saves_nothing_and_shows_the_check(project):
    p = propose(project, GOOD, "--dry-run")
    assert p.returncode == 0 and "5 cases passed" in p.stdout and r"\bnpm\s+(i|install|add)\b" in p.stdout
    assert Library.load(project).rules == []


def test_success_output_shows_cases_and_stored_regex(project):
    p = propose(project, GOOD)
    assert "5 cases passed (2 violate, 3 ok)" in p.stdout and "fires if command =~" in p.stdout


def test_anchor_without_multiline_warns(project):
    rule = {
        "requirement": "Never import jwt directly",
        "check": {"tools": ["Write"], "match": [{"field": "content", "regex": r"^import jwt"}]},
        "cases": [
            {"tool": "Write", "file_path": "a.py", "content": "import jwt", "expect": "violate"},
            {"tool": "Write", "file_path": "b.py", "content": "import jwt\nx = 1", "expect": "violate"},
            {"tool": "Write", "file_path": "c.py", "content": "import os", "expect": "ok"},
            {"tool": "Write", "file_path": "d.py", "content": "x = 1", "expect": "ok"},
        ],
    }
    p = propose(project, {"decision": "add", "rules": [rule]})
    assert p.returncode == 0 and "(?m)" in p.stdout


def test_when_path_glob_form_is_kept(project):
    rule = json.loads(json.dumps(GOOD["rules"][0]))
    rule["check"] = {"tools": ["Write"], "when": {"path_glob": ["src/**"]},
                     "match": [{"field": "content", "regex": r"print\("}]}
    rule["requirement"] = "No print in src"
    rule["cases"] = [
        {"tool": "Write", "file_path": "src/a.py", "content": "print(1)", "expect": "violate"},
        {"tool": "Write", "file_path": "src/b/c.py", "content": "print(2)", "expect": "violate"},
        {"tool": "Write", "file_path": "tests/a.py", "content": "print(1)", "expect": "ok"},
        {"tool": "Write", "file_path": "src/a.py", "content": "log(1)", "expect": "ok"},
    ]
    assert propose(project, {"decision": "add", "rules": [rule]}).returncode == 0
    assert Library.load(project).rules[0].check["when"] == {"path_glob": ["src/**"]}
