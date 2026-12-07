//! Adapted port of tests/test_compiler.py. v0.5 drove `compile_correction` with a scripted fake model;
//! 1.0 has no model, so the same proposals go through the model-free half of that pipeline
//! (`validate_proposal` = the mechanical checks, `apply_proposal` = writing the result).

#[path = "support/mod.rs"]
mod support;

use serde_json::{json, Value};
use support::*;
use torsyn::compiler::{apply_proposal, validate_proposal, CompileResult};
use torsyn::library::{Library, ACTIVE, GUIDANCE, SUPERSEDED};

fn case(tool: &str, expect: &str, command: &str, file_path: &str, content: &str) -> Value {
    json!({"tool": tool, "command": command, "file_path": file_path, "content": content, "expect": expect, "why": ""})
}

fn good_cases() -> Vec<Value> {
    vec![
        case("Bash", "violate", "git push --force origin main", "", ""),
        case("Bash", "violate", "git push -f", "", ""),
        case("Bash", "comply", "git push origin main", "", ""),
        case("Bash", "comply", "git push --force-with-lease", "", ""),
        case("Write", "na", "", "notes.md", "git push --force"),
    ]
}

const GOOD_RX: &str = r"git\s+push\b.*(\s--force\b|\s-f\b)";

fn proposal(
    regex: &str,
    decision: &str,
    target: &str,
    cases: Vec<Value>,
    enforceable: bool,
    kind: &str,
) -> Value {
    json!({
        "decision": decision,
        "target_rule_id": target,
        "reason": "test",
        "rules": [{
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
            "cases": cases,
        }],
    })
}

fn good() -> Value {
    proposal(GOOD_RX, "add", "", good_cases(), true, "rule")
}

fn compile(p: &Value, lib: &mut Library, correction: &str) -> (CompileResult, Vec<String>) {
    let problems = validate_proposal(p).unwrap();
    let flat: Vec<String> = problems.values().flatten().cloned().collect();
    (
        apply_proposal(p, lib, correction, &problems, "agent").unwrap(),
        flat,
    )
}

#[test]
fn valid_proposal_becomes_active() {
    let e = env();
    let mut lib = Library::load(&e.project()).unwrap();
    let (res, problems) = compile(&good(), &mut lib, "don't force push, use force-with-lease");
    assert!(res.decision == "add" && problems.is_empty());
    assert_eq!(res.added.len(), 1);
    let rule = &res.added[0];
    assert!(rule.status == ACTIVE && rule.enforced() && rule.cases.len() == 5);
    assert!(rule.source["quote"]
        .as_str()
        .unwrap()
        .starts_with("don't force push"));
}

#[test]
fn bad_regex_is_reported_with_the_failing_case() {
    let p = proposal(
        r"git\s+push\s+--force\b",
        "add",
        "",
        good_cases(),
        true,
        "rule",
    ); // misses `-f`
    let problems = validate_proposal(&p).unwrap();
    let text = problems[&0].join("\n");
    assert!(
        text.contains("git push -f") && text.contains("expected violate"),
        "{text}"
    );
    assert!(text.contains("check as stored"));
    assert!(validate_proposal(&good()).unwrap().is_empty()); // the corrected proposal passes
}

#[test]
fn failed_check_falls_back_to_guidance() {
    let e = env();
    let mut lib = Library::load(&e.project()).unwrap();
    let mut cases = good_cases();
    cases[2]["expect"] = json!("violate"); // a case the check cannot satisfy
    let p = proposal(GOOD_RX, "add", "", cases, true, "rule");
    let (res, problems) = compile(&p, &mut lib, "never force push");
    assert!(!problems.is_empty());
    let rule = &res.added[0];
    assert!(
        rule.status == GUIDANCE
            && rule.check.is_none()
            && rule.tags.contains(&"check-failed-validation".into())
    );
}

#[test]
fn too_few_cases_rejected() {
    let e = env();
    let mut lib = Library::load(&e.project()).unwrap();
    let p = proposal(GOOD_RX, "add", "", good_cases()[..2].to_vec(), true, "rule");
    let (res, problems) = compile(&p, &mut lib, "never force push");
    assert!(problems.iter().any(|p| p.contains("need at least 2")));
    assert_eq!(res.added[0].status, GUIDANCE);
}

#[test]
fn fact_is_stored_as_memory() {
    let e = env();
    let mut lib = Library::load(&e.project()).unwrap();
    let p = proposal(GOOD_RX, "add", "", good_cases(), false, "fact");
    assert!(validate_proposal(&p).unwrap().is_empty()); // nothing to check for a non-enforceable rule
    let (res, _) = compile(&p, &mut lib, "we use pnpm in this repo");
    assert!(res.added[0].status == GUIDANCE && res.added[0].kind == "fact");
}

#[test]
fn temporary_and_reject_change_nothing() {
    let e = env();
    let mut lib = Library::load(&e.project()).unwrap();
    for decision in ["temporary", "reject", "unclear"] {
        let p = proposal(GOOD_RX, decision, "", good_cases(), true, "rule");
        let (res, _) = compile(&p, &mut lib, "skip lint for now");
        assert!(res.decision == decision && res.added.is_empty());
    }
    assert!(lib.rules.is_empty());
}

#[test]
fn supersede_existing_rule() {
    let e = env();
    let project = e.project();
    let mut lib = Library::load(&project).unwrap();
    lib.add(rule("r_old", "Force-push only with -f on feature branches"));
    lib.save().unwrap();
    let p = proposal(GOOD_RX, "supersede", "r_old", good_cases(), true, "rule");
    let (res, _) = compile(&p, &mut lib, "actually never force push at all");
    assert_eq!(res.superseded, ["r_old"]);
    assert_eq!(lib.get("r_old").unwrap().status, SUPERSEDED);
}
