import json
import os
import subprocess

import pytest

from torsyn import llm
from torsyn.llm import BackendError, claude_cli_llm, flatten, parse_cli_output, select_llm

SCHEMA = {"type": "object", "properties": {"ok": {"type": "boolean"}}, "required": ["ok"]}


def test_cli_command_env_and_cwd(monkeypatch):
    seen = {}

    def fake_run(cmd, **kw):
        seen.update(cmd=cmd, **kw)
        seen["cwd_existed"] = os.path.isdir(kw["cwd"])
        out = {"type": "result", "is_error": False, "result": "", "structured_output": {"ok": True}}
        return subprocess.CompletedProcess(cmd, 0, json.dumps(out), "")

    monkeypatch.setattr(llm.subprocess, "run", fake_run)
    call = claude_cli_llm(exe="claude-fake", model="sonnet")
    assert call("SYS", [{"role": "user", "content": "hello"}], SCHEMA) == {"ok": True}

    cmd = seen["cmd"]
    assert cmd[:2] == ["claude-fake", "-p"]
    assert json.loads(cmd[cmd.index("--json-schema") + 1]) == SCHEMA
    assert cmd[cmd.index("--system-prompt") + 1] == "SYS"
    assert cmd[cmd.index("--tools") + 1] == ""          # no tools: cannot touch the repo
    assert "--strict-mcp-config" in cmd and "--no-session-persistence" in cmd
    assert cmd[cmd.index("--model") + 1] == "sonnet"
    assert seen["input"] == "hello"
    assert seen["env"]["TORSYN_DISABLE"] == "1"          # our hooks stay quiet in the child
    assert seen["cwd_existed"] and not os.path.isdir(seen["cwd"])  # temp dir, cleaned up


def test_cli_failure_without_output(monkeypatch):
    monkeypatch.setattr(llm.subprocess, "run", lambda cmd, **kw: subprocess.CompletedProcess(cmd, 1, "", "boom"))
    with pytest.raises(BackendError, match="boom"):
        claude_cli_llm(exe="x")("s", [{"role": "user", "content": "u"}], SCHEMA)


def test_parse_auth_error_is_explained():
    out = json.dumps({"type": "result", "is_error": True, "result": "Failed to authenticate: run claude auth login"})
    with pytest.raises(BackendError, match="setup-token"):
        parse_cli_output(out)


def test_parse_falls_back_to_result_text():
    out = json.dumps({"type": "result", "is_error": False, "result": '```json\n{"ok": false}\n```'})
    assert parse_cli_output(out) == {"ok": False}
    with pytest.raises(BackendError):
        parse_cli_output("not json")


def test_flatten_multiturn():
    text = flatten([{"role": "user", "content": "a"}, {"role": "assistant", "content": "b"}, {"role": "user", "content": "c"}])
    assert text.index("<user>\na") < text.index("<assistant>\nb") < text.index("<user>\nc")
    assert text.endswith("final <user> turn above.")


def test_select_prefers_cli_and_falls_back_to_api(monkeypatch):
    calls = []
    monkeypatch.setenv("TORSYN_LLM", "auto")
    monkeypatch.setattr(llm, "find_claude", lambda: "claude")
    monkeypatch.setattr(llm, "has_api_key", lambda: True)

    def broken_cli(**_):
        def call(*a):
            calls.append("cli")
            raise BackendError("expired login")
        return call

    def api(**_):
        def call(*a):
            calls.append("api")
            return {"ok": True}
        return call

    monkeypatch.setattr(llm, "claude_cli_llm", broken_cli)
    monkeypatch.setattr(llm, "anthropic_llm", api)
    m = select_llm()
    assert m("s", [], SCHEMA) == {"ok": True} and m("s", [], SCHEMA) == {"ok": True}
    assert calls == ["cli", "api", "api"]  # sticks with the backend that works


def test_select_with_nothing_available(monkeypatch):
    monkeypatch.setenv("TORSYN_LLM", "auto")
    monkeypatch.setattr(llm, "find_claude", lambda: None)
    monkeypatch.setattr(llm, "has_api_key", lambda: False)
    assert not llm.backend_available()
    with pytest.raises(BackendError, match="claude auth login"):
        select_llm()
