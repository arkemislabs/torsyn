"""Call Torsyn's MCP server over real stdio, the way an MCP client does (for tests and debugging).

    python tools/mcp_call.py --root <repo> --list
    python tools/mcp_call.py --root <repo> <tool_name> <arguments.json>     (or - for stdin)
"""

from __future__ import annotations

import argparse
import json
import os
import subprocess
import sys
from pathlib import Path

SRC = Path(__file__).resolve().parents[1] / "src"


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--root", default=".")
    ap.add_argument("--list", action="store_true")
    ap.add_argument("tool", nargs="?")
    ap.add_argument("args", nargs="?")
    a = ap.parse_args()
    msgs = [{"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18",
             "capabilities": {}, "clientInfo": {"name": "mcp_call", "version": "0"}}},
            {"jsonrpc": "2.0", "method": "notifications/initialized"}]
    if a.list:
        msgs.append({"jsonrpc": "2.0", "id": 2, "method": "tools/list"})
    else:
        raw = sys.stdin.read() if a.args in (None, "-") else Path(a.args).read_text(encoding="utf-8")
        sys.path.insert(0, str(SRC))
        from torsyn.compiler import loads_proposal  # lenient: shells halve backslashes in hand-written JSON

        msgs.append({"jsonrpc": "2.0", "id": 2, "method": "tools/call",
                     "params": {"name": a.tool, "arguments": loads_proposal(raw or "{}")[0]}})
    env = {**os.environ, "PYTHONPATH": str(SRC)}
    p = subprocess.run([sys.executable, "-m", "torsyn", "mcp"], cwd=a.root, env=env, timeout=60,
                       input="\n".join(json.dumps(m) for m in msgs).encode() + b"\n", capture_output=True)
    replies = {r.get("id"): r for r in map(json.loads, p.stdout.decode("utf-8").splitlines())}
    reply = replies.get(2, {})
    if "error" in reply:
        print(f"PROTOCOL ERROR: {reply['error']}")
        return 2
    res = reply.get("result", {})
    if a.list:
        for t in res.get("tools", []):
            print(f"## {t['name']}\n{t['description']}\ninput schema: {json.dumps(t['inputSchema'])}\n")
        return 0
    print(("TOOL ERROR (isError=true):\n" if res.get("isError") else "") + res["content"][0]["text"])
    return 1 if res.get("isError") else 0


if __name__ == "__main__":
    sys.exit(main())
