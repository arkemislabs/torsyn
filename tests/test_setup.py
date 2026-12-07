"""`torsyn setup`: global, idempotent, reversible. Every test runs in a throwaway home folder."""

import json
from pathlib import Path

from torsyn.hooks import pre_tool_use, tool_calls
from torsyn.install import MARKER, init, user_level_on
from torsyn.library import Library, Rule, find_project
from torsyn.setup import INSTRUCTIONS_MD, MD_START, TOML_START, Setup, remove_block_text, upsert_block

PY = "/usr/bin/python3"


class FakeRun:
    def __init__(self, code=0):
        self.calls, self.code = [], code

    def __call__(self, argv, **kw):
        self.calls.append(argv)
        return type("R", (), {"returncode": self.code})()


def make(home: Path, have=(), run=None) -> Setup:
    return Setup(home=home, python=PY, which=lambda n: f"/bin/{n}" if n in have else None, run=run or FakeRun())


def hooks_of(path: Path) -> dict:
    return json.loads(path.read_text(encoding="utf-8"))["hooks"]


def test_nothing_installed_touches_nothing(tmp_path):
    reports = make(tmp_path).all()
    assert not any(r.found for r in reports)
    assert list(tmp_path.iterdir()) == []


def test_claude_code_gets_hooks_permission_and_user_mcp(tmp_path):
    (tmp_path / ".claude").mkdir()
    settings = tmp_path / ".claude" / "settings.json"
    settings.write_text(json.dumps({"theme": "dark", "permissions": {"allow": ["Bash(ls)"]},
                                    "hooks": {"PreToolUse": [{"matcher": "Bash", "hooks": [
                                        {"type": "command", "command": "my-own-hook"}]}]}}))
    run = FakeRun()
    rep = make(tmp_path, have=("claude",), run=run).claude()
    data = json.loads(settings.read_text())
    assert data["theme"] == "dark" and data["permissions"]["allow"] == ["Bash(ls)", "mcp__torsyn"]
    pre = data["hooks"]["PreToolUse"]
    assert pre[0]["hooks"][0]["command"] == "my-own-hook"  # the user's hook is kept
    assert MARKER in pre[1]["hooks"][0]["command"] and pre[1]["matcher"] == "Bash|Edit|Write|MultiEdit"
    assert {"SessionStart", "UserPromptSubmit"} <= set(data["hooks"])
    assert run.calls[-1] == ["/bin/claude", "mcp", "add", "-s", "user", "torsyn", "--", PY, "-m", "torsyn", "mcp"]
    assert rep.found and not any("failed" in t for t in rep.todo)
    assert user_level_on(tmp_path)


def test_setup_twice_changes_nothing_and_remove_restores(tmp_path):
    (tmp_path / ".claude").mkdir()
    (tmp_path / ".codex").mkdir()
    (tmp_path / ".gemini").mkdir()
    (tmp_path / ".claude" / "settings.json").write_text(json.dumps({"theme": "dark"}))
    (tmp_path / ".codex" / "config.toml").write_text('model = "gpt-5"\n')
    (tmp_path / ".codex" / "AGENTS.md").write_text("# My notes\n")
    s = make(tmp_path)
    s.all()
    snap = {p: p.read_text() for p in tmp_path.rglob("*") if p.is_file()}
    s.all()
    assert {p: p.read_text() for p in tmp_path.rglob("*") if p.is_file()} == snap
    s.all(remove=True)
    assert json.loads((tmp_path / ".claude" / "settings.json").read_text()) == {"theme": "dark", "permissions": {"allow": []}}
    assert (tmp_path / ".codex" / "config.toml").read_text().strip() == 'model = "gpt-5"'
    assert (tmp_path / ".codex" / "AGENTS.md").read_text() == "# My notes\n"
    assert not (tmp_path / ".gemini" / "GEMINI.md").exists()
    assert "torsyn" not in json.dumps(json.loads((tmp_path / ".gemini" / "settings.json").read_text()))
    assert not user_level_on(tmp_path)


def test_claude_without_cli_writes_user_mcp_config(tmp_path):
    (tmp_path / ".claude").mkdir()
    (tmp_path / ".claude.json").write_text(json.dumps({"numStartups": 3}))
    make(tmp_path).claude()
    cfg = json.loads((tmp_path / ".claude.json").read_text())
    assert cfg["numStartups"] == 3 and cfg["mcpServers"]["torsyn"]["args"] == ["-m", "torsyn", "mcp"]


def test_codex_gets_hooks_mcp_and_instructions(tmp_path):
    (tmp_path / ".codex").mkdir()
    rep = make(tmp_path).codex()
    hooks = hooks_of(tmp_path / ".codex" / "hooks.json")
    assert hooks["PreToolUse"][0]["matcher"] == "Bash|apply_patch|Edit|Write"
    toml = (tmp_path / ".codex" / "config.toml").read_text()
    assert TOML_START in toml and "[mcp_servers.torsyn]" in toml and f"command = '{PY}'" in toml
    assert MD_START in (tmp_path / ".codex" / "AGENTS.md").read_text()
    assert any("/hooks" in t for t in rep.todo)


def test_codex_leaves_a_hand_written_server_alone(tmp_path):
    (tmp_path / ".codex").mkdir()
    (tmp_path / ".codex" / "config.toml").write_text("[mcp_servers.torsyn]\ncommand = 'x'\n")
    rep = make(tmp_path).codex()
    assert (tmp_path / ".codex" / "config.toml").read_text().count("[mcp_servers.torsyn]") == 1
    assert any("already has" in t for t in rep.todo)


def test_unparseable_config_is_never_rewritten(tmp_path):
    (tmp_path / ".cursor").mkdir()
    bad = '{ // my comment\n "mcpServers": {} }'
    (tmp_path / ".cursor" / "mcp.json").write_text(bad)
    rep = make(tmp_path).cursor()
    assert (tmp_path / ".cursor" / "mcp.json").read_text() == bad
    assert any("left alone" in t for t in rep.todo)


def test_opencode_and_jsonc(tmp_path):
    oc = tmp_path / ".config" / "opencode"
    oc.mkdir(parents=True)
    make(tmp_path).opencode()
    cfg = json.loads((oc / "opencode.json").read_text())
    assert cfg["mcp"]["torsyn"] == {"type": "local", "command": [PY, "-m", "torsyn", "mcp"], "enabled": True}
    assert MD_START in (oc / "AGENTS.md").read_text()
    (oc / "opencode.json").unlink()
    (oc / "opencode.jsonc").write_text("// comments\n{}")
    rep = make(tmp_path).opencode()
    assert rep.found and any("by hand" in t for t in rep.todo) and not (oc / "opencode.json").exists()


def test_instruction_block_is_replaced_not_duplicated(tmp_path):
    f = tmp_path / "AGENTS.md"
    f.write_text("intro\n")
    upsert_block(f, INSTRUCTIONS_MD)
    upsert_block(f, INSTRUCTIONS_MD.replace("Torsyn:", "Torsyn (v2):"))
    text = f.read_text()
    assert text.count(MD_START) == 1 and "Torsyn (v2):" in text and text.startswith("intro")
    assert remove_block_text(text) == "intro\n"


def test_project_init_does_not_double_the_user_hooks(tmp_path):
    home = tmp_path / "home"
    (home / ".claude").mkdir(parents=True)
    make(home).claude()
    repo = tmp_path / "repo"
    repo.mkdir()
    notes = init(repo, home=home)
    assert any("already on" in n for n in notes)
    assert not (repo / ".claude" / "settings.local.json").exists()


# ---------------------------------------------------------------- Codex tool calls

PATCH = """*** Begin Patch
*** Add File: src/new.py
+print("hi")
*** Update File: src/old.py
@@
-x = 1
+x = 2
*** End Patch"""


def test_apply_patch_becomes_writes_and_edits():
    calls = tool_calls("apply_patch", {"command": PATCH})
    assert calls == [("Write", {"file_path": "src/new.py", "content": 'print("hi")'}),
                     ("Edit", {"file_path": "src/old.py", "old_string": "x = 1", "new_string": "x = 2"})]
    assert tool_calls("shell", {"command": ["git", "push", "-f"]}) == [("Bash", {"command": "git push -f"})]


def test_codex_patch_that_breaks_a_rule_is_blocked(tmp_path):
    (tmp_path / ".torsyn").mkdir()
    lib = Library.load(tmp_path)
    lib.add(Rule(id="r1", requirement="No print() in src; use the logger.", status="active",
                 check={"tools": ["Write", "Edit"], "paths": ["src/**"],
                        "match": [{"field": "content", "regex": r"\bprint\("}]}))
    lib.save()
    out = pre_tool_use({"tool_name": "apply_patch", "tool_input": {"command": PATCH}}, tmp_path)
    assert out["hookSpecificOutput"]["permissionDecision"] == "deny" and "r1" in out["hookSpecificOutput"]["permissionDecisionReason"]


def test_home_folder_is_never_a_project_even_with_git(user_home):
    (user_home / ".git").mkdir(exist_ok=True)
    sub = user_home / "notes"
    sub.mkdir(exist_ok=True)
    assert find_project(sub) is None
