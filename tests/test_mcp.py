"""The MCP server the chat agent drives: protocol, tools, and a real stdio round trip."""

import json
import os
import subprocess
import sys

from test_hooks import SRC, run_hook
from test_propose import GOOD
from torsyn.library import ACTIVE, INACTIVE, SUPERSEDED, Library, Rule
from torsyn.mcp_server import TOOLS, Server


def call(server, name, args, mid=1):
    out = server.handle({"jsonrpc": "2.0", "id": mid, "method": "tools/call",
                         "params": {"name": name, "arguments": args}})
    res = out["result"]
    return res["content"][0]["text"], res["isError"]


def test_handshake_and_tool_list(project):
    s = Server(project)
    init = s.handle({"jsonrpc": "2.0", "id": 0, "method": "initialize",
                     "params": {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "t"}}})
    assert init["result"]["protocolVersion"] == "2025-06-18"
    assert "torsyn_record" in init["result"]["instructions"]
    assert s.handle({"jsonrpc": "2.0", "method": "notifications/initialized"}) is None
    names = [t["name"] for t in s.handle({"jsonrpc": "2.0", "id": 1, "method": "tools/list"})["result"]["tools"]]
    assert names == ["torsyn_record", "torsyn_list", "torsyn_search", "torsyn_show", "torsyn_retire"]
    assert s.handle({"jsonrpc": "2.0", "id": 2, "method": "ping"})["result"] == {}
    unknown = s.handle({"jsonrpc": "2.0", "id": 3, "method": "nope"})
    assert unknown["error"]["code"] == -32601
    # an old client gets a version we support
    old = s.handle({"jsonrpc": "2.0", "id": 4, "method": "initialize", "params": {"protocolVersion": "1999-01-01"}})
    assert old["result"]["protocolVersion"] == "2025-06-18"


def test_every_tool_schema_is_valid_json_schema_shape():
    for t in TOOLS:
        assert t["inputSchema"]["type"] == "object" and t["description"]
        json.dumps(t)  # serializable


def test_record_saves_and_enforces(project):
    s = Server(project)
    text, err = call(s, "torsyn_record", {**GOOD, "correction": "no, never npm install, we use pnpm"})
    assert not err and text.startswith("SAVED to the project library") and "5 cases passed" in text
    (rule,) = Library.load(project).rules
    assert rule.status == ACTIVE and rule.source["quote"].startswith("no, never npm")
    out = run_hook("pre-tool-use", {"tool_name": "Bash", "tool_input": {"command": "npm i left-pad"}}, project)
    assert out["hookSpecificOutput"]["permissionDecision"] == "deny"
    assert "torsyn_retire" in out["hookSpecificOutput"]["permissionDecisionReason"]


def test_record_failure_explains_and_saves_nothing(project):
    s = Server(project)
    bad = json.loads(json.dumps(GOOD))
    bad["rules"][0]["check"]["match"][0]["regex"] = "npm install"
    text, err = call(s, "torsyn_record", bad)
    assert err and "NOT SAVED" in text and "cd web && npm i" in text
    assert Library.load(project).rules == []


def test_record_forgives_shapes_and_rejects_nonsense(project):
    s = Server(project)
    # a single rule object instead of a list, single-escaped \b decoded as backspace
    one = json.loads(json.dumps(GOOD["rules"][0]))
    one["check"]["match"][0]["regex"] = "\bnpm\\s+(i|install|add)\b"
    text, err = call(s, "torsyn_record", {"rules": one})
    assert not err, text
    assert Library.load(project).rules[0].check["match"][0]["regex"] == r"\bnpm\s+(i|install|add)\b"
    for args, msg in [({}, "no rules"), ({"rules": [{"kind": "rule"}]}, "needs a \"requirement\""),
                      ({"rules": [{"requirement": "x", "importance": "high"}]}, "importance"),
                      ({"rules": [{"requirement": "x"}], "decision": "maybe"}, "decision"),
                      ({"rules": [{"requirement": "x"}], "decision": "supersede"}, "target_rule_id"),
                      ({"rules": [{"requirement": "x"}], "decision": "supersede", "target_rule_id": "zz"}, "no live rule"),
                      ({"rules": [{"requirement": "x", "kind": "fact", "check": {"tools": ["Bash"], "match": []}}]},
                       "facts are memory only")]:
        text, err = call(s, "torsyn_record", args)
        assert err and "NOT SAVED" in text and msg in text, (args, text)
    text, err = call(s, "torsyn_record", "not an object")  # type: ignore[arg-type]
    assert err


def test_record_memory_only_with_triggers_then_supersede_and_retire(project):
    s = Server(project)
    text, err = call(s, "torsyn_record", {"rules": [{
        "requirement": "Never edit an applied migration; add a new one",
        "triggers": {"paths": "migrations/**"}, "check": {}}]})
    assert not err and "memory only" in text and "shown right before tool calls on: files migrations/**" in text
    (rule,) = Library.load(project).rules
    assert rule.triggers == {"paths": ["migrations/**"]} and rule.check is None
    text, err = call(s, "torsyn_record", {"decision": "supersede", "target_rule_id": rule.id,
                                          "rules": [{"requirement": "Applied migrations are frozen: add a new one"}]})
    assert not err and f"replaced {rule.id}" in text
    lib = Library.load(project)
    assert lib.get(rule.id).status == SUPERSEDED
    new = lib.live()[0]
    text, err = call(s, "torsyn_retire", {"id": new.id, "reason": "user: we squash migrations now"})
    assert not err and Library.load(project).get(new.id).status == INACTIVE
    text, err = call(s, "torsyn_retire", {"id": new.id})
    assert err and "no live rule" in text


def test_dry_run_and_duplicates(project):
    s = Server(project)
    text, err = call(s, "torsyn_record", {**GOOD, "dry_run": True})
    assert not err and "DRY RUN OK" in text and Library.load(project).rules == []
    assert not call(s, "torsyn_record", GOOD)[1]
    text, err = call(s, "torsyn_record", GOOD)
    assert err and "already says exactly this" in text


def test_search_list_show(project):
    lib = Library.load(project)
    lib.add(Rule(id="r_mig", requirement="Run alembic for schema changes", keywords=["database migration"]))
    lib.add(Rule(id="r_ui", requirement="Components use Tailwind classes", importance=0.9))
    lib.save()
    s = Server(project)
    text, err = call(s, "torsyn_search", {"query": "database schema migration"})
    assert not err and text.startswith("- r_mig (lesson)")
    text, err = call(s, "torsyn_search", {"query": "kubernetes"})
    assert not err and "No lesson" in text
    assert call(s, "torsyn_search", {"query": " "})[1]
    text, _ = call(s, "torsyn_list", {})
    assert text.splitlines()[1] == "This project's rules:" and text.splitlines()[2].startswith("- r_ui")
    assert "trust the repo" in text
    text, err = call(s, "torsyn_show", {"id": "r_mig"})
    assert not err and json.loads(text)["requirement"].startswith("Run alembic")
    assert call(s, "torsyn_show", {"id": "nope"})[1]


def test_outside_any_project_lessons_are_personal(tmp_path, monkeypatch, isolated_home):
    monkeypatch.chdir(tmp_path)  # no git repo, no .torsyn
    s = Server(None)
    text, err = call(s, "torsyn_list", {})
    assert not err and "No lessons yet" in text
    text, err = call(s, "torsyn_record", {"rules": [{"requirement": "Answer in short sentences"}]})
    assert not err and "personal library" in text
    assert Library.personal().rules[0].requirement == "Answer in short sentences"
    assert not (tmp_path / ".torsyn").exists()  # nothing written into a random folder
    text, _ = call(s, "torsyn_list", {})
    assert "(lesson, personal) Answer in short sentences" in text


def test_project_lessons_go_to_the_repo_and_personal_ones_follow_you(tmp_path, isolated_home):
    repo = tmp_path / "repo"
    (repo / ".git").mkdir(parents=True)
    other = tmp_path / "other"
    (other / ".git").mkdir(parents=True)
    s = Server(None)
    text, err = call(s, "torsyn_record", {**GOOD, "project_dir": str(repo / "src") if (repo / "src").mkdir() is None else ""})
    assert not err and "project library" in text
    assert (repo / ".torsyn" / "library.json").exists() and "state.sqlite" in (repo / ".torsyn" / ".gitignore").read_text()
    text, err = call(s, "torsyn_record", {"scope": "personal", "project_dir": str(repo),
                                          "rules": [{"requirement": "Explain changes in plain words"}]})
    assert not err and "personal library" in text
    # in another repo: the personal lesson shows, the first repo's lesson does not
    text, _ = call(s, "torsyn_list", {"project_dir": str(other)})
    assert "Explain changes in plain words" in text and "pnpm" not in text
    # retire finds a personal lesson from anywhere
    rid = Library.personal().rules[0].id
    text, err = call(s, "torsyn_retire", {"id": rid, "project_dir": str(other)})
    assert not err and Library.personal().rules[0].status == INACTIVE


def test_stdio_round_trip(project):
    """As Claude Code runs it: a subprocess speaking newline-delimited JSON-RPC, garbage included."""
    msgs = [
        {"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18"}},
        {"jsonrpc": "2.0", "method": "notifications/initialized"},
        "this is not json",
        {"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "torsyn_record", "arguments": GOOD}},
        {"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "torsyn_list", "arguments": {}}},
    ]
    stdin = "\n".join(m if isinstance(m, str) else json.dumps(m) for m in msgs) + "\n"
    env = {**os.environ, "PYTHONPATH": SRC}
    p = subprocess.run([sys.executable, "-m", "torsyn", "mcp"], input=stdin.encode(), capture_output=True,
                       env=env, cwd=project / ".torsyn", timeout=30)  # started in a subfolder: finds the root
    assert p.returncode == 0, p.stderr
    replies = [json.loads(line) for line in p.stdout.decode().splitlines()]
    assert [r.get("id") for r in replies] == [1, None, 2, 3]
    assert replies[1]["error"]["code"] == -32700
    assert replies[2]["result"]["isError"] is False
    assert "Use pnpm" in replies[3]["result"]["content"][0]["text"]
