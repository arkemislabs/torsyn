"""Compiler tests with a scripted fake LLM (no API key needed)."""

import copy

from torsyn.compiler import COMPILE_SCHEMA, compile_correction
from torsyn.library import ACTIVE, GUIDANCE, SUPERSEDED, Library, Rule
from torsyn.memory import Memory


def _case(tool, expect, command="", file_path="", content=""):
    return {"tool": tool, "command": command, "file_path": file_path, "content": content, "expect": expect, "why": ""}


GOOD_CASES = [
    _case("Bash", "violate", command="git push --force origin main"),
    _case("Bash", "violate", command="git push -f"),
    _case("Bash", "comply", command="git push origin main"),
    _case("Bash", "comply", command="git push --force-with-lease"),
    _case("Write", "na", file_path="notes.md", content="git push --force"),
]


def _proposal(regex=r"git\s+push\b.*(\s--force\b|\s-f\b)", decision="add", target="", cases=None, enforceable=True, kind="rule"):
    return {
        "decision": decision,
        "target_rule_id": target,
        "reason": "test",
        "rules": [
            {
                "requirement": "Never force-push; use --force-with-lease.",
                "rationale": "force-push destroys teammates' work",
                "scope": "repo",
                "kind": kind,
                "importance": 1.0,
                "enforceable": enforceable,
                "check": {
                    "tools": ["Bash"],
                    "path_glob": [],
                    "match": [{"field": "command", "regex": regex}],
                    "unless": [{"field": "command", "regex": "--force-with-lease"}],
                    "message": "Use --force-with-lease.",
                },
                "cases": copy.deepcopy(cases if cases is not None else GOOD_CASES),
            }
        ],
    }


def _agreeing_review(n=5):
    expects = [c["expect"] for c in GOOD_CASES]
    return {"labels": [{"index": i, "label": expects[i], "why": ""} for i in range(n)], "faithful": True, "notes": ""}


class FakeLLM:
    def __init__(self, compile_outputs, review_outputs=None):
        self.compile_outputs = list(compile_outputs)
        self.review_outputs = list(review_outputs or [])
        self.calls = []

    def __call__(self, system, messages, schema):
        self.calls.append((schema is COMPILE_SCHEMA, messages))
        if schema is COMPILE_SCHEMA:
            return self.compile_outputs.pop(0)
        return self.review_outputs.pop(0)


def test_valid_proposal_becomes_active(project):
    lib = Library.load(project)
    llm = FakeLLM([_proposal()], [_agreeing_review()])
    res = compile_correction("don't force push, use force-with-lease", lib, llm)
    assert res.decision == "add" and res.rounds == 1 and not res.problems
    (rule,) = res.added
    assert rule.status == ACTIVE and rule.enforced and len(rule.cases) == 5
    assert rule.source["quote"].startswith("don't force push")


def test_bad_regex_retried_with_feedback(project):
    lib = Library.load(project)
    bad = _proposal(regex=r"git\s+push\s+--force\b")  # misses `-f`
    llm = FakeLLM([bad, _proposal()], [_agreeing_review()])
    res = compile_correction("never force push", lib, llm)
    assert res.rounds == 2 and res.added[0].status == ACTIVE
    retry_messages = llm.calls[1][1]
    assert "failed validation" in retry_messages[-1]["content"]


def test_reviewer_disagreement_falls_back_to_guidance(project):
    lib = Library.load(project)
    disagree = _agreeing_review()
    disagree["labels"][2]["label"] = "violate"
    llm = FakeLLM([_proposal()] * 3, [disagree] * 3)
    res = compile_correction("never force push", lib, llm)
    (rule,) = res.added
    assert res.rounds == 3
    assert rule.status == GUIDANCE and rule.check is None and "check-failed-validation" in rule.tags
    assert any("blind reviewer" in p for p in res.problems)


def test_too_few_cases_rejected(project):
    lib = Library.load(project)
    llm = FakeLLM([_proposal(cases=GOOD_CASES[:2])] * 3)
    res = compile_correction("never force push", lib, llm, review=False)
    assert res.added[0].status == GUIDANCE


def test_fact_is_stored_as_memory(project):
    lib = Library.load(project)
    llm = FakeLLM([_proposal(kind="fact", enforceable=False)])
    res = compile_correction("we use pnpm in this repo", lib, llm)
    assert res.added[0].status == GUIDANCE and res.added[0].kind == "fact"
    assert len(llm.calls) == 1  # no reviewer for non-enforceable rules


def test_temporary_and_reject_change_nothing(project):
    lib = Library.load(project)
    for decision in ("temporary", "reject", "unclear"):
        p = _proposal(decision=decision)
        res = compile_correction("skip lint for now", lib, FakeLLM([p]))
        assert res.decision == decision and not res.added
    assert lib.rules == []


def test_supersede_existing_rule(project):
    lib = Library.load(project)
    lib.add(Rule(id="r_old", requirement="Force-push only with -f on feature branches"))
    lib.save()
    mem = Memory(project)
    try:
        llm = FakeLLM([_proposal(decision="supersede", target="r_old")], [_agreeing_review()])
        res = compile_correction("actually never force push at all", lib, llm, mem=mem)
        assert res.superseded == ["r_old"]
        assert lib.get("r_old").status == SUPERSEDED
        # the similar rule was shown to the model
        assert "r_old" in llm.calls[0][1][0]["content"]
    finally:
        mem.close()
