//! Port of tests/test_core.py: checks, library, memory.

#[path = "support/mod.rs"]
mod support;

use std::collections::HashSet;

use serde_json::{json, Value};
use support::*;
use torsyn::checks;
use torsyn::library::{Library, Rule, ACTIVE, GUIDANCE, SUPERSEDED};
use torsyn::memory::{tokenize, Hit, Memory, MIN_MATCH};
use torsyn::pyjson::float_value;

fn recall(mem: &mut Memory, lib: &Library, q: &str) -> Vec<Hit> {
    mem.recall(lib, q, 5, None, &HashSet::new(), MIN_MATCH)
}

fn recall_s(mem: &mut Memory, lib: &Library, q: &str, sid: &str) -> Vec<Hit> {
    mem.recall(lib, q, 5, Some(sid), &HashSet::new(), MIN_MATCH)
}

fn tool(mem: &mut Memory, lib: &Library, name: &str, input: Value) -> Vec<String> {
    ids(&mem.recall_for_tool(lib, name, &input, 3, None, &HashSet::new()))
}

fn rules(project: &std::path::Path, rules: Vec<Rule>) -> Library {
    let mut lib = Library::load(project).unwrap();
    for r in rules {
        lib.add(r);
    }
    lib.save().unwrap();
    lib
}

fn with_triggers(mut r: Rule, t: Value) -> Rule {
    r.triggers = t;
    r
}

fn with_keywords(mut r: Rule, k: &[&str]) -> Rule {
    r.keywords = k.iter().map(|s| s.to_string()).collect();
    r
}

// ---------------------------------------------------------------- checks

#[test]
fn force_push_cases_pass() {
    let r = force_push_rule();
    let cases = r["cases"].as_array().unwrap().clone();
    assert!(checks::run_cases(&r["check"], &cases).iter().all(|c| c.ok));
}

#[test]
fn path_glob_scopes_check() {
    let spec = json!({
        "tools": ["Write", "Edit"],
        "when": {"path_glob": ["src/**/*.py"]},
        "match": [{"field": "content", "regex": r"\bprint\("}],
    });
    let ev = |t: &str, i: Value| checks::evaluate(&spec, t, &i).unwrap();
    assert_eq!(
        ev(
            "Write",
            json!({"file_path": "src/app/x.py", "content": "print(1)"})
        ),
        checks::VIOLATE
    );
    assert_eq!(
        ev(
            "Write",
            json!({"file_path": r"C:\repo\src\app\x.py", "content": "print(1)"})
        ),
        checks::VIOLATE
    );
    assert_eq!(
        ev(
            "Write",
            json!({"file_path": "tests/x.py", "content": "print(1)"})
        ),
        checks::NA
    );
    assert_eq!(
        ev(
            "Edit",
            json!({"file_path": "src/x.py", "old_string": "a", "new_string": "log(1)"})
        ),
        checks::COMPLY
    );
}

#[test]
fn invalid_spec_rejected() {
    assert!(checks::validate_spec(&json!({"tools": [], "match": []})).is_err());
    assert!(checks::validate_spec(
        &json!({"tools": ["Bash"], "match": [{"field": "nope", "regex": "x"}]})
    )
    .is_err());
}

// ---------------------------------------------------------------- library

#[test]
fn supersede_keeps_history() {
    let e = env();
    let project = e.project();
    let mut lib = Library::load(&project).unwrap();
    let old = lib.add(rule("r_old", "Use yarn")).id.clone();
    let new = lib
        .supersede("r_old", rule("r_new", "Use pnpm, not yarn"))
        .unwrap()
        .id
        .clone();
    lib.save().unwrap();
    let again = Library::load(&project).unwrap();
    assert_eq!(again.version, 1);
    let o = again.get("r_old").unwrap();
    assert!(
        o.status == SUPERSEDED
            && o.invalid_at.is_some()
            && o.superseded_by.as_deref() == Some("r_new")
    );
    assert_eq!(
        again
            .live()
            .iter()
            .map(|r| r.id.as_str())
            .collect::<Vec<_>>(),
        ["r_new"]
    );
    assert_ne!(old, new);
}

#[test]
fn enforced_requires_active_and_check() {
    let e = env();
    let project = e.project();
    let mut lib = Library::load(&project).unwrap();
    let check = force_push_rule()["check"].clone();
    let mut a = rule("a", "x");
    a.status = ACTIVE.into();
    a.check = Some(check.clone());
    let mut b = rule("b", "y");
    b.status = ACTIVE.into();
    let mut c = rule("c", "z");
    c.status = GUIDANCE.into();
    c.check = Some(check);
    lib.add(a);
    lib.add(b);
    lib.add(c);
    assert_eq!(
        lib.enforced()
            .iter()
            .map(|r| r.id.as_str())
            .collect::<Vec<_>>(),
        ["a"]
    );
}

// ---------------------------------------------------------------- memory

#[test]
fn recall_ranks_relevant_and_skips_superseded() {
    let e = env();
    let project = e.project();
    let mut lib = Library::load(&project).unwrap();
    lib.add(rule(
        "r1",
        "Run database migrations with alembic, never edit schema by hand",
    ));
    lib.add(rule("r2", "Frontend components use Tailwind classes"));
    lib.add(rule("r3", "Use yarn for packages"));
    lib.supersede("r3", rule("r4", "Use pnpm for packages"))
        .unwrap();
    lib.save().unwrap();
    let mut mem = Memory::new(Some(&project));
    let hits = recall(&mut mem, &lib, "add a migration to the database schema");
    assert!(!hits.is_empty() && hits[0].rule.id == "r1");
    let got = ids(&recall(&mut mem, &lib, "install packages"));
    assert!(got.contains(&"r4".to_string()) && !got.contains(&"r3".to_string()));
}

#[test]
fn importance_breaks_ties() {
    let e = env();
    let project = e.project();
    let mut lo = rule("lo", "deploy scripts live in ops folder");
    lo.importance = float_value(0.1);
    let mut hi = rule("hi", "deploy scripts need approval");
    hi.importance = float_value(1.0);
    let lib = rules(&project, vec![lo, hi]);
    let mut mem = Memory::new(Some(&project));
    assert_eq!(recall(&mut mem, &lib, "deploy scripts")[0].rule.id, "hi");
}

#[test]
fn usage_breaks_near_ties() {
    // rules don't decay with age (ACE-style counters): a rule that keeps being used outranks a twin
    let e = env();
    let project = e.project();
    let old_ts =
        torsyn::timeutil::isoformat(&(torsyn::timeutil::now() - chrono::Duration::days(365)));
    let mut a = rule("a", "telemetry goes to honeycomb");
    a.updated_at = old_ts.clone();
    let mut b = rule("b", "telemetry goes to datadog agents");
    b.updated_at = old_ts;
    let lib = rules(&project, vec![a, b]);
    let mut mem = Memory::new(Some(&project));
    for _ in 0..10 {
        mem.mark_used(&["b".to_string()]).unwrap();
    }
    assert_eq!(recall(&mut mem, &lib, "telemetry")[0].rule.id, "b");
}

#[test]
fn index_rebuilds_on_library_change() {
    let e = env();
    let project = e.project();
    let mut lib = rules(&project, vec![rule("a", "caching uses redis")]);
    let mut mem = Memory::new(Some(&project));
    assert!(!recall(&mut mem, &lib, "redis").is_empty());
    lib.set_status("a", "inactive").unwrap();
    lib.save().unwrap();
    assert!(recall(&mut mem, &lib, "redis").is_empty());
}

#[test]
fn tokenize_is_code_aware() {
    let toks = tokenize("migrations/versions/0042_add_phone.py getUserById");
    for t in ["0042", "user", "id"] {
        assert!(toks.contains(&t.to_string()), "{t} in {toks:?}");
    }
    assert_eq!(tokenize("migration"), tokenize("migrations")); // light stemming
    assert!(tokenize("the a an").is_empty());
}

#[test]
fn tool_recall_by_path_trigger() {
    let e = env();
    let project = e.project();
    let lib = rules(
        &project,
        vec![
            with_triggers(
                rule("mig", "Never edit an applied migration; add a new one"),
                json!({"paths": ["migrations/**"]}),
            ),
            with_triggers(
                rule("ui", "Components use Tailwind classes"),
                json!({"paths": ["src/components/**"]}),
            ),
        ],
    );
    let mut mem = Memory::new(Some(&project));
    let edit = json!({"file_path": "/repo/migrations/versions/0042_x.py", "old_string": "a", "new_string": "b"});
    assert_eq!(tool(&mut mem, &lib, "Edit", edit), ["mig"]);
    assert!(tool(
        &mut mem,
        &lib,
        "Read",
        json!({"file_path": "/repo/migrations/x.py"})
    )
    .is_empty());
    let readme = json!({"file_path": "/repo/README.md", "old_string": "a", "new_string": "b"});
    assert!(tool(&mut mem, &lib, "Edit", readme).is_empty());
}

#[test]
fn tool_recall_by_command_trigger() {
    let e = env();
    let project = e.project();
    let lib = rules(
        &project,
        vec![with_triggers(
            rule("alembic", "Run alembic upgrade head after pulling"),
            json!({"commands": ["alembic"]}),
        )],
    );
    let mut mem = Memory::new(Some(&project));
    assert_eq!(
        tool(
            &mut mem,
            &lib,
            "Bash",
            json!({"command": "alembic revision -m x"})
        ),
        ["alembic"]
    );
    assert!(tool(&mut mem, &lib, "Bash", json!({"command": "ls -la"})).is_empty());
}

#[test]
fn session_dedup() {
    let e = env();
    let project = e.project();
    let lib = rules(
        &project,
        vec![rule("redis", "Caching uses redis with a 5 minute TTL")],
    );
    let mut mem = Memory::new(Some(&project));
    let q = "add caching with redis";
    assert!(!recall_s(&mut mem, &lib, q, "s1").is_empty());
    mem.mark_seen(Some("s1"), &["redis".to_string()]).unwrap();
    assert!(recall_s(&mut mem, &lib, q, "s1").is_empty());
    assert!(!recall_s(&mut mem, &lib, q, "s2").is_empty()); // other session unaffected
    mem.reset_session(Some("s1")).unwrap();
    assert!(!recall_s(&mut mem, &lib, q, "s1").is_empty());
}

#[test]
fn lone_word_of_a_keyword_phrase_is_weak_evidence() {
    let e = env();
    let project = e.project();
    let lib = rules(
        &project,
        vec![
            with_keywords(
                rule("env", "Never commit .env files"),
                &["environment variables", "dotenv"],
            ),
            with_keywords(
                rule("ci", "CI secrets live in the vault"),
                &["ci variables", "pipeline"],
            ),
        ],
    );
    let mut mem = Memory::new(Some(&project));
    assert!(!recall(&mut mem, &lib, "load the environment variables for staging").is_empty()); // whole phrase
    assert!(recall(
        &mut mem,
        &lib,
        "rename the variable tmp to buffer in the csv parser"
    )
    .is_empty()); // one word
}

#[test]
fn tool_recall_uses_only_the_agents_triggers() {
    let e = env();
    let project = e.project();
    let lib = rules(
        &project,
        vec![
            with_keywords(
                rule("cache", "Cache with redis in strings.py"),
                &["strings", "utils"],
            ),
            with_triggers(
                rule("flags", "New features ship behind a flag"),
                json!({"paths": ["src/**"]}),
            ),
            with_triggers(
                rule("gen", "Never hand-edit the generated client"),
                json!({"paths": ["src/client/generated/**"]}),
            ),
        ],
    );
    let mut mem = Memory::new(Some(&project));
    // word overlap with the file name is not a trigger: only the files/commands the agent named count
    let edit =
        json!({"file_path": "/repo/lib/utils/strings.py", "old_string": "a", "new_string": "b"});
    assert!(tool(&mut mem, &lib, "Edit", edit).is_empty());
    // every matching trigger fires; the more specific one first
    let write = json!({"file_path": "/repo/src/client/generated/users.ts", "content": ""});
    assert_eq!(tool(&mut mem, &lib, "Write", write), ["gen", "flags"]);
}

#[test]
fn search_has_no_gate_and_ranks_by_match() {
    let e = env();
    let project = e.project();
    let lib = rules(
        &project,
        vec![
            with_keywords(
                rule("mig", "Run alembic for schema changes"),
                &["database migration"],
            ),
            rule("log", "Use the app logger, never print()"),
            rule("ui", "Components use Tailwind classes"),
        ],
    );
    let mut mem = Memory::new(Some(&project));
    assert_eq!(
        ids(&mem.search(&lib, "database migration schema alembic", 8))[0],
        "mig"
    );
    // one everyday word is too weak for automatic injection, but the agent asked: show it
    assert_eq!(ids(&mem.search(&lib, "print", 8)), ["log"]);
    assert!(mem.search(&lib, "kubernetes helm chart", 8).is_empty());
}

#[test]
fn index_lines_fit_the_budget_most_important_first() {
    let e = env();
    let project = e.project();
    let rs: Vec<Rule> = (0..10)
        .map(|i| {
            let mut r = rule(
                &format!("r{i}"),
                &format!("Lesson number {i} {}", "x".repeat(50)),
            );
            r.importance = float_value(i as f64 / 10.0);
            r
        })
        .collect();
    let lib = rules(&project, rs);
    let mem = Memory::new(Some(&project));
    let (lines, omitted) = mem.index_lines(&lib, 300);
    assert!(lines[0].starts_with("- r9 (lesson)"));
    assert_eq!(omitted, 10 - lines.len());
    assert!(lines.iter().map(|l| l.chars().count()).sum::<usize>() <= 300);
    assert_eq!(mem.index_lines(&lib, 4000).1, 0);
}

#[test]
fn everyday_word_alone_is_not_evidence() {
    // 'log' is rare in this library but common in developer prose (background prior)
    let e = env();
    let project = e.project();
    let lib = rules(
        &project,
        vec![
            rule("logger", "Use the app logger, never print()"),
            rule("mig", "Run alembic for schema changes"),
        ],
    );
    let mut mem = Memory::new(Some(&project));
    assert!(recall(
        &mut mem,
        &lib,
        "give me a one-liner that counts ERROR lines in app.log per hour"
    )
    .is_empty());
    assert_eq!(
        ids(&recall(
            &mut mem,
            &lib,
            "replace the print calls with the logger"
        )),
        ["logger"]
    );
    assert_eq!(ids(&recall(&mut mem, &lib, "alembic")), ["mig"]); // specific words still work alone
}

#[test]
fn unrelated_prompt_injects_nothing() {
    let e = env();
    let project = e.project();
    let lib = rules(
        &project,
        vec![
            rule("a", "Run database migrations with alembic"),
            rule("b", "Frontend components use Tailwind classes"),
            rule("c", "Use pnpm for packages, not yarn"),
        ],
    );
    let mut mem = Memory::new(Some(&project));
    assert!(recall(&mut mem, &lib, "fix the typo in the about page heading").is_empty());
}

// ---------------------------------------------------------------- shipped examples

#[test]
fn examples_pass_their_own_cases() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("examples");
    let mut files: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|x| x == "json"))
        .collect();
    files.sort();
    assert!(!files.is_empty());
    for f in files {
        let data = read_json(&f);
        checks::validate_spec(&data["check"]).unwrap();
        let cases = data["cases"].as_array().unwrap().clone();
        assert!(
            checks::run_cases(&data["check"], &cases)
                .iter()
                .all(|r| r.ok),
            "{}",
            f.display()
        );
    }
}

#[test]
fn repair_json_escapes() {
    use torsyn::compiler::{loads_proposal, repair_json_escapes};
    // one backslash before s and ( is invalid JSON -> doubled
    assert_eq!(
        repair_json_escapes(r#"{"r": "\s+\(x\)"}"#),
        r#"{"r": "\\s+\\(x\\)"}"#
    );
    // already-valid escapes (\\ \" \n é) are left alone
    assert_eq!(
        repair_json_escapes(r#"{"r": "a\\sb \" \n é"}"#),
        r#"{"r": "a\\sb \" \n é"}"#
    );
    let commented = "{\"decision\": \"add\",  // or supersede\n \"url\": \"https://x.y/*z*/\", /* block */ \"rules\": [],}";
    assert_eq!(
        loads_proposal(commented).unwrap().0,
        json!({"decision": "add", "url": "https://x.y/*z*/", "rules": []})
    );
    let (data, repaired) =
        loads_proposal(r#"{"rules": [{"check": {"match": [{"regex": "\bfoo\b"}]}}]}"#).unwrap();
    assert!(!repaired); // valid JSON, but \b decoded to backspace...
    assert_eq!(data["rules"][0]["check"]["match"][0]["regex"], r"\bfoo\b"); // ...and was restored
}

#[test]
fn polarity_words_are_not_topic_evidence() {
    let e = env();
    let project = e.project();
    let lib = rules(
        &project,
        vec![rule("mig", "Never hand-edit files in migrations/")],
    );
    let mut mem = Memory::new(Some(&project));
    assert!(recall(
        &mut mem,
        &lib,
        "Never commit .env files; .env.example documents the variables."
    )
    .is_empty());
}

#[test]
fn absent_field_is_not_matched_as_empty() {
    // unless file_path "doesn't end in .py" must not exempt Bash calls, which have no file_path at all
    let spec = json!({"tools": ["Bash", "Write"], "match": [{"field": "any", "regex": r"def \w+\(\)"}],
                      "unless": [{"field": "file_path", "regex": r"(?<!\.py)$"}]});
    let bash = json!({"command": "cat > a.py <<'EOF'\ndef f():\nEOF"});
    assert_eq!(
        checks::evaluate(&spec, "Bash", &bash).unwrap(),
        checks::VIOLATE
    );
    let write = json!({"file_path": "notes.md", "content": "def f():"});
    assert_eq!(
        checks::evaluate(&spec, "Write", &write).unwrap(),
        checks::COMPLY
    );
}

#[test]
fn anchor_lint_has_no_false_positives() {
    use torsyn::compiler::lint_warnings;
    let warns = |rx: &str| {
        !lint_warnings(
            &json!({"check": {"tools": ["Write"], "match": [{"field": "content", "regex": rx}]}}),
        )
        .is_empty()
    };
    assert!(warns(r"^import jwt") && warns(r"secret$"));
    assert!(
        !warns(r"(?im)^import jwt$")
            && !warns(r"(?m:^x)")
            && !warns(r"[$\{]key")
            && !warns(r"\$HOME")
    );
}

// ---------------------------------------------------------------- graph memory: kinds, outcome, links

fn kind_rule(id: &str, kind: &str) -> Rule {
    let mut r = Rule::new(id, "something");
    r.kind = kind.into();
    r
}

fn link(rel: &str, to: &str) -> torsyn::library::Link {
    torsyn::library::Link {
        rel: rel.into(),
        to: to.into(),
    }
}

fn concept(id: &str) -> Rule {
    let mut c = kind_rule(id, "concept");
    c.triggers = json!({"paths": ["src/pay/**"]});
    c
}

fn view_of(rules: Vec<Rule>) -> Library {
    let mut lib = Library::empty(std::path::PathBuf::from("library.json"));
    for r in rules {
        lib.add(r);
    }
    lib
}

#[test]
fn attempt_needs_outcome() {
    let lib = view_of(vec![]);
    let mut a = kind_rule("a_1", "attempt");
    let err = torsyn::library::validate_memory(&lib, &a).unwrap_err();
    assert!(err.contains("outcome"), "{err}");
    a.outcome = Some("maybe".into());
    let err = torsyn::library::validate_memory(&lib, &a).unwrap_err();
    assert!(err.contains("outcome"), "{err}");
    a.outcome = Some("failed".into());
    assert!(torsyn::library::validate_memory(&lib, &a).is_ok());
}

#[test]
fn concept_needs_a_path() {
    let lib = view_of(vec![]);
    let c = kind_rule("c_1", "concept");
    let err = torsyn::library::validate_memory(&lib, &c).unwrap_err();
    assert!(err.contains("path"), "{err}");
    assert!(torsyn::library::validate_memory(&lib, &concept("c_1")).is_ok());
}

#[test]
fn link_rules() {
    let mut old = concept("c_old");
    old.status = SUPERSEDED.into();
    old.invalid_at = Some("2026-01-01T00:00:00Z".into());
    let lib = view_of(vec![concept("c_1"), old]);
    let check = |rule: &Rule| torsyn::library::validate_memory(&lib, rule);

    let mut r = Rule::new("r_1", "x");
    r.links = vec![link("about", "c_1")];
    assert!(check(&r).is_ok());

    r.links = vec![link("about", "c_missing")];
    assert!(check(&r).unwrap_err().contains("unknown"));
    r.links = vec![link("likes", "c_1")];
    assert!(check(&r).unwrap_err().contains("relation"));
    r.links = vec![link("see_also", "r_1")];
    assert!(check(&r).unwrap_err().contains("itself"));
    r.links = vec![link("about", "c_old")];
    assert!(check(&r).unwrap_err().contains("not live"));

    r.scope = "personal".into();
    r.links = vec![link("about", "c_1")];
    assert!(check(&r).unwrap_err().contains("personal"));
}

#[test]
fn links_and_outcome_round_trip() {
    let mut r = kind_rule("a_1", "attempt");
    r.outcome = Some("worked".into());
    r.links = vec![
        link("fixes", "r_9"),
        link("about", "c_1"),
        link("see_also", "r_2"),
    ];
    r.home = Some(std::path::PathBuf::from("x.json"));
    let v = r.to_value();
    assert_eq!(v["outcome"], "worked");
    assert_eq!(
        v["links"],
        json!([
            {"rel": "fixes", "to": "r_9"},
            {"rel": "about", "to": "c_1"},
            {"rel": "see_also", "to": "r_2"}
        ])
    );
    assert!(v.get("home").is_none());
    let mut back = Rule::from_value(&v).unwrap();
    assert_eq!(back.links, r.links);
    assert_eq!(back.outcome, r.outcome);
    assert_eq!(back.home, None);
    back.home = r.home.clone();
    assert_eq!(back, r);

    let plain = Rule::new("r_1", "x").to_value();
    assert!(plain.get("outcome").is_none());
    assert!(plain.get("links").is_none());
}

#[test]
fn library_without_links_saves_byte_identical() {
    let e = env();
    let project = e.project();
    let lib = rules(&project, vec![Rule::new("r_1", "x"), Rule::new("r_2", "y")]);
    let before = std::fs::read(&lib.path).unwrap();
    let mut again = Library::load(&project).unwrap();
    again.save().unwrap();
    // save bumps the version counter; everything else must be byte-identical
    let bump = |b: Vec<u8>| {
        String::from_utf8(b)
            .unwrap()
            .replace("\"version\": 2", "\"version\": 1")
    };
    assert_eq!(
        bump(std::fs::read(&lib.path).unwrap()),
        bump(before.clone())
    );
    let text = String::from_utf8(before).unwrap();
    assert!(!text.contains("\"links\"") && !text.contains("\"outcome\""));
}

// ---------------------------------------------------------------- node files (one per librarian memory)

fn node(root: &std::path::Path, id: &str, text: &str) -> Rule {
    let mut r = Rule::new(id, text);
    r.home = Some(torsyn::library::node_path(root, id));
    r
}

/// A project with r_1 in library.json and m_1, m_2 as node files.
fn project_with_nodes(e: &Env) -> std::path::PathBuf {
    let project = e.project();
    let mut lib = Library::load(&project).unwrap();
    lib.add(Rule::new("r_1", "lesson in the library"));
    lib.add(node(&project, "m_1", "first memory"));
    lib.add(node(&project, "m_2", "second memory"));
    lib.save().unwrap();
    project
}

#[test]
fn nodes_load_with_library() {
    let e = env();
    let project = project_with_nodes(&e);
    assert!(torsyn::library::node_path(&project, "m_1").is_file());
    let view = Library::view(Some(&project)).unwrap();
    let ids: Vec<&str> = view.rules.iter().map(|r| r.id.as_str()).collect();
    assert_eq!(ids, ["r_1", "m_1", "m_2"]);
    assert!(view.get("r_1").unwrap().home.is_none());
    assert_eq!(
        view.get("m_1").unwrap().home,
        Some(torsyn::library::node_path(&project, "m_1"))
    );
    // the library file holds only the lesson without a home
    let text = std::fs::read_to_string(project.join(".torsyn/library.json")).unwrap();
    assert!(text.contains("r_1") && !text.contains("m_1"));
    assert!(Library::owner(Some(&project), "m_2").unwrap().is_some());
}

#[test]
fn save_routes_rules_home_and_leaves_unchanged_nodes_alone() {
    let e = env();
    let project = project_with_nodes(&e);
    let lib_file = project.join(".torsyn/library.json");
    let m1 = torsyn::library::node_path(&project, "m_1");
    let m2 = torsyn::library::node_path(&project, "m_2");
    let (lib_before, m1_before, m2_before) = (
        std::fs::read(&lib_file).unwrap(),
        std::fs::read(&m1).unwrap(),
        std::fs::read(&m2).unwrap(),
    );
    let m2_time = std::fs::metadata(&m2).unwrap().modified().unwrap();
    std::thread::sleep(std::time::Duration::from_millis(30));
    let mut lib = Library::load(&project).unwrap();
    lib.revise("m_1", |r| r.requirement = "first memory, revised".into())
        .unwrap();
    lib.save().unwrap();
    assert_ne!(std::fs::read(&m1).unwrap(), m1_before);
    assert!(std::fs::read_to_string(&m1)
        .unwrap()
        .contains("first memory, revised"));
    assert_eq!(std::fs::read(&m2).unwrap(), m2_before);
    assert_eq!(std::fs::metadata(&m2).unwrap().modified().unwrap(), m2_time);
    assert_eq!(std::fs::read(&lib_file).unwrap(), lib_before);
    // retiring a node marks it in its own file
    let mut lib = Library::load(&project).unwrap();
    lib.retire("m_2", "no longer true", None).unwrap();
    lib.save().unwrap();
    assert_ne!(std::fs::read(&m2).unwrap(), m2_before);
    assert_eq!(
        Library::load(&project).unwrap().get("m_2").unwrap().status,
        "inactive"
    );
}

#[test]
fn broken_node_file_is_skipped_and_logged() {
    let e = env();
    let project = project_with_nodes(&e);
    let dir = project.join(".torsyn/memory");
    std::fs::write(dir.join("m_bad.json"), "<<<<<<< HEAD\n{").unwrap();
    std::fs::write(dir.join("m_list.json"), "[1, 2]").unwrap();
    let lib = Library::load(&project).unwrap();
    let ids: Vec<&str> = lib.rules.iter().map(|r| r.id.as_str()).collect();
    assert_eq!(ids, ["r_1", "m_1", "m_2"]);
    let log = std::fs::read_to_string(project.join(".torsyn/errors.log")).unwrap();
    assert!(log.contains("m_bad.json") && log.contains("m_list.json"));
    // saving afterwards leaves the broken files as they are
    let mut lib = lib;
    lib.save().unwrap();
    assert_eq!(
        std::fs::read_to_string(dir.join("m_bad.json")).unwrap(),
        "<<<<<<< HEAD\n{"
    );
}

#[test]
fn node_cache_serves_unchanged_files_and_sees_changes() {
    let e = env();
    let project = e.project();
    torsyn::library::ensure_project_dir(&project).unwrap();
    let mut lib = Library::load(&project).unwrap();
    lib.add(node(&project, "m_1", "alpha one"));
    lib.save().unwrap();
    let m1 = torsyn::library::node_path(&project, "m_1");
    let req = |p: &std::path::Path, id: &str| {
        Library::load(p)
            .unwrap()
            .get(id)
            .map(|r| r.requirement.clone())
    };
    assert_eq!(req(&project, "m_1").as_deref(), Some("alpha one"));
    assert!(project.join(".torsyn/memory.cache").is_file());
    assert!(std::fs::read_to_string(project.join(".torsyn/.gitignore"))
        .unwrap()
        .lines()
        .any(|l| l == "memory.cache"));
    // same name, size and time: the cached copy is served, the file is not read again
    let when = std::fs::metadata(&m1).unwrap().modified().unwrap();
    let text = std::fs::read_to_string(&m1)
        .unwrap()
        .replace("alpha one", "alpha two");
    std::fs::write(&m1, &text).unwrap();
    std::fs::File::options()
        .write(true)
        .open(&m1)
        .unwrap()
        .set_modified(when)
        .unwrap();
    assert_eq!(req(&project, "m_1").as_deref(), Some("alpha one"));
    // a real change (size or time) is seen
    std::fs::write(&m1, text.replace("alpha two", "alpha three")).unwrap();
    assert_eq!(req(&project, "m_1").as_deref(), Some("alpha three"));
    // a new file and a removed one are seen
    let mut lib = Library::load(&project).unwrap();
    lib.add(node(&project, "m_2", "beta"));
    lib.save().unwrap();
    assert_eq!(req(&project, "m_2").as_deref(), Some("beta"));
    std::fs::remove_file(&m1).unwrap();
    assert_eq!(req(&project, "m_1"), None);
    assert_eq!(req(&project, "m_2").as_deref(), Some("beta"));
}

#[test]
fn record_reports_possible_duplicate() {
    let e = env();
    let project = e.project();
    let long = |tail: &str| {
        format!(
            "Always run database migrations inside a transaction, verify the rollback script locally, {tail} production tables beforehand, notify the release manager, and archive migration logs afterwards."
        )
    };
    let first = torsyn::record::record(
        Some(&project),
        &json!({"rules": [{"requirement": long("snapshot"), "rationale": "avoids half-promoted releases"}]}),
        false,
    )
    .unwrap();
    assert!(first.ok, "{:?}", first.lines);
    assert!(!first.lines.join("\n").contains("possible duplicate"));
    let old = first.saved_ids[0].clone();
    let second = torsyn::record::record(
        Some(&project),
        &json!({"rules": [{"requirement": long("backup"), "rationale": "avoids half-promoted releases"}]}),
        false,
    )
    .unwrap();
    let text = second.lines.join("\n");
    assert!(
        text.contains(&format!("possible duplicate of {old}")) && old.starts_with("r_"),
        "{text}"
    );
    let note = text
        .lines()
        .find(|l| l.starts_with("possible duplicate"))
        .unwrap();
    assert!(!note.contains("  "), "{note}");
}

#[test]
fn scaling_curves_stay_flat() {
    let _env = env();
    let small = torsyn::bench::scale_row(100).unwrap();
    let big = torsyn::bench::scale_row(2000).unwrap();
    let f = |r: &Value, k: &str| r[k].as_f64().unwrap();
    assert!(
        f(&small, "recall_at_5") - f(&big, "recall_at_5") <= 0.05,
        "{small} {big}"
    );
    for r in [&small, &big] {
        assert!(r["recall_at_5_stale"].as_f64().is_some(), "{r}");
        assert!(f(r, "false_injection_rate") <= 0.02, "{r}");
        assert!(f(r, "tokens_injected_max") <= f(r, "token_budget"), "{r}");
    }
}

#[test]
fn malformed_links_are_dropped_and_logged() {
    let e = env();
    let project = e.project();
    torsyn::library::ensure_project_dir(&project).unwrap();
    let links = json!([{"rel": "about", "to": "c1"}, "junk", {"rel": "about"}]);
    let lib_json = json!({"version": 1, "rules": [
        {"id": "r1", "requirement": "Run tests", "links": links}]});
    std::fs::write(
        project.join(".torsyn/library.json"),
        serde_json::to_string(&lib_json).unwrap(),
    )
    .unwrap();
    let dir = project.join(".torsyn/memory");
    std::fs::create_dir_all(&dir).unwrap();
    let node = json!({"id": "m_1", "requirement": "Use locks", "links": [{"to": "c1"}]});
    std::fs::write(dir.join("m_1.json"), serde_json::to_string(&node).unwrap()).unwrap();
    let lib = Library::load(&project).unwrap();
    assert_eq!(lib.get("r1").unwrap().links.len(), 1);
    assert!(lib.get("m_1").unwrap().links.is_empty());
    let log = std::fs::read_to_string(project.join(".torsyn/errors.log")).unwrap_or_default();
    assert!(log.contains("r1: 2 link(s)"), "{log}");
    assert!(log.contains("m_1: 1 link(s)"), "{log}");
}
