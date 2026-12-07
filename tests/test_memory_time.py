"""Memory that keeps up: end dates, newer versions, related lessons, the chat-start profile, forgetting,
review and the visual map."""

import json
from datetime import datetime, timedelta, timezone

from test_mcp import call
from torsyn.cli import main
from torsyn.graph import write_graph
from torsyn.hooks import pre_tool_use
from torsyn.library import GITIGNORE, SUPERSEDED, Library, Rule, ensure_project_dir
from torsyn.mcp_server import Server
from torsyn.memory import Memory
from torsyn.record import parse_until


def days(n: int) -> str:
    return (datetime.now(timezone.utc) + timedelta(days=n)).replace(microsecond=0).isoformat()


FORCE = {"tools": ["Bash"], "match": [{"field": "command", "regex": r"git push.*--force\b"}]}


# ---------------------------------------------------------------- end dates

def test_until_accepts_dates_and_spans_and_rejects_the_past():
    assert parse_until("14d")[0] > days(13) and parse_until("2 weeks")[0] > days(13)
    assert parse_until("3 months")[0] > days(89)
    assert parse_until("2099-01-31")[0].startswith("2099-01-31")
    assert "past" in parse_until("2001-01-01")[1]
    assert "must be a date" in parse_until("soonish")[1]
    assert parse_until("") == (None, "")


def test_lesson_with_until_ends_by_itself(project):
    s = Server(project)
    text, err = call(s, "torsyn_record", {"rules": [{"requirement": "Don't touch billing during the freeze.",
                                                     "until": "7d"}]})
    assert not err and "applies until" in text
    rule = Library.load(project).rules[0]
    assert rule.live and rule.expires_at
    assert "(lesson, until " in call(s, "torsyn_list", {})[0]
    # after the date: not live, not listed, and an ended check no longer blocks
    lib = Library.load(project)
    lib.add(Rule(id="r_old", requirement="No force push during the release.", status="active", check=FORCE,
                 expires_at=days(-1)))
    lib.rules[0].expires_at = days(-1)
    lib.save()
    view = Library.view(project)
    assert view.live() == [] and view.enforced() == []
    assert pre_tool_use({"tool_name": "Bash", "tool_input": {"command": "git push --force"}}, project) is None
    assert "No lessons yet" in call(s, "torsyn_list", {})[0]


def test_past_until_is_refused(project):
    text, err = call(Server(project), "torsyn_record", {"rules": [{"requirement": "x y z", "until": "2001-01-01"}]})
    assert err and "past" in text and not Library.load(project).rules


# ---------------------------------------------------------------- facts, decisions, newer versions

def test_decisions_are_memory_only(project):
    s = Server(project)
    text, err = call(s, "torsyn_record", {"rules": [{"requirement": "We chose Postgres for JSONB.", "kind": "decision",
                                                     "rationale": "event payloads are JSON"}]})
    assert not err and "memory only (decision)" in text
    assert "(decision) We chose Postgres" in call(s, "torsyn_list", {})[0]
    text, err = call(s, "torsyn_record", {"rules": [{"requirement": "We chose X.", "kind": "decision", "check": FORCE}]})
    assert err and "memory only" in text


def test_new_lesson_points_at_the_one_it_may_replace_and_history_is_kept(project):
    s = Server(project)
    call(s, "torsyn_record", {"rules": [{"requirement": "Staging runs PostgreSQL 14.", "kind": "fact",
                                         "keywords": ["database", "postgres"]}]})
    call(s, "torsyn_record", {"rules": [{"requirement": "Use pnpm, not npm."}]})
    old = Library.load(project).rules[0].id
    text, err = call(s, "torsyn_record", {"rules": [{"requirement": "Staging now runs PostgreSQL 16.", "kind": "fact",
                                                     "keywords": ["database", "postgres"]}]})
    assert not err and "Already saved and about the same thing" in text and old in text and "pnpm" not in text
    new = Library.load(project).rules[-1].id
    # an unrelated lesson gets no note
    assert "Already saved" not in call(s, "torsyn_record", {"rules": [{"requirement": "Explain diffs briefly."}]})[0]
    # the agent judges it replaces the old fact
    text, err = call(s, "torsyn_retire", {"id": old, "replaced_by": new, "reason": "upgraded"})
    assert not err and "older version of" in text
    lib = Library.load(project)
    assert lib.get(old).status == SUPERSEDED and lib.get(old).superseded_by == new
    shown = json.loads(call(s, "torsyn_show", {"id": new})[0])
    assert shown["older_versions"][0]["requirement"] == "Staging runs PostgreSQL 14."
    assert "PostgreSQL 14" not in call(s, "torsyn_list", {})[0]


def test_replaced_by_must_be_a_live_lesson(project):
    s = Server(project)
    call(s, "torsyn_record", {"rules": [{"requirement": "Use pnpm, not npm."}]})
    rid = Library.load(project).rules[0].id
    text, err = call(s, "torsyn_retire", {"id": rid, "replaced_by": "r_nope"})
    assert err and "not a live lesson" in text and Library.load(project).rules[0].live
    assert call(s, "torsyn_retire", {"id": rid, "replaced_by": rid})[1]


def test_history_follows_a_chain(tmp_path):
    lib = Library(path=tmp_path / "l.json")
    for rid, nxt in (("a", "b"), ("b", "c"), ("c", None)):
        lib.add(Rule(id=rid, requirement=rid, superseded_by=nxt, status=SUPERSEDED if nxt else "guidance"))
    assert [r.id for r in lib.history("c")] == ["a", "b"] and lib.history("a") == []


# ---------------------------------------------------------------- the profile and forgetting

def test_profile_groups_lessons_and_flags_old_facts(project, isolated_home):
    s = Server(project)
    call(s, "torsyn_record", {"scope": "personal", "rules": [{"requirement": "Explain changes in plain words."}]})
    call(s, "torsyn_record", {"rules": [{"requirement": "Use pnpm, not npm."}]})
    call(s, "torsyn_record", {"rules": [{"requirement": "Auth lives in services/auth.", "kind": "fact"}]})
    lib = Library.load(project)
    lib.add(Rule(id="r_ci", requirement="CI runs Ubuntu 20.04.", kind="fact", created_at=days(-300),
                 updated_at=days(-300)))
    lib.add(Rule(id="r_push", requirement="Never force-push.", status="active", check=FORCE, created_at=days(-300)))
    lib.save()
    mem = Memory(project)
    for _ in range(2):
        mem.log("r_push", "Bash", "deny", "git push --force")
    lines, omitted = mem.profile(Library.view(project))
    mem.close()
    text = "\n".join(lines)
    order = [text.index(h) for h in ("About the user", "This project's rules:", "This project's facts", "Recently:",
                                     "May be out of date")]
    assert order == sorted(order) and omitted == 0
    assert "r_push (2x)" in text and "[300 days]" in text
    assert text.index("CI runs Ubuntu") > text.index("May be out of date")
    assert "Never force-push" in text.split("Recently:")[0]  # rules never go stale


def test_review_lists_and_prunes(project, capsys, monkeypatch):
    monkeypatch.chdir(project)
    lib = Library.load(project)
    lib.add(Rule(id="r_end", requirement="Freeze billing.", expires_at=days(-2)))
    lib.add(Rule(id="r_ci", requirement="CI runs Ubuntu 20.04.", kind="fact", updated_at=days(-400)))
    lib.add(Rule(id="r_chk", requirement="Never force-push.", status="active", check=FORCE))
    lib.save()
    assert main(["review"]) == 0
    out = capsys.readouterr().out
    assert "Ended" in out and "r_end" in out and "r_ci" in out and "400 days" in out and "never fired" in out
    assert main(["review", "--prune"]) == 0
    assert Library.load(project).get("r_end").status == "inactive"
    assert "Retired 1" in capsys.readouterr().out


# ---------------------------------------------------------------- the map

def test_graph_page_has_every_lesson_and_is_safe(project):
    lib = Library.load(project)
    lib.add(Rule(id="r_a", requirement="Never write </script><b>x</b> in docs.", triggers={"paths": ["docs/**"]}))
    lib.add(Rule(id="r_b", requirement="Docs use British spelling.", triggers={"paths": ["docs/**"]}))
    lib.add(Rule(id="r_old", requirement="Docs use US spelling.", status=SUPERSEDED, superseded_by="r_b"))
    lib.save()
    page = write_graph(project)
    assert page == project / ".torsyn" / "graph.html"
    html = page.read_text(encoding="utf-8")
    assert all(i in html for i in ("r_a", "r_b", "r_old")) and "</script><b>" not in html
    data = json.loads(html.split('id="data">', 1)[1].split("</script>", 1)[0].replace("<\\/", "</"))
    cols = {l["id"]: l["column"] for l in data["lessons"]}
    assert cols == {"r_a": "rules", "r_b": "rules", "r_old": "history"}


def test_cli_graph_writes_without_opening(project, monkeypatch, capsys):
    monkeypatch.chdir(project)
    assert main(["graph", "--no-open"]) == 0 and (project / ".torsyn" / "graph.html").exists()


def test_existing_projects_get_new_gitignore_lines(tmp_path):
    (tmp_path / ".torsyn").mkdir()
    (tmp_path / ".torsyn" / ".gitignore").write_text("state.sqlite*\nmine.txt\n")
    ensure_project_dir(tmp_path)
    text = (tmp_path / ".torsyn" / ".gitignore").read_text()
    assert "mine.txt" in text and all(line in text for line in GITIGNORE.splitlines())
