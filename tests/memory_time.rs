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
use torsyn::memory::{Memory, RetrieveOpts, STALE_DAYS};
use torsyn::record::parse_until;
use torsyn::scale::gate::{query_len, Calibration, Gumbel, GATE_P};
use torsyn::scale::rng::XorShift;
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

// ---------------------------------------------------------------- retrieval pipeline

/// The existing recall fixtures (tests/core.rs) as one 10-lesson library, no links.
fn tiny_library(project: &std::path::Path) -> Library {
    let mut lib = Library::load(project).unwrap();
    let mut add = |id: &str, req: &str, imp: Option<f64>, kw: &[&str]| {
        let mut r = rule_(id, req);
        if let Some(i) = imp {
            r.importance = torsyn::pyjson::float_value(i);
        }
        r.keywords = kw.iter().map(|s| s.to_string()).collect();
        lib.add(r);
    };
    add(
        "r1",
        "Run database migrations with alembic, never edit schema by hand",
        None,
        &[],
    );
    add("r2", "Frontend components use Tailwind classes", None, &[]);
    add("r4", "Use pnpm for packages", None, &[]);
    add("lo", "deploy scripts live in ops folder", Some(0.1), &[]);
    add("hi", "deploy scripts need approval", Some(1.0), &[]);
    add("a", "telemetry goes to honeycomb", None, &[]);
    add("b", "telemetry goes to datadog agents", None, &[]);
    add("c", "caching uses redis", None, &[]);
    add(
        "mig",
        "Run alembic for schema changes",
        None,
        &["database migration"],
    );
    add("ui", "Components use Tailwind classes", Some(0.9), &[]);
    lib.save().unwrap();
    lib
}

const TINY_QUERIES: [&str; 10] = [
    "add a migration to the database schema",
    "install packages",
    "deploy scripts",
    "telemetry",
    "redis",
    "tailwind components",
    "alembic",
    "fix the typo in the about page heading",
    "database schema migration",
    "kubernetes",
];

fn opts(gate: bool) -> RetrieveOpts {
    RetrieveOpts {
        budget_chars: 4000,
        include_archive: false,
        gate,
        session_id: None,
        seed: Some(7),
        record: true,
    }
}

fn retrieved_ids(mem: &mut Memory, lib: &Library, q: &str, gate: bool) -> Vec<String> {
    mem.retrieve(lib, q, &opts(gate))
        .hits
        .into_iter()
        .map(|h| h.rule.id)
        .collect()
}

#[test]
fn tiny_library_behaves_as_before() {
    // what v1.0 `recall_simple(lib, q, 5)` returned for each of TINY_QUERIES
    let gold: [&[&str]; 10] = [
        &["r1", "mig"],
        &["r4"],
        &["hi", "lo"],
        &["a", "b"],
        &["c"],
        &["ui", "r2"],
        &["mig", "r1"],
        &[],
        &["r1", "mig"],
        &[],
    ];
    let e = env();
    let project = e.project();
    let lib = tiny_library(&project);
    let mut mem = Memory::new(Some(&project));
    for (q, want) in TINY_QUERIES.iter().zip(gold) {
        assert_eq!(retrieved_ids(&mut mem, &lib, q, true), want, "query {q:?}");
        let simple: Vec<String> = mem
            .recall_simple(&lib, q, 5)
            .into_iter()
            .map(|h| h.rule.id)
            .collect();
        assert_eq!(simple, want, "recall_simple {q:?}");
    }
    // every hit shown is recorded in local state
    let st = torsyn::state::Store::new(&project.join(".torsyn")).load();
    // r1 is a hit of three queries, each run through `retrieve` and `recall_simple`
    assert_eq!(st.shown.get("r1").map(Vec::len), Some(6));
    assert_eq!(st.shown.len(), 10, "{:?}", st.shown.keys());
}

#[test]
fn linked_neighbour_is_found() {
    let e = env();
    let project = e.project();
    let mut lib = tiny_library(&project);
    let mut fact = rule_(
        "f_shared",
        "The staging database is shared with the QA team",
    );
    fact.kind = "fact".into();
    fact.links = vec![torsyn::library::Link {
        rel: "caused_by".into(),
        to: "r1".into(),
    }];
    lib.add(fact);
    lib.save().unwrap();
    let mut mem = Memory::new(Some(&project));
    let got = retrieved_ids(&mut mem, &lib, "edit the schema by hand with alembic", true);
    assert_eq!(got.first().map(String::as_str), Some("r1"), "{got:?}");
    assert!(got.contains(&"f_shared".to_string()), "{got:?}");
    // the neighbour joins below the direct hits
    let pos = |id: &str| got.iter().position(|g| g == id).unwrap();
    assert!(pos("f_shared") > pos("r1"));
}

/// Made-up single-token words (consonant-vowel syllables) with Zipf frequencies.
fn synthetic_text(words: &[String], cdf: &[f64], len: usize, rng: &mut XorShift) -> String {
    (0..len)
        .map(|_| {
            let u = rng.next_f64();
            words[cdf.partition_point(|c| *c < u).min(words.len() - 1)].as_str()
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[test]
fn irrelevant_query_returns_nothing() {
    let cons: Vec<char> = "bdfgklmnprstvz".chars().collect();
    let vows: Vec<char> = "aeiou".chars().collect();
    let per = cons.len() * vows.len();
    let syl = |k: usize| format!("{}{}", cons[k % cons.len()], vows[k / cons.len()]);
    let words: Vec<String> = (0..3000)
        .map(|i| {
            format!(
                "{}{}{}",
                syl(i % per),
                syl((i / per) % per),
                syl(i / (per * per))
            )
        })
        .collect();
    let w: Vec<f64> = (1..=words.len()).map(|r| 1.0 / r as f64).collect();
    let total: f64 = w.iter().sum();
    let mut acc = 0.0;
    let cdf: Vec<f64> = w
        .iter()
        .map(|x| {
            acc += x / total;
            acc
        })
        .collect();
    let mut rng = XorShift::new(2026);
    let e = env();
    let project = e.project();
    let mut lib = Library::load(&project).unwrap();
    for i in 0..2000 {
        let len = 10 + (rng.next_f64() * 21.0) as usize;
        lib.add(rule_(
            &format!("m{i:04}"),
            &synthetic_text(&words, &cdf, len, &mut rng),
        ));
    }
    lib.save().unwrap();
    let lib = Library::view(Some(&project)).unwrap();
    let mut mem = Memory::new(Some(&project));
    let idx = torsyn::memory::Index::new(lib.live().into_iter().cloned().collect());
    // the first retrieval calibrates the significance gate on this library and stores it
    let first = synthetic_text(&words, &cdf, 6, &mut rng);
    mem.retrieve(&lib, &first, &opts(true));
    let st = torsyn::state::Store::new(&project.join(".torsyn")).load();
    let g = st.gate.as_ref().expect("calibrated");
    assert_eq!(g.live, 2000);
    assert!(!g.buckets.is_empty(), "no fit");
    let cal = Calibration {
        buckets: g
            .buckets
            .iter()
            .map(|(m, mu, beta)| {
                (
                    *m,
                    Gumbel {
                        mu: *mu,
                        beta: *beta,
                    },
                )
            })
            .collect(),
    };
    // the significance gate passes no BM25 hit of an irrelevant query (the lexical fallback may:
    // see `Memory::retrieve`)
    let mut queries = vec![first];
    queries.extend((0..4).map(|_| synthetic_text(&words, &cdf, 6, &mut rng)));
    for q in &queries {
        let toks = torsyn::memory::tokenize(q);
        let qlen = query_len(&toks);
        for (i, score, _, _) in idx.search(&toks) {
            let p = cal.p_value(qlen, score).expect("a fit");
            assert!(p >= GATE_P, "{q:?}: {} passes at p = {p}", idx.rules[i].id);
        }
    }
    // a query written for one item still finds it
    let target = lib.get("m0042").unwrap().requirement.clone();
    let mut toks: Vec<&str> = target.split(' ').collect();
    toks.sort();
    toks.dedup();
    let idf = |w: &str| idx.term_idf(&torsyn::memory::tokenize(w)[0]);
    toks.sort_by(|a, b| idf(b).total_cmp(&idf(a)));
    let q = toks[..3].join(" ");
    let got = retrieved_ids(&mut mem, &lib, &q, true);
    assert!(got.contains(&"m0042".to_string()), "{q:?} -> {got:?}");
}

#[test]
fn gate_recalibrates_when_the_live_count_moves_10_percent() {
    let e = env();
    let project = e.project();
    let text = |i: usize| format!("alpha{i} beta{} gamma{} shared words here", i % 7, i % 11);
    let live_of_gate = |n: usize| {
        let mut lib = Library::load(&project).unwrap();
        for i in lib.rules.len()..n {
            lib.add(rule_(&format!("m{i:03}"), &text(i)));
        }
        lib.save().unwrap();
        let lib = Library::view(Some(&project)).unwrap();
        let mut mem = Memory::new(Some(&project));
        mem.retrieve(&lib, "alpha3 beta3 shared", &opts(true));
        let st = torsyn::state::Store::new(&project.join(".torsyn")).load();
        st.gate.expect("calibrated").live
    };
    assert_eq!(live_of_gate(100), 100);
    // 9% more: the stored calibration is kept
    assert_eq!(live_of_gate(109), 100);
    // 10% more than the count it was fit on: fit again
    assert_eq!(live_of_gate(110), 110);
}
