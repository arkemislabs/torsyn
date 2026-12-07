"""Command line interface: `torsyn <command>` (or `python -m torsyn <command>`)."""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path

from torsyn import __version__, checks
from torsyn.library import ACTIVE, GUIDANCE, INACTIVE, Library, Rule, find_project, new_id, now_iso
from torsyn.memory import Memory


def _root(args: argparse.Namespace) -> Path:
    if getattr(args, "root", None):
        return Path(args.root).resolve()
    cwd = Path.cwd().resolve()
    for cand in (cwd, *cwd.parents):
        if (cand / ".torsyn").is_dir():
            return cand
    return cwd


def _project(args: argparse.Namespace) -> Path | None:
    """The project you're in (or --root), or None outside any project."""
    if getattr(args, "root", None):
        return Path(args.root).resolve()
    return find_project(Path.cwd())


def _owner(args: argparse.Namespace) -> Library | None:
    lib = Library.owner(_project(args), args.id)
    if lib is None:
        print(f"no rule {args.id} (torsyn list shows the ids)", file=sys.stderr)
    return lib


def _label(r: Rule) -> str:
    if r.enforced:
        return "ENFORCED/warn" if r.mode == "warn" else "ENFORCED"
    if r.expired:
        return "ENDED"
    if r.live:
        return r.kind.upper() if r.kind in ("fact", "decision") else "LESSON (memory, never blocks)"
    return r.status.upper()


def _print_rule(r: Rule) -> None:
    mine = ", personal" if r.scope == "personal" else ""
    until = f", until {r.expires_at[:10]}" if r.expires_at and not r.expired else ""
    print(f"{r.id}  [{_label(r)}{mine}{until}]  imp={r.importance:.1f}  {r.requirement}")


def _report(res, quiet: bool = False) -> None:  # noqa: ANN001
    if quiet:
        return
    print(f"decision: {res.decision} ({res.reason})" + (f"  rounds={res.rounds}" if res.rounds else ""))
    for r in res.added:
        _print_rule(r)
    for old in res.superseded:
        print(f"superseded: {old}")
    for p in res.problems:
        print(f"  validation: {p}")


# ---------------------------------------------------------------- commands

def cmd_init(args: argparse.Namespace) -> int:
    from torsyn.install import init

    for note in init(_root(args), shared=args.shared):
        print(note)
    print("Done. Restart Claude Code in this repo so it loads the torsyn server. Then just correct your agent: "
          "it records the lesson itself, and enforceable ones are checked before every tool call.")
    return 0


def cmd_setup(args: argparse.Namespace) -> int:
    from torsyn.setup import Setup

    s = Setup()
    if args.manual:
        print(s.manual())
        return 0
    only = [t.strip().lower() for t in args.only.split(",")] if args.only else None
    reports = s.all(remove=args.remove, only=only)
    found = [r for r in reports if r.found]
    if not found:
        print("No coding tool found on this computer (looked for Claude Code, Codex, OpenCode, Cursor, Gemini CLI).")
        print("If you use another one, follow `torsyn setup --manual`.")
        return 1
    for r in found:
        print(f"\n{r.tool}:")
        for d in r.done:
            print(f"  done: {d}")
        for t in r.todo:
            print(f"  to do: {t}")
    missing = [r.tool for r in reports if not r.found]
    if missing and not args.remove:
        print(f"\nNot found on this computer (skipped): {', '.join(missing)}.")
    if not args.remove:
        print("\nTorsyn is now on in every project. Just correct your agent as usual; it saves the lessons itself.")
    return 0


def cmd_doctor(args: argparse.Namespace) -> int:
    from torsyn.setup import doctor

    ok, lines = doctor(Path.cwd())
    print("\n".join(lines))
    print("\nAll good." if ok else "\nSomething needs attention (see [!!] above).")
    return 0 if ok else 1


def cmd_uninstall(args: argparse.Namespace) -> int:
    from torsyn.install import uninstall_hooks

    for p in uninstall_hooks(_root(args)):
        print(f"removed Torsyn from {p}")
    return 0


def cmd_hook(args: argparse.Namespace) -> int:
    from torsyn.hooks import run

    return run(args.event)


def _llm():
    from torsyn.llm import select_llm

    return select_llm()


def cmd_learn(args: argparse.Namespace) -> int:
    from torsyn.compiler import compile_correction

    root = _root(args)
    lib = Library.load(root)
    mem = Memory(root)
    try:
        res = compile_correction(args.text, lib, _llm(), mem=mem, context=args.context or "", review=not args.no_review)
        if res.added or res.superseded:
            lib.save()
        _report(res)
    finally:
        mem.close()
    return 0


def cmd_propose(args: argparse.Namespace) -> int:
    """Fallback for clients without MCP: the same validation and saving as the torsyn_record tool.
    Exit 0 = saved (or dry run OK). Exit 1 = nothing saved; the problems are printed."""
    from torsyn.compiler import loads_proposal
    from torsyn.record import record

    root = _root(args)
    src = None if args.file in (None, "-") else Path(args.file)
    raw = sys.stdin.read() if src is None else src.read_text(encoding="utf-8")
    try:
        proposal, repaired = loads_proposal(raw)
    except ValueError as e:
        print(f"NOT SAVED: {e}", file=sys.stderr)
        print("Tip: write the JSON with your file tool and pass the path; shells mangle backslashes.", file=sys.stderr)
        return 1
    if repaired:
        print("note: repaired unescaped backslashes in your JSON (regexes kept as you meant them)")
    out = record(root, proposal, dry_run=args.dry_run)
    print(out.text, file=sys.stdout if out.ok else sys.stderr)
    if out.ok and not args.dry_run:
        _cleanup_proposal(src)
    return 0 if out.ok else 1


def _cleanup_proposal(src: Path | None) -> None:
    """Remove the agent's scratch proposal file once it has been recorded."""
    if src is not None and src.parent.name == ".torsyn" and src.name.startswith("proposal") and src.suffix == ".json":
        src.unlink(missing_ok=True)


def cmd_mcp(args: argparse.Namespace) -> int:
    from torsyn.mcp_server import serve

    root = getattr(args, "root", None)
    return serve(Path(root).resolve() if root else None)


def cmd_remember(args: argparse.Namespace) -> int:
    root = _root(args)
    lib = Library.load(root)
    rule = Rule(
        id=new_id(), requirement=args.text, kind=args.kind, status=GUIDANCE, importance=args.importance,
        source={"quote": args.text, "at": now_iso(), "by": "manual"}, tags=list(args.tag or []),
        keywords=list(args.keyword or []),
        triggers={k: v for k, v in (("paths", list(args.path or [])), ("commands", list(args.command or []))) if v},
    )
    if args.supersedes:
        lib.supersede(args.supersedes, rule)
    else:
        lib.add(rule)
    lib.save()
    _print_rule(rule)
    return 0


def cmd_add_check(args: argparse.Namespace) -> int:
    """Add an enforced rule from a JSON file: {requirement, check, cases, importance?, mode?}."""
    root = _root(args)
    data = json.loads(Path(args.file).read_text(encoding="utf-8"))
    spec = data["check"]
    checks.validate_spec(spec)
    cases = data.get("cases", [])
    failed = [r for r in checks.run_cases(spec, cases) if not r.ok]
    if failed:
        for r in failed:
            print(f"case failed: expected {r.case['expect']} got {r.got}: {json.dumps(r.case['input'])[:160]}")
        return 1
    lib = Library.load(root)
    rule = Rule(
        id=new_id(), requirement=data["requirement"], status=ACTIVE, check=spec, cases=cases,
        importance=float(data.get("importance", 0.5)), mode=data.get("mode", "block"),
        rationale=data.get("rationale", ""), source={"quote": data["requirement"], "at": now_iso(), "by": "manual"},
    )
    lib.add(rule)
    lib.save()
    _print_rule(rule)
    return 0


def cmd_list(args: argparse.Namespace) -> int:
    lib = Library.view(_project(args))
    rules = lib.rules if args.all else lib.live()
    for r in sorted(rules, key=lambda r: (not r.enforced, -r.importance)):
        _print_rule(r)
    if not rules:
        print("no rules yet")
    return 0


def cmd_show(args: argparse.Namespace) -> int:
    lib = Library.view(_project(args))
    r = lib.get(args.id)
    if r is None:
        print(f"no rule {args.id}", file=sys.stderr)
        return 1
    print(json.dumps(r.to_dict(), indent=2, ensure_ascii=False))
    older = lib.history(r.id)
    if older:
        print("\nolder versions (oldest first):")
        for o in older:
            print(f"  {o.id}  {o.valid_from[:10]} to {(o.invalid_at or '')[:10]}  {o.requirement}")
    return 0


def cmd_review(args: argparse.Namespace) -> int:
    """What may need tidying: lessons that ended, facts nobody touched for months, checks that never fired."""
    from torsyn.hooks import load_config

    proj = _project(args)
    view = Library.view(proj)
    mem = Memory(proj)
    try:
        stale = mem.stale(view, float(load_config(proj).get("stale_days", 180)))
        usage = mem._usage()
    finally:
        mem.close()
    ended = [r for r in view.rules if r.expired and r.status in ("active", "guidance") and r.invalid_at is None]
    quiet = [r for r in view.enforced() if r.id not in usage]
    if not (ended or stale or quiet):
        print("Nothing to tidy: no ended lessons, no facts untouched for months.")
        return 0
    if ended:
        print("Ended (their end date passed, so they no longer apply):")
        for r in ended:
            print(f"  {r.id}  ended {r.expires_at[:10]}  {r.requirement}")
    if stale:
        print("May be out of date (facts and decisions untouched for months; the agent is told to check them):")
        for r, age in stale:
            print(f"  {r.id}  {age} days  {r.requirement}")
    if quiet:
        print("Checks that have never fired (fine if the mistake simply stopped happening):")
        for r in quiet:
            print(f"  {r.id}  since {r.created_at[:10]}  {r.requirement}")
    if args.prune and ended:
        for r in ended:
            lib = Library.owner(proj, r.id)
            if lib is not None:
                lib.retire(r.id, reason="ended")
                lib.save()
        print(f"\nRetired {len(ended)} ended lesson(s); they stay in the history.")
    elif ended:
        print("\n`torsyn review --prune` retires the ended ones (kept in the history).")
    print("To drop any other lesson: `torsyn disable <id>`, or tell your agent it is wrong.")
    return 0


def cmd_graph(args: argparse.Namespace) -> int:
    from torsyn.graph import write_graph

    path = write_graph(_project(args), Path(args.out) if args.out else None)
    print(f"Map of your lessons: {path}")
    if not args.no_open:
        import webbrowser

        webbrowser.open(path.resolve().as_uri())
    return 0


def _set_status(args: argparse.Namespace, status: str) -> int:
    lib = _owner(args)
    if lib is None:
        return 1
    r = lib.get(args.id)
    if status == ACTIVE and r.check is None:
        status = GUIDANCE
    lib.set_status(args.id, status)
    lib.save()
    _print_rule(r)
    return 0


def cmd_enable(args: argparse.Namespace) -> int:
    return _set_status(args, ACTIVE)


def cmd_disable(args: argparse.Namespace) -> int:
    return _set_status(args, INACTIVE)


def cmd_mode(args: argparse.Namespace) -> int:
    lib = _owner(args)
    if lib is None:
        return 1
    _print_rule(lib.revise(args.id, mode=args.mode))
    lib.save()
    return 0


def cmd_test(args: argparse.Namespace) -> int:
    """Re-run every enforced rule's stored cases (CI-friendly: non-zero exit on any failure)."""
    lib = Library.load(_root(args))
    bad = 0
    for r in lib.enforced():
        results = checks.run_cases(r.check or {}, r.cases)
        fails = [x for x in results if not x.ok]
        print(f"{'FAIL' if fails else 'ok  '} {r.id} ({len(results)} cases) {r.requirement}")
        for x in fails:
            print(f"     expected {x.case['expect']} got {x.got}: {json.dumps(x.case['input'])[:160]}")
        bad += len(fails)
    return 1 if bad else 0


def cmd_recall(args: argparse.Namespace) -> int:
    root = _root(args)
    mem = Memory(root)
    try:
        hits = mem.recall(Library.load(root), args.query, k=args.k)
        for h in hits:
            print(f"{h.score:.2f} (rel {h.relevance:.2f})  {h.rule.id}  {h.rule.requirement}")
        if not hits:
            print("nothing relevant")
    finally:
        mem.close()
    return 0


def cmd_log(args: argparse.Namespace) -> int:
    mem = Memory(_root(args))
    try:
        for ts, rid, tool, decision, detail in mem.events(args.n):
            print(f"{ts} {decision:5} {rid} {tool} {detail[:100]}")
    finally:
        mem.close()
    return 0


# ---------------------------------------------------------------- parser

def build_parser() -> argparse.ArgumentParser:
    p = argparse.ArgumentParser(prog="torsyn", description="Immune system + memory for AI coding agents.")
    p.add_argument("--version", action="version", version=f"torsyn {__version__}")
    p.add_argument("--root", help="project root (default: nearest dir with .torsyn)")
    sub = p.add_subparsers(dest="cmd", required=True)

    def add(name: str, fn, help_: str) -> argparse.ArgumentParser:  # noqa: ANN001
        sp = sub.add_parser(name, help=help_)
        sp.add_argument("--root", default=argparse.SUPPRESS, help=argparse.SUPPRESS)
        sp.set_defaults(fn=fn)
        return sp

    sp = add("setup", cmd_setup, "turn Torsyn on for every project in every coding tool found on this computer")
    sp.add_argument("--remove", action="store_true", help="take out everything setup added")
    sp.add_argument("--only", help="comma-separated: claude,codex,opencode,cursor,gemini")
    sp.add_argument("--manual", action="store_true", help="print the steps to set up any other tool by hand")
    add("doctor", cmd_doctor, "check that Torsyn is installed and switched on, in plain words")
    sp = add("init", cmd_init, "set up Torsyn for one project only (setup does all projects)")
    sp.add_argument("--shared", action="store_true", help="write portable hooks to .claude/settings.json")
    add("uninstall", cmd_uninstall, "remove the Torsyn hooks and MCP server registration")
    sp = add("hook", cmd_hook, "run a hook (called by Claude Code)")
    sp.add_argument("event", choices=["pre-tool-use", "user-prompt-submit", "session-start"])
    sp = add("learn", cmd_learn, "compile a correction into rules/checks now (uses your Claude Code login)")
    sp.add_argument("text")
    sp.add_argument("--context", default="")
    sp.add_argument("--no-review", action="store_true", help="skip the blind reviewer")
    add("mcp", cmd_mcp, "run the MCP server the chat agent uses (started by Claude Code)")
    sp = add("propose", cmd_propose, "fallback without MCP: save a rule written by the agent (JSON file or stdin)")
    sp.add_argument("file", nargs="?", default="-")
    sp.add_argument("--dry-run", action="store_true", help="validate and show the checks; save nothing")
    sp = add("remember", cmd_remember, "store a fact or lesson as memory (no check)")
    sp.add_argument("text")
    sp.add_argument("--kind", choices=["fact", "rule"], default="fact")
    sp.add_argument("--importance", type=float, default=0.5)
    sp.add_argument("--tag", action="append")
    sp.add_argument("--supersedes", help="rule id this replaces")
    sp.add_argument("--keyword", action="append", help="retrieval hint (repeatable)")
    sp.add_argument("--path", action="append", help="file glob where this matters (repeatable)")
    sp.add_argument("--command", action="append", help="command word where this matters (repeatable)")
    sp = add("add-check", cmd_add_check, "add an enforced rule from a JSON file")
    sp.add_argument("file")
    sp = add("list", cmd_list, "list live rules")
    sp.add_argument("--all", action="store_true", help="include superseded/inactive")
    sp = add("show", cmd_show, "show one rule as JSON")
    sp.add_argument("id")
    sp = add("enable", cmd_enable, "enforce a rule")
    sp.add_argument("id")
    sp = add("disable", cmd_disable, "turn a rule off (kept for audit)")
    sp.add_argument("id")
    sp = add("mode", cmd_mode, "set a rule to block or warn")
    sp.add_argument("id")
    sp.add_argument("mode", choices=["block", "warn"])
    add("test", cmd_test, "re-run all stored cases (use in CI)")
    sp = add("recall", cmd_recall, "search memory")
    sp.add_argument("query")
    sp.add_argument("-k", type=int, default=5)
    sp = add("review", cmd_review, "lessons that ended, facts that may be out of date, checks that never fired")
    sp.add_argument("--prune", action="store_true", help="retire the lessons that ended (kept in the history)")
    sp = add("graph", cmd_graph, "open a visual map of your lessons in the browser")
    sp.add_argument("--out", help="where to write the page (default: next to the lessons)")
    sp.add_argument("--no-open", action="store_true", help="write the page without opening it")
    sp = add("log", cmd_log, "recent blocks and warnings")
    sp.add_argument("-n", type=int, default=20)
    return p


def main(argv: list[str] | None = None) -> int:
    from torsyn.llm import BackendError

    args = build_parser().parse_args(argv)
    try:
        return int(args.fn(args) or 0)
    except BackendError as e:
        print(f"torsyn: {e}", file=sys.stderr)
        return 2
