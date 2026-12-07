//! Port of tests/test_memory_time.py: end dates, newer versions, related lessons, the chat-start profile,
//! forgetting, review and the visual map.

#[path = "support/mod.rs"]
mod support;

use serde_json::{json, Value};
use support::*;
use torsyn::graph::write_graph;
use torsyn::hooks::pre_tool_use;
use torsyn::library::{ensure_project_dir, Library, GITIGNORE, SUPERSEDED};
use torsyn::mcp::Server;
use torsyn::memory::{Memory, STALE_DAYS};
use torsyn::record::parse_until;
use torsyn::timeutil;

fn days(n: i64) -> String {
    timeutil::isoformat(&timeutil::drop_micros(
        timeutil::now() + chrono::Duration::days(n),
    ))
}

fn force() -> Value {
    json!({"tools": ["Bash"], "match": [{"field": "command", "regex": r"git push.*--force\b"}]})
}

fn call(s: &Server, name: &str, args: Value) -> (String, bool) {
    let out = s
        .handle(&json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": args}}))
        .unwrap();
    let res = &out["result"];
    (
        res["content"][0]["text"].as_str().unwrap().to_string(),
        res["isError"].as_bool().unwrap(),
    )
}

fn until(s: &str) -> (Option<String>, String) {
    parse_until(Some(&json!(s)))
}

// ---------------------------------------------------------------- end dates

#[test]
fn until_accepts_dates_and_spans_and_rejects_the_past() {
    assert!(until("14d").0.unwrap() > days(13) && until("2 weeks").0.unwrap() > days(13));
    assert!(until("3 months").0.unwrap() > days(89));
    assert!(until("2099-01-31").0.unwrap().starts_with("2099-01-31"));
    assert!(until("2001-01-01").1.contains("past"));
    assert!(until("soonish").1.contains("must be a date"));
    assert_eq!(until(""), (None, String::new()));
}

#[test]
fn lesson_with_until_ends_by_itself() {
    let e = env();
    let project = e.project();
    let s = Server::new(Some(project.clone()));
    let (text, err) = call(
        &s,
        "torsyn_record",
        json!({"rules": [{"requirement": "Don't touch billing during the freeze.", "until": "7d"}]}),
    );
    assert!(!err && text.contains("applies until"), "{text}");
    let rule = Library::load(&project).unwrap().rules[0].clone();
    assert!(rule.live() && rule.expires_at.is_some());
    assert!(call(&s, "torsyn_list", json!({}))
        .0
        .contains("(lesson, until "));
    // after the date: not live, not listed, and an ended check no longer blocks
    let mut lib = Library::load(&project).unwrap();
    let mut old = rule_("r_old", "No force push during the release.");
    old.status = "active".into();
    old.check = Some(force());
    old.expires_at = Some(days(-1));
    lib.add(old);
    lib.rules[0].expires_at = Some(days(-1));
    lib.save().unwrap();
    let view = Library::view(Some(&project)).unwrap();
    assert!(view.live().is_empty() && view.enforced().is_empty());
    let payload = json!({"tool_name": "Bash", "tool_input": {"command": "git push --force"}});
    // the guard has its own view of force pushes; this checks only that the ended lesson is silent
    std::fs::write(
        project.join(".torsyn").join("config.json"),
        r#"{"guard": false}"#,
    )
    .unwrap();
    assert!(pre_tool_use(&payload, Some(&project)).unwrap().is_none());
    assert!(call(&s, "torsyn_list", json!({}))
        .0
        .contains("No lessons yet"));
}

fn rule_(id: &str, req: &str) -> torsyn::library::Rule {
    rule(id, req)
}

#[test]
fn past_until_is_refused() {
    let e = env();
    let project = e.project();
    let (text, err) = call(
        &Server::new(Some(project.clone())),
        "torsyn_record",
        json!({"rules": [{"requirement": "x y z", "until": "2001-01-01"}]}),
    );
    assert!(err && text.contains("past") && Library::load(&project).unwrap().rules.is_empty());
}

// ---------------------------------------------------------------- facts, decisions, newer versions

#[test]
fn decisions_are_memory_only() {
    let e = env();
    let s = Server::new(Some(e.project()));
    let (text, err) = call(
        &s,
        "torsyn_record",
        json!({"rules": [{"requirement": "We chose Postgres for JSONB.", "kind": "decision",
                          "rationale": "event payloads are JSON"}]}),
    );
    assert!(!err && text.contains("memory only (decision)"), "{text}");
    assert!(call(&s, "torsyn_list", json!({}))
        .0
        .contains("(decision) We chose Postgres"));
    let (text, err) = call(
        &s,
        "torsyn_record",
        json!({"rules": [{"requirement": "We chose X.", "kind": "decision", "check": force()}]}),
    );
    assert!(err && text.contains("memory only"));
}

#[test]
fn new_lesson_points_at_the_one_it_may_replace_and_history_is_kept() {
    let e = env();
    let project = e.project();
    let s = Server::new(Some(project.clone()));
    call(
        &s,
        "torsyn_record",
        json!({"rules": [{"requirement": "Staging runs PostgreSQL 14.", "kind": "fact", "keywords": ["database", "postgres"]}]}),
    );
    call(
        &s,
        "torsyn_record",
        json!({"rules": [{"requirement": "Use pnpm, not npm."}]}),
    );
    let old = Library::load(&project).unwrap().rules[0].id.clone();
    let (text, err) = call(
        &s,
        "torsyn_record",
        json!({"rules": [{"requirement": "Staging now runs PostgreSQL 16.", "kind": "fact",
                          "keywords": ["database", "postgres"]}]}),
    );
    assert!(!err && text.contains("Already saved and about the same thing") && text.contains(&old));
    assert!(!text.contains("pnpm"));
    let new = Library::load(&project)
        .unwrap()
        .rules
        .last()
        .unwrap()
        .id
        .clone();
    // an unrelated lesson gets no note
    assert!(!call(
        &s,
        "torsyn_record",
        json!({"rules": [{"requirement": "Explain diffs briefly."}]})
    )
    .0
    .contains("Already saved"));
    // the agent judges it replaces the old fact
    let (text, err) = call(
        &s,
        "torsyn_retire",
        json!({"id": old, "replaced_by": new, "reason": "upgraded"}),
    );
    assert!(!err && text.contains("older version of"));
    let lib = Library::load(&project).unwrap();
    let o = lib.get(&old).unwrap();
    assert!(o.status == SUPERSEDED && o.superseded_by.as_deref() == Some(new.as_str()));
    let shown: Value =
        serde_json::from_str(&call(&s, "torsyn_show", json!({"id": new})).0).unwrap();
    assert_eq!(
        shown["older_versions"][0]["requirement"],
        "Staging runs PostgreSQL 14."
    );
    assert!(!call(&s, "torsyn_list", json!({}))
        .0
        .contains("PostgreSQL 14"));
}

#[test]
fn replaced_by_must_be_a_live_lesson() {
    let e = env();
    let project = e.project();
    let s = Server::new(Some(project.clone()));
    call(
        &s,
        "torsyn_record",
        json!({"rules": [{"requirement": "Use pnpm, not npm."}]}),
    );
    let rid = Library::load(&project).unwrap().rules[0].id.clone();
    let (text, err) = call(
        &s,
        "torsyn_retire",
        json!({"id": rid, "replaced_by": "r_nope"}),
    );
    assert!(
        err && text.contains("not a live lesson")
            && Library::load(&project).unwrap().rules[0].live()
    );
    assert!(call(&s, "torsyn_retire", json!({"id": rid, "replaced_by": rid})).1);
}

#[test]
fn history_follows_a_chain() {
    let e = env();
    let mut lib = Library::empty(e.tmp.join("l.json"));
    for (rid, nxt) in [("a", Some("b")), ("b", Some("c")), ("c", None)] {
        let mut r = rule(rid, rid);
        r.superseded_by = nxt.map(str::to_string);
        r.status = if nxt.is_some() {
            SUPERSEDED.into()
        } else {
            "guidance".into()
        };
        lib.add(r);
    }
    assert_eq!(
        lib.history("c")
            .iter()
            .map(|r| r.id.as_str())
            .collect::<Vec<_>>(),
        ["a", "b"]
    );
    assert!(lib.history("a").is_empty());
}

// ---------------------------------------------------------------- the profile and forgetting

#[test]
fn profile_groups_lessons_and_flags_old_facts() {
    let e = env();
    let project = e.project();
    let s = Server::new(Some(project.clone()));
    call(
        &s,
        "torsyn_record",
        json!({"scope": "personal", "rules": [{"requirement": "Explain changes in plain words."}]}),
    );
    call(
        &s,
        "torsyn_record",
        json!({"rules": [{"requirement": "Use pnpm, not npm."}]}),
    );
    call(
        &s,
        "torsyn_record",
        json!({"rules": [{"requirement": "Auth lives in services/auth.", "kind": "fact"}]}),
    );
    let mut lib = Library::load(&project).unwrap();
    let mut ci = rule("r_ci", "CI runs Ubuntu 20.04.");
    ci.kind = "fact".into();
    ci.created_at = days(-300);
    ci.updated_at = days(-300);
    let mut push = rule("r_push", "Never force-push.");
    push.status = "active".into();
    push.check = Some(force());
    push.created_at = days(-300);
    lib.add(ci);
    lib.add(push);
    lib.save().unwrap();
    let mem = Memory::new(Some(&project));
    for _ in 0..2 {
        mem.log("r_push", "Bash", "deny", "git push --force")
            .unwrap();
    }
    let (lines, omitted) = mem.profile(&Library::view(Some(&project)).unwrap(), 4000, STALE_DAYS);
    let text = lines.join("\n");
    let order: Vec<usize> = [
        "About the user",
        "This project's rules:",
        "This project's facts",
        "Recently:",
        "May be out of date",
    ]
    .iter()
    .map(|h| text.find(h).unwrap_or_else(|| panic!("{h} in {text}")))
    .collect();
    let mut sorted = order.clone();
    sorted.sort();
    assert!(order == sorted && omitted == 0);
    assert!(
        text.contains("r_push (2x)") && text.contains("[300 days]"),
        "{text}"
    );
    assert!(text.find("CI runs Ubuntu").unwrap() > text.find("May be out of date").unwrap());
    assert!(text
        .split("Recently:")
        .next()
        .unwrap()
        .contains("Never force-push")); // rules never go stale
}

#[test]
fn review_lists_and_prunes() {
    let e = env();
    let project = e.project();
    e.chdir(&project);
    let mut lib = Library::load(&project).unwrap();
    let mut end = rule("r_end", "Freeze billing.");
    end.expires_at = Some(days(-2));
    let mut ci = rule("r_ci", "CI runs Ubuntu 20.04.");
    ci.kind = "fact".into();
    ci.updated_at = days(-400);
    let mut chk = rule("r_chk", "Never force-push.");
    chk.status = "active".into();
    chk.check = Some(force());
    lib.add(end);
    lib.add(ci);
    lib.add(chk);
    lib.save().unwrap();
    let (code, out, _) = cli(&["review"]);
    assert_eq!(code, 0);
    for want in ["Ended", "r_end", "r_ci", "400 days", "never fired"] {
        assert!(out.contains(want), "{want} in {out}");
    }
    let (code, out, _) = cli(&["review", "--prune"]);
    assert_eq!(code, 0);
    assert_eq!(
        Library::load(&project)
            .unwrap()
            .get("r_end")
            .unwrap()
            .status,
        "inactive"
    );
    assert!(out.contains("Retired 1"));
}

// ---------------------------------------------------------------- the map

#[test]
fn graph_page_has_every_lesson_and_is_safe() {
    let e = env();
    let project = e.project();
    let mut lib = Library::load(&project).unwrap();
    let mut a = rule("r_a", "Never write </script><b>x</b> in docs.");
    a.triggers = json!({"paths": ["docs/**"]});
    let mut b = rule("r_b", "Docs use British spelling.");
    b.triggers = json!({"paths": ["docs/**"]});
    let mut old = rule("r_old", "Docs use US spelling.");
    old.status = SUPERSEDED.into();
    old.superseded_by = Some("r_b".into());
    lib.add(a);
    lib.add(b);
    lib.add(old);
    lib.save().unwrap();
    let page = write_graph(Some(&project), None).unwrap();
    assert_eq!(page, project.join(".torsyn").join("graph.html"));
    let html = std::fs::read_to_string(&page).unwrap();
    assert!(
        ["r_a", "r_b", "r_old"].iter().all(|i| html.contains(i)) && !html.contains("</script><b>")
    );
    let raw = html
        .split_once("id=\"data\">")
        .unwrap()
        .1
        .split_once("</script>")
        .unwrap()
        .0
        .replace(r"<\/", "</");
    let data: Value = serde_json::from_str(&raw).unwrap();
    let mut cols: Vec<(String, String)> = data["lessons"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| {
            (
                l["id"].as_str().unwrap().to_string(),
                l["column"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    cols.sort();
    assert_eq!(
        cols,
        [
            ("r_a".into(), "rules".into()),
            ("r_b".into(), "rules".into()),
            ("r_old".into(), "history".into())
        ]
    );
}

#[test]
fn cli_graph_writes_without_opening() {
    let e = env();
    let project = e.project();
    e.chdir(&project);
    assert_eq!(cli(&["graph", "--no-open"]).0, 0);
    assert!(project.join(".torsyn").join("graph.html").exists());
}

#[test]
fn existing_projects_get_new_gitignore_lines() {
    let e = env();
    let tmp = e.tmp.clone();
    write(
        &tmp.join(".torsyn").join(".gitignore"),
        "state.sqlite*\nmine.txt\n",
    );
    ensure_project_dir(&tmp).unwrap();
    let text = read(&tmp.join(".torsyn").join(".gitignore"));
    assert!(text.contains("mine.txt") && GITIGNORE.lines().all(|l| text.contains(l)));
}
