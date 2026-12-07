from datetime import datetime, timedelta, timezone

import pytest

from conftest import FORCE_PUSH_RULE
from torsyn import checks
from torsyn.library import ACTIVE, GUIDANCE, SUPERSEDED, Library, Rule
from torsyn.memory import Memory, tokenize


# ---------------------------------------------------------------- checks

def test_force_push_cases_pass():
    assert all(r.ok for r in checks.run_cases(FORCE_PUSH_RULE["check"], FORCE_PUSH_RULE["cases"]))


def test_path_glob_scopes_check():
    spec = {
        "tools": ["Write", "Edit"],
        "when": {"path_glob": ["src/**/*.py"]},
        "match": [{"field": "content", "regex": r"\bprint\("}],
    }
    assert checks.evaluate(spec, "Write", {"file_path": "src/app/x.py", "content": "print(1)"}) == checks.VIOLATE
    assert checks.evaluate(spec, "Write", {"file_path": r"C:\repo\src\app\x.py", "content": "print(1)"}) == checks.VIOLATE
    assert checks.evaluate(spec, "Write", {"file_path": "tests/x.py", "content": "print(1)"}) == checks.NA
    assert checks.evaluate(spec, "Edit", {"file_path": "src/x.py", "old_string": "a", "new_string": "log(1)"}) == checks.COMPLY


def test_invalid_spec_rejected():
    with pytest.raises(checks.CheckSpecError):
        checks.validate_spec({"tools": [], "match": []})
    with pytest.raises(checks.CheckSpecError):
        checks.validate_spec({"tools": ["Bash"], "match": [{"field": "nope", "regex": "x"}]})


# ---------------------------------------------------------------- library

def test_supersede_keeps_history(project):
    lib = Library.load(project)
    old = lib.add(Rule(id="r_old", requirement="Use yarn"))
    new = lib.supersede("r_old", Rule(id="r_new", requirement="Use pnpm, not yarn"))
    lib.save()
    again = Library.load(project)
    assert again.version == 1
    o = again.get("r_old")
    assert o.status == SUPERSEDED and o.invalid_at and o.superseded_by == "r_new"
    assert [r.id for r in again.live()] == ["r_new"]
    assert old.id != new.id


def test_enforced_requires_active_and_check(project):
    lib = Library.load(project)
    lib.add(Rule(id="a", requirement="x", status=ACTIVE, check=FORCE_PUSH_RULE["check"]))
    lib.add(Rule(id="b", requirement="y", status=ACTIVE))
    lib.add(Rule(id="c", requirement="z", status=GUIDANCE, check=FORCE_PUSH_RULE["check"]))
    assert [r.id for r in lib.enforced()] == ["a"]


# ---------------------------------------------------------------- memory

def test_recall_ranks_relevant_and_skips_superseded(project):
    lib = Library.load(project)
    lib.add(Rule(id="r1", requirement="Run database migrations with alembic, never edit schema by hand"))
    lib.add(Rule(id="r2", requirement="Frontend components use Tailwind classes"))
    lib.add(Rule(id="r3", requirement="Use yarn for packages"))
    lib.supersede("r3", Rule(id="r4", requirement="Use pnpm for packages"))
    lib.save()
    mem = Memory(project)
    try:
        hits = mem.recall(lib, "add a migration to the database schema")
        assert hits and hits[0].rule.id == "r1"
        ids = [h.rule.id for h in mem.recall(lib, "install packages")]
        assert "r4" in ids and "r3" not in ids
    finally:
        mem.close()


def test_importance_breaks_ties(project):
    lib = Library.load(project)
    lib.add(Rule(id="lo", requirement="deploy scripts live in ops folder", importance=0.1))
    lib.add(Rule(id="hi", requirement="deploy scripts need approval", importance=1.0))
    lib.save()
    mem = Memory(project)
    try:
        hits = mem.recall(lib, "deploy scripts")
        assert hits[0].rule.id == "hi"
    finally:
        mem.close()


def test_usage_breaks_near_ties(project):
    # rules don't decay with age (ACE-style counters): a rule that keeps being used outranks a twin
    lib = Library.load(project)
    old_ts = (datetime.now(timezone.utc) - timedelta(days=365)).isoformat()
    lib.add(Rule(id="a", requirement="telemetry goes to honeycomb", updated_at=old_ts))
    lib.add(Rule(id="b", requirement="telemetry goes to datadog agents", updated_at=old_ts))
    lib.save()
    mem = Memory(project)
    try:
        for _ in range(10):
            mem.mark_used(["b"])
        hits = mem.recall(lib, "telemetry")
        assert hits[0].rule.id == "b"
    finally:
        mem.close()


def test_index_rebuilds_on_library_change(project):
    lib = Library.load(project)
    lib.add(Rule(id="a", requirement="caching uses redis"))
    lib.save()
    mem = Memory(project)
    try:
        assert mem.recall(lib, "redis")
        lib.set_status("a", "inactive")
        lib.save()
        assert mem.recall(lib, "redis") == []
    finally:
        mem.close()


def test_tokenize_is_code_aware():
    from torsyn.memory import tokenize
    toks = tokenize("migrations/versions/0042_add_phone.py getUserById")
    assert "0042" in toks and "user" in toks and "id" in toks
    assert tokenize("migration") == tokenize("migrations")  # light stemming
    assert tokenize("the a an") == []


def _rules(project, *rules):
    lib = Library.load(project)
    for r in rules:
        lib.add(r)
    lib.save()
    return lib


def test_tool_recall_by_path_trigger(project):
    lib = _rules(project,
                 Rule(id="mig", requirement="Never edit an applied migration; add a new one",
                      triggers={"paths": ["migrations/**"]}),
                 Rule(id="ui", requirement="Components use Tailwind classes", triggers={"paths": ["src/components/**"]}))
    mem = Memory(project)
    try:
        hits = mem.recall_for_tool(lib, "Edit", {"file_path": "/repo/migrations/versions/0042_x.py",
                                                  "old_string": "a", "new_string": "b"})
        assert [h.rule.id for h in hits] == ["mig"]
        assert mem.recall_for_tool(lib, "Read", {"file_path": "/repo/migrations/x.py"}) == []
        assert mem.recall_for_tool(lib, "Edit", {"file_path": "/repo/README.md", "old_string": "a",
                                                  "new_string": "b"}) == []
    finally:
        mem.close()


def test_tool_recall_by_command_trigger(project):
    lib = _rules(project, Rule(id="alembic", requirement="Run alembic upgrade head after pulling",
                               triggers={"commands": ["alembic"]}))
    mem = Memory(project)
    try:
        assert [h.rule.id for h in mem.recall_for_tool(lib, "Bash", {"command": "alembic revision -m x"})] == ["alembic"]
        assert mem.recall_for_tool(lib, "Bash", {"command": "ls -la"}) == []
    finally:
        mem.close()


def test_session_dedup(project):
    lib = _rules(project, Rule(id="redis", requirement="Caching uses redis with a 5 minute TTL"))
    mem = Memory(project)
    try:
        assert mem.recall(lib, "add caching with redis", session_id="s1")
        mem.mark_seen("s1", ["redis"])
        assert mem.recall(lib, "add caching with redis", session_id="s1") == []
        assert mem.recall(lib, "add caching with redis", session_id="s2")  # other session unaffected
        mem.reset_session("s1")
        assert mem.recall(lib, "add caching with redis", session_id="s1")
    finally:
        mem.close()


def test_lone_word_of_a_keyword_phrase_is_weak_evidence(project):
    lib = _rules(project,
                 Rule(id="env", requirement="Never commit .env files", keywords=["environment variables", "dotenv"]),
                 Rule(id="ci", requirement="CI secrets live in the vault", keywords=["ci variables", "pipeline"]))
    mem = Memory(project)
    try:
        assert mem.recall(lib, "load the environment variables for staging")  # whole phrase
        assert mem.recall(lib, "rename the variable tmp to buffer in the csv parser") == []  # one word of it
    finally:
        mem.close()


def test_tool_recall_uses_only_the_agents_triggers(project):
    lib = _rules(project,
                 Rule(id="cache", requirement="Cache with redis in strings.py", keywords=["strings", "utils"]),
                 Rule(id="flags", requirement="New features ship behind a flag", triggers={"paths": ["src/**"]}),
                 Rule(id="gen", requirement="Never hand-edit the generated client",
                      triggers={"paths": ["src/client/generated/**"]}))
    mem = Memory(project)
    try:
        # word overlap with the file name is not a trigger: only the files/commands the agent named count
        hits = mem.recall_for_tool(lib, "Edit", {"file_path": "/repo/lib/utils/strings.py",
                                                 "old_string": "a", "new_string": "b"})
        assert hits == []
        # every matching trigger fires; the more specific one first
        hits = mem.recall_for_tool(lib, "Write", {"file_path": "/repo/src/client/generated/users.ts", "content": ""})
        assert [h.rule.id for h in hits] == ["gen", "flags"]
    finally:
        mem.close()


def test_search_has_no_gate_and_ranks_by_match(project):
    lib = _rules(project,
                 Rule(id="mig", requirement="Run alembic for schema changes", keywords=["database migration"]),
                 Rule(id="log", requirement="Use the app logger, never print()"),
                 Rule(id="ui", requirement="Components use Tailwind classes"))
    mem = Memory(project)
    try:
        assert [h.rule.id for h in mem.search(lib, "database migration schema alembic")][0] == "mig"
        # one everyday word is too weak for automatic injection, but the agent asked: show it
        assert [h.rule.id for h in mem.search(lib, "print")] == ["log"]
        assert mem.search(lib, "kubernetes helm chart") == []
    finally:
        mem.close()


def test_index_lines_fit_the_budget_most_important_first(project):
    lib = _rules(project, *[Rule(id=f"r{i}", requirement=f"Lesson number {i} " + "x" * 50, importance=i / 10)
                            for i in range(10)])
    mem = Memory(project)
    try:
        lines, omitted = mem.index_lines(lib, max_chars=300)
        assert lines[0].startswith("- r9 (lesson)") and omitted == 10 - len(lines) and sum(map(len, lines)) <= 300
        assert mem.index_lines(lib)[1] == 0
    finally:
        mem.close()


def test_everyday_word_alone_is_not_evidence(project):
    # 'log' is rare in this library but common in developer prose (background prior)
    lib = _rules(project, Rule(id="logger", requirement="Use the app logger, never print()"),
                 Rule(id="mig", requirement="Run alembic for schema changes"))
    mem = Memory(project)
    try:
        assert mem.recall(lib, "give me a one-liner that counts ERROR lines in app.log per hour") == []
        assert [h.rule.id for h in mem.recall(lib, "replace the print calls with the logger")] == ["logger"]
        assert [h.rule.id for h in mem.recall(lib, "alembic")] == ["mig"]  # specific words still work alone
    finally:
        mem.close()


def test_unrelated_prompt_injects_nothing(project):
    lib = _rules(project,
                 Rule(id="a", requirement="Run database migrations with alembic"),
                 Rule(id="b", requirement="Frontend components use Tailwind classes"),
                 Rule(id="c", requirement="Use pnpm for packages, not yarn"))
    mem = Memory(project)
    try:
        assert mem.recall(lib, "fix the typo in the about page heading") == []
    finally:
        mem.close()


# ---------------------------------------------------------------- shipped examples

def test_examples_pass_their_own_cases():
    import json
    from pathlib import Path

    files = sorted((Path(__file__).resolve().parents[1] / "examples").glob("*.json"))
    assert files
    for f in files:
        data = json.loads(f.read_text(encoding="utf-8"))
        checks.validate_spec(data["check"])
        assert all(r.ok for r in checks.run_cases(data["check"], data["cases"])), f.name


def test_repair_json_escapes():
    from torsyn.compiler import loads_proposal, repair_json_escapes

    # one backslash before s and ( is invalid JSON -> doubled
    assert repair_json_escapes(r'{"r": "\s+\(x\)"}') == r'{"r": "\\s+\\(x\\)"}'
    # already-valid escapes (\\ \" \n é) are left alone
    assert repair_json_escapes(r'{"r": "a\\sb \" \n é"}') == r'{"r": "a\\sb \" \n é"}'
    commented = '{"decision": "add",  // or supersede\n "url": "https://x.y/*z*/", /* block */ "rules": [],}'
    assert loads_proposal(commented)[0] == {"decision": "add", "url": "https://x.y/*z*/", "rules": []}
    data, repaired = loads_proposal(r'{"rules": [{"check": {"match": [{"regex": "\bfoo\b"}]}}]}')
    assert not repaired  # valid JSON, but \b decoded to backspace...
    assert data["rules"][0]["check"]["match"][0]["regex"] == r"\bfoo\b"  # ...and was restored


def test_polarity_words_are_not_topic_evidence(project):
    lib = _rules(project, Rule(id="mig", requirement="Never hand-edit files in migrations/"))
    mem = Memory(project)
    try:
        assert mem.recall(lib, "Never commit .env files; .env.example documents the variables.") == []
    finally:
        mem.close()


def test_absent_field_is_not_matched_as_empty():
    # unless file_path "doesn't end in .py" must not exempt Bash calls, which have no file_path at all
    spec = {"tools": ["Bash", "Write"], "match": [{"field": "any", "regex": r"def \w+\(\)"}],
            "unless": [{"field": "file_path", "regex": r"(?<!\.py)$"}]}
    assert checks.evaluate(spec, "Bash", {"command": "cat > a.py <<'EOF'\ndef f():\nEOF"}) == checks.VIOLATE
    assert checks.evaluate(spec, "Write", {"file_path": "notes.md", "content": "def f():"}) == checks.COMPLY


def test_anchor_lint_has_no_false_positives():
    from torsyn.compiler import lint_warnings
    def warns(rx):
        return lint_warnings({"check": {"tools": ["Write"], "match": [{"field": "content", "regex": rx}]}})
    assert warns(r"^import jwt") and warns(r"secret$")
    assert not warns(r"(?im)^import jwt$") and not warns(r"(?m:^x)") and not warns(r"[$\{]key") and not warns(r"\$HOME")
