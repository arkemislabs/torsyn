"""Model backends for the compiler. Only learning (correction -> check) needs a model;
enforcement and memory never do.

Backends, chosen by TORSYN_LLM (default "auto"):
  claude-cli  the Claude Code CLI in headless mode (`claude -p --json-schema`): uses the developer's
              existing Claude login/subscription, so no API key.
  api         the Anthropic SDK with ANTHROPIC_API_KEY (for CI or machines without Claude Code).
  auto        claude-cli if `claude` is on PATH, falling back to api if a key is set.
"""

from __future__ import annotations

import json
import os
import shutil
import subprocess
import tempfile
from typing import Any, Protocol

DEFAULT_API_MODEL = "claude-sonnet-5-5"
CLI_TIMEOUT_S = 300
DISABLE_ENV = "TORSYN_DISABLE"  # set for child processes so Torsyn's own hooks stay quiet


class LLM(Protocol):
    def __call__(self, system: str, messages: list[dict[str, Any]], schema: dict[str, Any]) -> dict[str, Any]: ...


class BackendError(RuntimeError):
    pass


# ---------------------------------------------------------------- Anthropic API

def has_api_key() -> bool:
    return bool(os.environ.get("ANTHROPIC_API_KEY") or os.environ.get("ANTHROPIC_AUTH_TOKEN"))


def anthropic_llm(model: str | None = None) -> LLM:
    """Structured-output caller backed by the official Anthropic SDK."""
    try:
        import anthropic  # optional dependency: pip install torsyn[llm]
    except ImportError as e:
        raise BackendError("the api backend needs the anthropic package: pip install \"torsyn[llm]\"") from e

    client = anthropic.Anthropic()
    model = model or os.environ.get("TORSYN_MODEL", DEFAULT_API_MODEL)

    def call(system: str, messages: list[dict[str, Any]], schema: dict[str, Any]) -> dict[str, Any]:
        resp = client.messages.create(
            model=model,
            max_tokens=8000,
            system=system,
            messages=messages,
            output_config={"format": {"type": "json_schema", "schema": schema}},
        )
        if resp.stop_reason in ("max_tokens", "refusal"):
            raise BackendError(f"compile stopped early: {resp.stop_reason}")
        text = next(b.text for b in resp.content if b.type == "text")
        return json.loads(text)

    return call


# ---------------------------------------------------------------- Claude Code CLI

def find_claude() -> str | None:
    return os.environ.get("TORSYN_CLAUDE_BIN") or shutil.which("claude")


def flatten(messages: list[dict[str, Any]]) -> str:
    """The CLI takes one prompt, so a multi-turn exchange is replayed as a tagged transcript."""
    if len(messages) == 1:
        return str(messages[0]["content"])
    parts = [f"<{m['role']}>\n{m['content']}\n</{m['role']}>" for m in messages]
    return "\n\n".join(parts) + "\n\nRespond to the final <user> turn above."


def _parse_json_text(text: str) -> dict[str, Any]:
    text = text.strip()
    if text.startswith("```"):
        text = text.split("\n", 1)[1].rsplit("```", 1)[0]
    return json.loads(text)


def parse_cli_output(stdout: str) -> dict[str, Any]:
    try:
        data = json.loads(stdout)
    except ValueError as e:
        raise BackendError(f"claude CLI returned non-JSON output: {stdout[:300]!r}") from e
    if isinstance(data, list):  # stream-style output: take the final result event
        data = next((d for d in reversed(data) if isinstance(d, dict) and d.get("type") == "result"), {})
    if data.get("is_error"):
        msg = str(data.get("result") or data.get("subtype") or "unknown error")
        if ("auth" in msg.lower() or "login" in msg.lower()) and "setup-token" not in msg:
            msg += "\n(For background learning without a browser, run `claude setup-token` and set CLAUDE_CODE_OAUTH_TOKEN.)"
        raise BackendError(f"claude CLI error: {msg}")
    out = data.get("structured_output")
    if isinstance(out, dict):
        return out
    result = data.get("result")
    if isinstance(result, dict):
        return result
    if isinstance(result, str) and result.strip():
        try:
            return _parse_json_text(result)
        except ValueError as e:
            raise BackendError(f"claude CLI result was not JSON: {result[:300]!r}") from e
    raise BackendError("claude CLI returned no structured output")


def claude_cli_llm(model: str | None = None, exe: str | None = None, timeout: int = CLI_TIMEOUT_S) -> LLM:
    exe = exe or find_claude()
    if not exe:
        raise BackendError("Claude Code CLI not found on PATH")
    model = model or os.environ.get("TORSYN_MODEL")  # default: whatever the developer's Claude Code uses

    def call(system: str, messages: list[dict[str, Any]], schema: dict[str, Any]) -> dict[str, Any]:
        env = {**os.environ, DISABLE_ENV: "1"}
        # Run in an empty dir with no tools and no MCP servers: a pure "think and answer" call
        # that cannot touch the repo and does not load the project's hooks or CLAUDE.md.
        with tempfile.TemporaryDirectory(prefix="torsyn-") as d:
            cmd = [
                exe, "-p",
                "--output-format", "json",
                "--json-schema", json.dumps(schema, separators=(",", ":")),
                "--system-prompt", system,
                "--tools", "",
                "--strict-mcp-config",
                "--no-session-persistence",
            ]
            if model:
                cmd += ["--model", model]
            try:
                p = subprocess.run(
                    cmd, input=flatten(messages), capture_output=True, text=True, encoding="utf-8",
                    errors="replace", env=env, cwd=d, timeout=timeout,
                )
            except subprocess.TimeoutExpired as e:
                raise BackendError(f"claude CLI timed out after {timeout}s") from e
        if not p.stdout.strip():
            raise BackendError(f"claude CLI failed (exit {p.returncode}): {p.stderr.strip()[:500]}")
        return parse_cli_output(p.stdout)

    return call


# ---------------------------------------------------------------- selection

def _fallback(primary: LLM, secondary: LLM) -> LLM:
    state = {"use_secondary": False}

    def call(system: str, messages: list[dict[str, Any]], schema: dict[str, Any]) -> dict[str, Any]:
        if not state["use_secondary"]:
            try:
                return primary(system, messages, schema)
            except BackendError:
                state["use_secondary"] = True  # stick with the working backend for this run
        return secondary(system, messages, schema)

    return call


def backend_available() -> bool:
    choice = os.environ.get("TORSYN_LLM", "auto")
    if choice == "api":
        return has_api_key()
    if choice == "claude-cli":
        return find_claude() is not None
    return find_claude() is not None or has_api_key()


def select_llm() -> LLM:
    choice = os.environ.get("TORSYN_LLM", "auto")
    if choice == "api":
        return anthropic_llm()
    if choice == "claude-cli":
        return claude_cli_llm()
    if choice != "auto":
        raise BackendError(f"unknown TORSYN_LLM={choice!r} (use auto, claude-cli or api)")
    cli = claude_cli_llm() if find_claude() else None
    if cli and has_api_key():
        return _fallback(cli, anthropic_llm())
    if cli:
        return cli
    if has_api_key():
        return anthropic_llm()
    raise BackendError(
        "No model available for learning. Install Claude Code and sign in (`claude auth login`), "
        "or set ANTHROPIC_API_KEY. Blocking and memory work without either."
    )
