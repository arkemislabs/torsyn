import json

from torsyn.install import MARKER, init, settings_path, uninstall_hooks


def test_init_is_idempotent_and_preserves_user_hooks(tmp_path):
    path = settings_path(tmp_path, shared=False)
    path.parent.mkdir()
    user_hook = {"matcher": "Bash", "hooks": [{"type": "command", "command": "echo mine"}]}
    path.write_text(json.dumps({"hooks": {"PreToolUse": [user_hook]}, "model": "x"}), encoding="utf-8")

    init(tmp_path)
    init(tmp_path)
    data = json.loads(path.read_text(encoding="utf-8"))
    pre = data["hooks"]["PreToolUse"]
    ours = [h for e in pre for h in e["hooks"] if MARKER in h["command"]]
    assert len(ours) == 1 and user_hook in pre and data["model"] == "x"
    assert set(data["hooks"]) == {"PreToolUse", "UserPromptSubmit", "SessionStart"}
    assert (tmp_path / ".torsyn" / "library.json").exists()
    assert "state.sqlite" in (tmp_path / ".torsyn" / ".gitignore").read_text()

    uninstall_hooks(tmp_path)
    data = json.loads(path.read_text(encoding="utf-8"))
    assert data["hooks"] == {"PreToolUse": [user_hook]}


def test_shared_uses_portable_command(tmp_path):
    init(tmp_path, shared=True)
    data = json.loads(settings_path(tmp_path, shared=True).read_text(encoding="utf-8"))
    cmd = data["hooks"]["SessionStart"][0]["hooks"][0]["command"]
    assert cmd == "python -m torsyn hook session-start"


def test_init_registers_mcp_server_and_uninstall_removes_only_ours(tmp_path):
    mcp = tmp_path / ".mcp.json"
    mcp.write_text(json.dumps({"mcpServers": {"other": {"command": "x"}}}), encoding="utf-8")
    init(tmp_path)
    init(tmp_path)
    servers = json.loads(mcp.read_text(encoding="utf-8"))["mcpServers"]
    assert set(servers) == {"other", "torsyn"} and servers["torsyn"]["args"] == ["-m", "torsyn", "mcp"]
    settings = json.loads(settings_path(tmp_path, shared=False).read_text(encoding="utf-8"))
    assert settings["enabledMcpjsonServers"] == ["torsyn"] and settings["permissions"]["allow"] == ["mcp__torsyn"]

    uninstall_hooks(tmp_path)
    assert json.loads(mcp.read_text(encoding="utf-8")) == {"mcpServers": {"other": {"command": "x"}}}
    settings = json.loads(settings_path(tmp_path, shared=False).read_text(encoding="utf-8"))
    assert "enabledMcpjsonServers" not in settings and "permissions" not in settings


def test_shared_mcp_uses_portable_python(tmp_path):
    init(tmp_path, shared=True)
    assert json.loads((tmp_path / ".mcp.json").read_text(encoding="utf-8"))["mcpServers"]["torsyn"]["command"] == "python"
