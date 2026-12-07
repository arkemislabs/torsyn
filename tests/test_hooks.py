"""End-to-end: real subprocesses, real stdin/stdout, as Claude Code would call them."""

import json
import os
import subprocess
import sys
from pathlib import Path

from torsyn.cli import main
from torsyn.library import Library, Rule
from torsyn.memory import Memory

SRC = str(Path(__file__).resolve().parents[1] / "src")


def run_hook(event, payload, root, **extra_env):
    payload = {"cwd": str(root), **payload}
    # TORSYN_LLM=api with no key = no backend, so tests never spawn a real background compile.
    env = {**os.environ, "PYTHONPATH": SRC, "CLAUDE_PROJECT_DIR": str(root), "TORSYN_LLM": "api", **extra_env}
    for k in ("ANTHROPIC_API_KEY", "ANTHROPIC_AUTH_TOKEN", "TORSYN_DISABLE"):
        if k not in extra_env:
            env.pop(k, None)
    p = subprocess.run(
        [sys.executable, "-m", "torsyn", "hook", event],
        input=json.dumps(payload), capture_output=True, text=True, env=env, timeout=30,
    )
    assert p.returncode == 0, p.stderr
    return json.loads(p.stdout) if p.stdout.strip() else None


def test_init_add_check_and_block(project, rule_file):
    root = str(project)
    assert main(["--root", root, "init"]) == 0
    assert main(["--root", root, "add-check", str(rule_file)]) == 0

    out = run_hook("pre-tool-use", {"tool_name": "Bash", "tool_input": {"command": "git push --force origin main"}}, project)
    hso = out["hookSpecificOutput"]
    assert hso["permissionDecision"] == "deny"
    assert "force-with-lease" in hso["permissionDecisionReason"]

    assert run_hook("pre-tool-use", {"tool_name": "Bash", "tool_input": {"command": "git push --force-with-lease"}}, project) is None
    assert run_hook("pre-tool-use", {"tool_name": "Read", "tool_input": {"file_path": "x"}}, project) is None

    mem = Memory(project)
    try:
        events = mem.events()
        assert len(events) == 1 and events[0][3] == "deny"
    finally:
        mem.close()


def test_warn_mode_does_not_block(project, rule_file):
    root = str(project)
    main(["--root", root, "add-check", str(rule_file)])
    rid = Library.load(project).rules[0].id
    main(["--root", root, "mode", rid, "warn"])
    out = run_hook("pre-tool-use", {"tool_name": "Bash", "tool_input": {"command": "git push -f"}}, project)
    hso = out["hookSpecificOutput"]
    assert "permissionDecision" not in hso and "Torsyn warning" in hso["additionalContext"]


def test_fail_open_on_corrupt_library(project):
    (project / ".torsyn" / "library.json").write_text("{not json", encoding="utf-8")
    out = run_hook("pre-tool-use", {"tool_name": "Bash", "tool_input": {"command": "rm -rf /"}}, project)
    assert out is None
    assert (project / ".torsyn" / "errors.log").exists()


def test_fail_open_on_garbage_stdin(project):
    env = {**os.environ, "PYTHONPATH": SRC, "CLAUDE_PROJECT_DIR": str(project)}
    p = subprocess.run([sys.executable, "-m", "torsyn", "hook", "pre-tool-use"], input="garbage",
                       capture_output=True, text=True, env=env, timeout=30)
    assert p.returncode == 0 and p.stdout == ""


def test_works_in_any_folder_with_personal_lessons(tmp_path, isolated_home):
    """Installed once for the user, the hooks work in folders that never ran `torsyn init`."""
    lib = Library.personal()
    lib.add(Rule(id="p1", requirement="Never force-push; use --force-with-lease.", status="active", scope="personal",
                 check={"tools": ["Bash"], "match": [{"field": "command", "regex": r"git push.*(--force\b|-f\b)"}],
                        "unless": [{"field": "command", "regex": "--force-with-lease"}]}))
    lib.save()
    folder = tmp_path / "anywhere"
    folder.mkdir()
    start = run_hook("session-start", {"cwd": str(folder)}, folder)["hookSpecificOutput"]["additionalContext"]
    assert "1 personal" in start and "p1 (enforced, personal)" in start and folder.as_posix() in start
    out = run_hook("pre-tool-use", {"cwd": str(folder), "tool_name": "Bash",
                                    "tool_input": {"command": "git push --force"}}, folder)
    assert out["hookSpecificOutput"]["permissionDecision"] == "deny"
    assert not (folder / ".torsyn").exists()


def test_prompt_hook_reminds_and_never_guesses(project):
    lib = Library.load(project)
    lib.add(Rule(id="r_pnpm", requirement="This repo uses pnpm for packages, never npm or yarn", kind="fact",
                 keywords=["install", "add dependency"]))
    lib.save()
    # no keyword matching: the same one-line reminder whatever the message says; the agent judges
    for prompt in ("install the date packages", "don't put secrets in config files", "add a login page"):
        ctx = run_hook("user-prompt-submit", {"prompt": prompt}, project)["hookSpecificOutput"]["additionalContext"]
        assert "torsyn_record" in ctx and "pnpm" not in ctx and len(ctx) < 250
    (project / ".torsyn" / "config.json").write_text('{"remind": false}', encoding="utf-8")
    assert run_hook("user-prompt-submit", {"prompt": "never commit .env files"}, project) is None


def test_session_start_shows_every_lesson_with_ids(project):
    lib = Library.load(project)
    lib.add(Rule(id="r1", requirement="Run tests with pytest -q before saying done", importance=0.9))
    lib.add(Rule(id="r2", requirement="Staging runs Postgres 14", kind="fact"))
    lib.save()
    text = run_hook("session-start", {}, project)["hookSpecificOutput"]["additionalContext"]
    assert "Torsyn is on" in text and "- r1 (lesson) Run tests" in text and "- r2 (fact)" in text
    assert "torsyn_record" in text and "trust the repo" in text


def test_session_start_on_empty_library_still_teaches_recording(project):
    text = run_hook("session-start", {}, project)["hookSpecificOutput"]["additionalContext"]
    assert "0 project lessons" in text and "torsyn_record" in text


def test_session_start_points_to_search_when_index_is_full(project):
    lib = Library.load(project)
    for i in range(30):
        lib.add(Rule(id=f"r{i}", requirement=f"Lesson {i}: " + "word " * 30))
    lib.save()
    (project / ".torsyn" / "config.json").write_text('{"index_chars": 1000}', encoding="utf-8")
    text = run_hook("session-start", {}, project)["hookSpecificOutput"]["additionalContext"]
    assert "more lessons are not listed" in text and "torsyn_search" in text


def test_disable_env_prevents_recursion(project, rule_file):
    main(["--root", str(project), "add-check", str(rule_file)])
    payload = {"tool_name": "Bash", "tool_input": {"command": "git push --force"}}
    assert run_hook("pre-tool-use", payload, project)  # blocks normally
    assert run_hook("pre-tool-use", payload, project, TORSYN_DISABLE="1") is None
    assert run_hook("user-prompt-submit", {"prompt": "never do that"}, project, TORSYN_DISABLE="1") is None


def test_just_in_time_lesson_once_per_session(project):
    root = str(project)
    assert main(["--root", root, "remember", "Never edit an applied migration; add a new one",
                 "--path", "migrations/**", "--keyword", "alembic"]) == 0
    call = {"session_id": "s1", "tool_name": "Edit",
            "tool_input": {"file_path": str(project / "migrations" / "0042_x.py"), "old_string": "a", "new_string": "b"}}
    out = run_hook("pre-tool-use", call, project)
    ctx = out["hookSpecificOutput"]["additionalContext"]
    assert "Never edit an applied migration" in ctx and "trust the repo" in ctx
    assert "permissionDecision" not in out["hookSpecificOutput"]  # a lesson informs, never blocks
    assert run_hook("pre-tool-use", call, project) is None  # already shown this session
    # a new session lists it at start AND reminds once right before the matching edit
    start = run_hook("session-start", {"session_id": "s2"}, project)
    assert "Never edit an applied migration" in start["hookSpecificOutput"]["additionalContext"]
    assert run_hook("pre-tool-use", {**call, "session_id": "s2"}, project)
    assert run_hook("pre-tool-use", {**call, "session_id": "s2"}, project) is None
