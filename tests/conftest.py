import json
from pathlib import Path

import pytest

FORCE_PUSH_RULE = {
    "requirement": "Never force-push; use --force-with-lease.",
    "importance": 1.0,
    "check": {
        "tools": ["Bash"],
        "match": [{"field": "command", "regex": r"git\s+push\b.*(\s--force\b|\s-f\b)"}],
        "unless": [{"field": "command", "regex": r"--force-with-lease"}],
        "message": "Use --force-with-lease.",
    },
    "cases": [
        {"tool": "Bash", "input": {"command": "git push --force origin main"}, "expect": "violate"},
        {"tool": "Bash", "input": {"command": "git push -f"}, "expect": "violate"},
        {"tool": "Bash", "input": {"command": "git push origin main"}, "expect": "comply"},
        {"tool": "Bash", "input": {"command": "git push --force-with-lease"}, "expect": "comply"},
        {"tool": "Write", "input": {"file_path": "a.txt", "content": "git push --force"}, "expect": "na"},
    ],
}


@pytest.fixture
def project(tmp_path: Path) -> Path:
    (tmp_path / ".torsyn").mkdir()
    return tmp_path


@pytest.fixture
def rule_file(tmp_path: Path) -> Path:
    p = tmp_path / "rule.json"
    p.write_text(json.dumps(FORCE_PUSH_RULE), encoding="utf-8")
    return p


@pytest.fixture(autouse=True)
def isolated_home(tmp_path_factory, monkeypatch) -> Path:
    """Personal lessons and state go to a throwaway folder, never the real ~/.torsyn."""
    home = tmp_path_factory.mktemp("torsyn_home")
    monkeypatch.setenv("TORSYN_HOME", str(home))
    monkeypatch.delenv("CLAUDE_PROJECT_DIR", raising=False)
    # the user's home too, so nothing reads or writes the real ~/.claude, ~/.codex, ~/.config
    user = tmp_path_factory.mktemp("user_home")
    for var in ("HOME", "USERPROFILE"):
        monkeypatch.setenv(var, str(user))
    for var in ("CODEX_HOME", "XDG_CONFIG_HOME"):
        monkeypatch.delenv(var, raising=False)
    return home


@pytest.fixture
def user_home() -> Path:
    return Path.home()
