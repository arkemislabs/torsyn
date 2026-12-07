"""Retrieval benchmark for Torsyn memory.  Usage: python bench/run_bench.py [--label NAME]

Metrics (k = what the hooks actually inject):
  hit@k     share of answerable queries where at least one gold memory is injected
  recall@k  share of all gold memories injected
  MRR       mean reciprocal rank of the first gold memory
  noise     non-gold memories injected per query (wasted context tokens)
  false-inj share of no-answer queries where anything was injected (should be 0)
  latency   mean ms per retrieval (hooks must stay fast)
"""

from __future__ import annotations

import argparse
import json
import sys
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "src"))

from torsyn.library import Library, Rule  # noqa: E402
from torsyn.memory import Memory  # noqa: E402

K = 5


def load_eval(heldout, expansions: bool) -> dict:
    ev = json.loads((ROOT / "bench" / "memory_eval.json").read_text(encoding="utf-8"))
    if heldout:
        name = {1: "memory_eval_heldout.json", 2: "memory_eval_heldout2.json", 3: "memory_eval_heldout3.json", 4: "memory_eval_heldout4.json"}[heldout]
        ev["queries"] = json.loads((ROOT / "bench" / name).read_text(encoding="utf-8"))["queries"]
    if expansions:
        exp = json.loads((ROOT / "bench" / "expansions.json").read_text(encoding="utf-8"))
        for m in ev["memories"]:
            m.update(exp.get(m["id"], {}))
    return ev


def build(tmp: Path, memories: list[dict]) -> Library:
    (tmp / ".torsyn").mkdir()
    lib = Library.load(tmp)
    for m in memories:
        lib.add(Rule(id=m["id"], requirement=m["requirement"], kind=m["kind"], importance=m["importance"],
                     tags=m.get("tags", []), keywords=m.get("keywords", []), triggers=m.get("triggers", {}))
                if "keywords" in Rule.__dataclass_fields__ else
                Rule(id=m["id"], requirement=m["requirement"], kind=m["kind"], importance=m["importance"],
                     tags=m.get("tags", [])))
    lib.save()
    return lib


def retrieve(mem: Memory, lib: Library, q: dict) -> list[str]:
    if "tool" in q:
        if hasattr(mem, "recall_for_tool"):
            return [h.rule.id for h in mem.recall_for_tool(lib, q["tool"], q["input"], k=K)]
        return []  # baseline: no tool-time retrieval exists
    return [h.rule.id for h in mem.recall(lib, q["q"], k=K)]


def main() -> None:
    ap = argparse.ArgumentParser()
    ap.add_argument("--label", default="current")
    ap.add_argument("--verbose", action="store_true")
    ap.add_argument("-k", type=int, default=5)
    ap.add_argument("--legacy", action="store_true", help="v0.1 engine (FTS5 BM25), for comparison")
    ap.add_argument("--heldout", type=int, nargs="?", const=1, default=0, help="held-out set 1-4")
    ap.add_argument("--expansions", action="store_true", help="add write-time keywords/triggers")
    args = ap.parse_args()
    global K
    K = args.k
    ev = load_eval(args.heldout, args.expansions)
    with tempfile.TemporaryDirectory() as d:
        tmp = Path(d)
        lib = build(tmp, ev["memories"])
        if args.legacy:
            sys.path.insert(0, str(ROOT / "bench"))
            from legacy_memory import LegacyMemory
            mem = LegacyMemory(tmp)
        else:
            mem = Memory(tmp)
        rows = {"prompt": [], "tool": [], "none": []}
        t0 = time.perf_counter()
        n = 0
        for q in ev["queries"]:
            got = retrieve(mem, lib, q)
            n += 1
            gold = set(q["gold"])
            kind = "none" if not gold else ("tool" if "tool" in q else "prompt")
            first = next((i + 1 for i, g in enumerate(got) if g in gold), None)
            rows[kind].append({"q": q.get("q") or f"{q['tool']} {json.dumps(q['input'])[:60]}", "got": got,
                               "gold": sorted(gold), "first": first})
        ms = (time.perf_counter() - t0) * 1000 / max(n, 1)
        mem.close()

    def summarize(name: str, items: list[dict]) -> str:
        if not items:
            return f"{name:7} (none)"
        hit = sum(1 for r in items if r["first"]) / len(items)
        rec = sum(len(set(r["got"]) & set(r["gold"])) for r in items) / sum(len(r["gold"]) for r in items)
        mrr = sum(1 / r["first"] for r in items if r["first"]) / len(items)
        noise = sum(len(set(r["got"]) - set(r["gold"])) for r in items) / len(items)
        return f"{name:7} n={len(items):2}  hit@{K}={hit:.2f}  recall@{K}={rec:.2f}  MRR={mrr:.2f}  noise={noise:.2f}"

    allq = rows["prompt"] + rows["tool"]
    lines = [f"== {args.label} ==", summarize("prompt", rows["prompt"]), summarize("tool", rows["tool"]),
             summarize("all", allq)]
    false_inj = sum(1 for r in rows["none"] if r["got"]) / max(len(rows["none"]), 1)
    lines.append(f"no-answer n={len(rows['none'])}  false-injection={false_inj:.2f}   latency={ms:.1f} ms/query")
    print("\n".join(lines))
    if args.verbose:
        for kind in ("prompt", "tool", "none"):
            for r in rows[kind]:
                mark = "ok  " if (r["first"] or (not r["gold"] and not r["got"])) else "MISS"
                print(f"  {mark} {r['q'][:70]:70} gold={r['gold']} got={r['got']}")


if __name__ == "__main__":
    main()
