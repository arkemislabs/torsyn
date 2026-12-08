//! The librarian's operations (`torsyn_digest` with `apply`): validated as a batch, written as one.

#[path = "support/mod.rs"]
mod support;

use std::path::Path;

use serde_json::{json, Value};
use support::*;
use torsyn::librarian::apply;
use torsyn::library::{node_path, Library, Rule};
use torsyn::mcp::{Server, TOOLS};
use torsyn::memory::Memory;
use torsyn::state::{Digest, Store};

fn store(p: &Path) -> Store {
    Store::new(&p.join(".torsyn"))
}

fn fact(text: &str) -> Value {
    json!({"op": "create", "memory": {"requirement": text, "kind": "fact"}})
}

/// The id of the one memory a create made ("... (r_1234abcd)").
fn created_id(p: &Path, text: &str) -> String {
    Library::load(p)
        .unwrap()
        .rules
        .into_iter()
        .find(|r| r.requirement == text)
        .unwrap()
        .id
}

fn files_under(dir: &Path) -> Vec<(String, String)> {
    let mut out = Vec::new();
    if let Ok(entries) = std::fs::read_dir(dir) {
        for e in entries.flatten() {
            let path = e.path();
            if path.is_dir() {
                out.extend(files_under(&path));
            } else {
                out.push((s(&path), std::fs::read_to_string(&path).unwrap()));
            }
        }
    }
    out.sort();
    out
}

#[test]
fn librarian_check_is_forced_to_warn() {
    let e = env();
    let p = e.project();
    let op = json!({"op": "create", "memory": {
        "requirement": "Use pnpm, never npm install.",
        "mode": "block",
        "check": {
            "tools": ["Bash"],
            "match": [{"field": "command", "regex": r"\bnpm\s+(i|install)\b"}],
            "mode": "block",
        },
        "cases": [
            {"tool": "Bash", "command": "npm install dayjs", "expect": "violate"},
            {"tool": "Bash", "command": "npm i", "expect": "violate"},
            {"tool": "Bash", "command": "pnpm add dayjs", "expect": "ok"},
            {"tool": "Bash", "command": "ls", "expect": "ok"},
        ],
    }});
    let out = apply(&p, "sess-1", &[op]).unwrap();
    assert!(out.contains("1 created"), "{out}");
    let id = created_id(&p, "Use pnpm, never npm install.");
    let file = node_path(&p, &id);
    assert!(file.is_file(), "a librarian memory gets its own node file");
    let stored = read_json(&file);
    assert_eq!(stored["mode"], "warn");
    assert!(stored["check"].is_object(), "{stored}");
    assert_ne!(stored["check"]["mode"], "block");
    let st = store(&p).load();
    assert_eq!(st.origin[&id], "sess-1");
    assert!(st.verified.contains_key(&id));
    // the enforced check warns, never blocks
    let hook = run_hook(
        "pre-tool-use",
        &json!({"cwd": s(&p), "tool_name": "Bash", "tool_input": {"command": "npm install left-pad"}}),
    )
    .unwrap();
    let text = hook.to_string();
    assert!(!text.contains("\"deny\""), "{text}");
}

#[test]
fn invalid_op_writes_nothing() {
    let e = env();
    let p = e.project();
    let mut lib = Library::load(&p).unwrap();
    lib.add(Rule::new("r_keep", "Keep the retry worker idempotent"));
    lib.save().unwrap();
    let before = files_under(&p.join(".torsyn"));
    let ops = [
        fact("The retry worker reads jobs from Redis"),
        json!({"op": "link", "from": "r_keep", "rel": "about", "to": "r_missing"}),
        json!({"op": "verdict", "id": "r_keep", "verdict": "great"}),
        json!({"op": "create", "memory": {"requirement": "Tried a lock", "kind": "attempt"}}),
        json!({"op": "teleport"}),
    ];
    let err = apply(&p, "sess-1", &ops).unwrap_err().to_string();
    for want in [
        "op 1",
        "op 2",
        "op 3",
        "op 4",
        "r_missing",
        "great",
        "outcome",
    ] {
        assert!(err.contains(want), "{want} missing from: {err}");
    }
    assert!(!err.contains("op 0"), "{err}");
    assert_eq!(files_under(&p.join(".torsyn")), before);
}

#[test]
fn same_as_sets_verified_not_file() {
    let e = env();
    let p = e.project();
    apply(
        &p,
        "sess-1",
        &[fact("The sync job runs every five minutes")],
    )
    .unwrap();
    let id = created_id(&p, "The sync job runs every five minutes");
    let file = node_path(&p, &id);
    let text = std::fs::read_to_string(&file).unwrap();
    store(&p)
        .update(|s| {
            s.verified
                .insert(id.clone(), "2020-01-01T00:00:00+00:00".into());
        })
        .unwrap();
    let out = apply(&p, "sess-2", &[json!({"op": "same_as", "id": id})]).unwrap();
    assert!(out.contains("1 confirmed"), "{out}");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), text);
    assert!(store(&p).load().verified[&id].as_str() > "2026");
}

#[test]
fn verified_resets_staleness() {
    let e = env();
    let p = e.project();
    let old = "2024-01-01T00:00:00+00:00";
    let mut lib = Library::load(&p).unwrap();
    for (id, kind) in [("r_fact", "fact"), ("r_try", "attempt")] {
        let mut r = Rule::new(id, format!("an old {kind}"));
        r.kind = kind.into();
        r.outcome = (kind == "attempt").then(|| "failed".to_string());
        r.updated_at = old.into();
        r.created_at = old.into();
        r.valid_from = old.into();
        lib.add(r);
    }
    lib.save().unwrap();
    let view = Library::view(Some(&p)).unwrap();
    let mem = Memory::new(Some(&p));
    let stale: Vec<String> = mem
        .stale(&view, 180.0)
        .iter()
        .map(|(r, _)| r.id.clone())
        .collect();
    assert_eq!(stale, ["r_fact"], "attempts are never reported stale");
    apply(&p, "sess-1", &[json!({"op": "same_as", "id": "r_fact"})]).unwrap();
    let mem = Memory::new(Some(&p));
    assert!(mem.stale(&view, 180.0).is_empty());
    let st = store(&p).load();
    let touched = mem.last_touched(view.get("r_fact").unwrap(), &st);
    assert_eq!(
        touched,
        torsyn::timeutil::parse_time(&st.verified["r_fact"]).unwrap()
    );
}

#[test]
fn verdicts_update_usefulness() {
    let e = env();
    let p = e.project();
    let mut lib = Library::load(&p).unwrap();
    lib.add(Rule::new("r_one", "Run the migrations before the worker"));
    lib.save().unwrap();
    let out = apply(
        &p,
        "sess-1",
        &[
            json!({"op": "verdict", "id": "r_one", "verdict": "helped"}),
            json!({"op": "verdict", "id": "r_one", "verdict": "helped"}),
            json!({"op": "verdict", "id": "r_one", "verdict": "wrong"}),
            json!({"op": "verdict", "id": "r_one", "verdict": "ignored"}),
        ],
    )
    .unwrap();
    assert!(out.contains("4 verdicts"), "{out}");
    assert_eq!(store(&p).load().useful["r_one"], (3.0, 2.25));
}

#[test]
fn conflict_is_stored_locally() {
    let e = env();
    let p = e.project();
    let mut lib = Library::load(&p).unwrap();
    lib.add(Rule::new("r_a", "Deploy on Fridays"));
    lib.add(Rule::new("r_b", "Never deploy on Fridays"));
    lib.save().unwrap();
    let lib_text = std::fs::read_to_string(p.join(".torsyn/library.json")).unwrap();
    let note = "The user said both; ask which holds";
    apply(
        &p,
        "sess-1",
        &[json!({"op": "conflict", "ids": ["r_a", "r_b"], "note": note})],
    )
    .unwrap();
    let st = store(&p).load();
    assert_eq!(st.conflicts.len(), 1);
    assert_eq!(st.conflicts[0].ids, ["r_a", "r_b"]);
    assert_eq!(st.conflicts[0].note, note);
    assert!(!st.conflicts[0].at.is_empty());
    assert_eq!(
        std::fs::read_to_string(p.join(".torsyn/library.json")).unwrap(),
        lib_text
    );
    assert!(!p.join(".torsyn/memory").exists());
}

#[test]
fn supersede_and_link_are_validated_and_written() {
    let e = env();
    let p = e.project();
    let mut lib = Library::load(&p).unwrap();
    let mut concept = Rule::new(
        "c_sync",
        "sync: the job that copies orders to the warehouse",
    );
    concept.kind = "concept".into();
    concept.triggers = json!({"paths": ["src/sync/**"]});
    lib.add(concept);
    lib.add(Rule::new("r_old", "The sync job runs hourly"));
    lib.save().unwrap();
    let out = apply(
        &p,
        "sess-1",
        &[
            json!({"op": "supersede", "id": "r_old", "memory": {
                "requirement": "The sync job runs every five minutes", "kind": "fact",
                "links": [{"rel": "about", "to": "c_sync"}]}}),
            json!({"op": "link", "from": "c_sync", "rel": "see_also", "to": "r_old"}),
        ],
    )
    .unwrap_err()
    .to_string();
    // r_old is superseded by op 0, so op 1 may not link to it
    assert!(out.contains("op 1") && out.contains("not live"), "{out}");
    let out = apply(
        &p,
        "sess-1",
        &[json!({"op": "supersede", "id": "r_old", "memory": {
            "requirement": "The sync job runs every five minutes", "kind": "fact",
            "links": [{"rel": "about", "to": "c_sync"}]}})],
    )
    .unwrap();
    assert!(out.contains("1 superseded"), "{out}");
    let lib = Library::load(&p).unwrap();
    let old = lib.get("r_old").unwrap();
    assert!(!old.live());
    let new = lib.get(old.superseded_by.as_deref().unwrap()).unwrap();
    assert_eq!(new.links[0].to, "c_sync");
    assert!(node_path(&p, &new.id).is_file());
}

#[test]
fn concept_summary_is_capped() {
    let e = env();
    let p = e.project();
    let long = "a".repeat(241);
    let err = apply(
        &p,
        "sess-1",
        &[json!({"op": "create", "memory": {
            "requirement": long, "kind": "concept", "triggers": {"paths": ["src/**"]}}})],
    )
    .unwrap_err()
    .to_string();
    assert!(err.contains("op 0") && err.contains("240"), "{err}");
}

/// A concept and five failed attempts about it that say nearly the same thing.
fn five_attempts(p: &Path) -> Vec<String> {
    let mut lib = Library::load(p).unwrap();
    let mut concept = Rule::new("c_sync", "sync: the retry worker that copies orders");
    concept.kind = "concept".into();
    concept.triggers = json!({"paths": ["src/sync/**"]});
    lib.add(concept);
    let fixes = [
        "a mutex",
        "a semaphore",
        "a file lock",
        "a redis lock",
        "an advisory lock",
    ];
    let mut ids = Vec::new();
    for (i, f) in fixes.iter().enumerate() {
        let mut r = Rule::new(
            format!("a_{i}"),
            format!("Tried guarding the sync retry worker with {f} to stop duplicate jobs"),
        );
        r.kind = "attempt".into();
        r.outcome = Some("failed".into());
        r.rationale = "jobs still ran twice after a restart".into();
        r.links = vec![torsyn::library::Link {
            rel: "about".into(),
            to: "c_sync".into(),
        }];
        ids.push(r.id.clone());
        lib.add(r);
    }
    lib.save().unwrap();
    ids
}

#[test]
fn longer_merge_rejected() {
    let e = env();
    let p = e.project();
    let ids = five_attempts(&p);
    let before = files_under(&p.join(".torsyn"));
    let long = format!(
        "Locks never helped: {}",
        "every lock failed again. ".repeat(30)
    );
    let err = apply(
        &p,
        "sess-1",
        &[json!({"op": "merge", "ids": ids, "memory": {
            "requirement": long, "kind": "attempt", "outcome": "failed"}})],
    )
    .unwrap_err()
    .to_string();
    assert!(err.contains("op 0") && err.contains("not shorter"), "{err}");
    assert_eq!(files_under(&p.join(".torsyn")), before);
}

#[test]
fn accepted_merge_supersedes_members_with_derived_from() {
    let e = env();
    let p = e.project();
    let ids = five_attempts(&p);
    let out = apply(
        &p,
        "sess-1",
        &[json!({"op": "merge", "ids": ids, "memory": {
            "requirement": "No lock around the sync retry worker stopped duplicate jobs",
            "kind": "attempt", "outcome": "failed",
            "rationale": "jobs ran twice after a restart",
            "links": [{"rel": "about", "to": "c_sync"}]}})],
    )
    .unwrap();
    assert!(out.contains("1 merged"), "{out}");
    let lib = Library::load(&p).unwrap();
    let merged = lib
        .rules
        .iter()
        .find(|r| r.requirement.starts_with("No lock"))
        .unwrap();
    assert!(merged.live() && node_path(&p, &merged.id).is_file());
    let derived: Vec<&str> = merged
        .links
        .iter()
        .filter(|l| l.rel == "derived_from")
        .map(|l| l.to.as_str())
        .collect();
    assert_eq!(derived, ids.iter().map(String::as_str).collect::<Vec<_>>());
    for id in &ids {
        let m = lib.get(id).unwrap();
        assert!(!m.live(), "{id} is history now");
        assert_eq!(m.superseded_by.as_deref(), Some(merged.id.as_str()));
    }
    assert_eq!(store(&p).load().origin[&merged.id], "sess-1");
}

#[test]
fn merge_needs_live_non_exempt_members() {
    let e = env();
    let p = e.project();
    let ids = five_attempts(&p);
    let err = apply(
        &p,
        "sess-1",
        &[json!({"op": "merge", "ids": [ids[0], "c_sync"], "memory": {"requirement": "x"}})],
    )
    .unwrap_err()
    .to_string();
    assert!(err.contains("c_sync") && err.contains("exempt"), "{err}");
}

#[test]
fn episode_lists_clusters() {
    let e = env();
    let p = e.project();
    let ids = five_attempts(&p);
    let t = p.join("t.jsonl");
    std::fs::write(
        &t,
        format!(
            "{}
",
            json!({"type": "user", "message": {"role": "user", "content": "the retry worker again"}})
        ),
    )
    .unwrap();
    store(&p)
        .update(|s| {
            s.digests.insert(
                "s1".into(),
                Digest {
                    transcript: s_(&t),
                    agent: "claude".into(),
                    ..Digest::default()
                },
            );
        })
        .unwrap();
    let ep = torsyn::digest::episode(&p, None, 1000).unwrap().unwrap();
    assert_eq!(ep.clusters, vec![ids.clone()]);
    assert!(torsyn::digest::render(&ep).contains(&ids.join(", ")));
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

#[test]
fn mcp_lists_eight_tools() {
    let names: Vec<&str> = TOOLS.iter().map(|t| t.name).collect();
    assert_eq!(names.len(), 8);
    assert_eq!(names[7], "torsyn_digest");
    let spec = (TOOLS[7].spec)();
    let desc = spec["description"].as_str().unwrap();
    assert!(desc.chars().count() <= 200, "{}", desc.len());
    let props = &spec["inputSchema"]["properties"];
    for k in ["session", "apply", "done", "project_dir"] {
        assert!(props.get(k).is_some(), "{k}");
    }
}

#[test]
fn digest_tool_returns_the_episode_then_applies_and_finishes() {
    let e = env();
    let p = e.project();
    let t = p.join("t.jsonl");
    std::fs::write(
        &t,
        format!(
            "{}\n",
            json!({"type": "user", "message": {"role": "user", "content": "the sync job runs every five minutes"}})
        ),
    )
    .unwrap();
    store(&p)
        .update(|s| {
            s.digests.insert(
                "s1".into(),
                Digest {
                    transcript: s_(&t),
                    agent: "claude".into(),
                    updated: "2026-01-01T00:00:00Z".into(),
                    ..Digest::default()
                },
            );
        })
        .unwrap();
    let srv = Server::new(Some(p.clone()));
    let args = json!({"project_dir": s(&p)});
    let (text, err) = call(&srv, "torsyn_digest", args.clone());
    assert!(!err && text.contains("every five minutes"), "{text}");
    // returning the episode does not advance the offset
    let (again, _) = call(&srv, "torsyn_digest", args.clone());
    assert!(again.contains("every five minutes"), "{again}");
    assert_eq!(store(&p).load().digests["s1"].offset, 0);
    // a failed apply does not finish either
    let bad = json!({"project_dir": s(&p), "session": "s1", "done": true,
                     "apply": [{"op": "verdict", "id": "nope", "verdict": "helped"}]});
    let (text, err) = call(&srv, "torsyn_digest", bad);
    assert!(err && text.contains("op 0"), "{text}");
    assert_eq!(store(&p).load().digests["s1"].offset, 0);
    let good = json!({"project_dir": s(&p), "session": "s1", "done": true,
                      "apply": [fact("The sync job runs every five minutes")]});
    let (text, err) = call(&srv, "torsyn_digest", good);
    assert!(!err && text.contains("1 created"), "{text}");
    assert_eq!(
        store(&p).load().digests["s1"].offset,
        std::fs::metadata(&t).unwrap().len()
    );
    let (text, err) = call(&srv, "torsyn_digest", args);
    assert!(!err && text.contains("Nothing new to digest"), "{text}");
}

fn s_(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

#[test]
fn record_as_librarian_writes_a_warn_node() {
    use torsyn::record::{record_as, Origin};
    let e = env();
    let p = e.project();
    let proposal = json!({"rules": [{
        "requirement": "Never force-push; use --force-with-lease.",
        "check": force_push_rule()["check"].clone(),
        "cases": force_push_rule()["cases"].clone(),
    }]});
    let origin = Origin::Librarian {
        session: "sess-9".into(),
    };
    let dry = record_as(Some(&p), &proposal, true, origin.clone()).unwrap();
    assert!(
        dry.ok && !p.join(".torsyn/memory").exists(),
        "{}",
        dry.text()
    );
    let out = record_as(Some(&p), &proposal, false, origin).unwrap();
    assert!(out.ok, "{}", out.text());
    let id = &out.saved_ids[0];
    assert_eq!(read_json(&node_path(&p, id))["mode"], "warn");
    assert_eq!(store(&p).load().origin[id], "sess-9");
}

#[test]
fn done_with_the_served_end_keeps_what_came_after() {
    let e = env();
    let p = e.project();
    let t = p.join("t.jsonl");
    let line = |text: &str| {
        format!(
            "{}\n",
            json!({"type": "user", "message": {"role": "user", "content": text}})
        )
    };
    std::fs::write(&t, line("first part about the sync job")).unwrap();
    let served = std::fs::metadata(&t).unwrap().len();
    store(&p)
        .update(|s| {
            s.digests.insert(
                "s1".into(),
                Digest {
                    transcript: s_(&t),
                    agent: "claude".into(),
                    ..Digest::default()
                },
            );
        })
        .unwrap();
    let srv = Server::new(Some(p.clone()));
    let (text, err) = call(&srv, "torsyn_digest", json!({"project_dir": s(&p)}));
    assert!(!err && text.contains(&format!("end {served}")), "{text}");
    // the session goes on while the librarian works
    let mut body = std::fs::read_to_string(&t).unwrap();
    body += &line("second part about the billing page");
    std::fs::write(&t, body).unwrap();
    let (text, err) = call(
        &srv,
        "torsyn_digest",
        json!({"project_dir": s(&p), "session": "s1", "done": true, "end": served}),
    );
    assert!(!err, "{text}");
    assert_eq!(store(&p).load().digests["s1"].offset, served);
    let next = torsyn::digest::episode(&p, Some("s1"), 1000)
        .unwrap()
        .unwrap();
    assert!(next.text.contains("second part"), "{}", next.text);
    assert!(!next.text.contains("first part"), "{}", next.text);
    // an end beyond the transcript is refused
    let (text, err) = call(
        &srv,
        "torsyn_digest",
        json!({"project_dir": s(&p), "session": "s1", "done": true, "end": 10_000_000}),
    );
    assert!(err && text.contains("end"), "{text}");
    assert_eq!(store(&p).load().digests["s1"].offset, served);
}

#[test]
fn bad_done_is_refused_before_apply_writes() {
    let e = env();
    let p = e.project();
    let t = p.join("t.jsonl");
    std::fs::write(
        &t,
        format!(
            "{}\n",
            json!({"type": "user", "message": {"role": "user", "content": "the sync job"}})
        ),
    )
    .unwrap();
    let len = std::fs::metadata(&t).unwrap().len();
    store(&p)
        .update(|s| {
            s.digests.insert(
                "s1".into(),
                Digest {
                    transcript: s_(&t),
                    agent: "claude".into(),
                    ..Digest::default()
                },
            );
        })
        .unwrap();
    let before = files_under(&p.join(".torsyn"));
    let srv = Server::new(Some(p.clone()));
    let ops = json!([fact("The sync job runs every five minutes")]);
    for (session, end, want) in [
        ("s1", json!(len + 1), "end"),
        ("s1", json!("soon"), "end"),
        ("s2", json!(len), "s2"),
    ] {
        let (text, err) = call(
            &srv,
            "torsyn_digest",
            json!({"project_dir": s(&p), "session": session, "done": true, "end": end, "apply": ops}),
        );
        assert!(err && text.contains(want), "{text}");
        assert!(!text.contains("Applied"), "{text}");
        assert_eq!(files_under(&p.join(".torsyn")), before, "{text}");
    }
    let (text, err) = call(
        &srv,
        "torsyn_digest",
        json!({"project_dir": s(&p), "session": "s1", "done": true, "end": len, "apply": ops}),
    );
    assert!(
        !err && text.contains("1 created") && text.contains("digested"),
        "{text}"
    );
    assert_eq!(store(&p).load().digests["s1"].offset, len);
}

#[test]
fn supersede_refuses_enforced_rules_and_personal_lessons() {
    let e = env();
    let p = e.project();
    let saved = torsyn::record::record(
        Some(&p),
        &json!({"rules": [{
        "requirement": "Use pnpm, never npm install.",
        "check": {"tools": ["Bash"],
                  "match": [{"field": "command", "regex": r"\bnpm\s+(i|install)\b"}]},
        "cases": [
            {"tool": "Bash", "command": "npm install dayjs", "expect": "violate"},
            {"tool": "Bash", "command": "npm i", "expect": "violate"},
            {"tool": "Bash", "command": "pnpm add dayjs", "expect": "comply"},
            {"tool": "Bash", "command": "ls", "expect": "comply"},
        ]}]}),
        false,
    )
    .unwrap();
    assert!(saved.ok, "{:?}", saved.lines);
    let enforced = saved.saved_ids[0].clone();
    let mut mine = Library::personal().unwrap();
    mine.add(Rule::new("r_me", "Answer in short sentences"));
    mine.save().unwrap();
    let before = files_under(&p.join(".torsyn"));
    for id in [enforced.as_str(), "r_me"] {
        let err = apply(
            &p,
            "sess-1",
            &[json!({"op": "supersede", "id": id, "memory": {
                "requirement": "npm install is fine for the web folder", "kind": "fact"}})],
        )
        .unwrap_err()
        .to_string();
        let want = if id == "r_me" { "personal" } else { "enforced" };
        assert!(err.contains(want), "{err}");
    }
    assert_eq!(files_under(&p.join(".torsyn")), before);
    let out = run_hook(
        "pre-tool-use",
        &json!({"cwd": s(&p), "tool_name": "Bash", "tool_input": {"command": "npm install left-pad"}}),
    )
    .unwrap();
    assert!(out.to_string().contains("\"deny\""), "{out}");
}

#[test]
fn resolve_closes_a_conflict_and_supersede_closes_its_conflicts() {
    let e = env();
    let p = e.project();
    let mut lib = Library::load(&p).unwrap();
    lib.add(Rule::new("r_a", "Deploy on Fridays"));
    lib.add(Rule::new("r_b", "Never deploy on Fridays"));
    lib.add(Rule::new("r_c", "The API listens on port 8080"));
    lib.add(Rule::new("r_d", "The API listens on port 9090"));
    lib.save().unwrap();
    apply(
        &p,
        "sess-1",
        &[
            json!({"op": "conflict", "ids": ["r_a", "r_b"], "note": "which day?"}),
            json!({"op": "conflict", "ids": ["r_c", "r_d"], "note": "which port?"}),
        ],
    )
    .unwrap();
    let err = apply(
        &p,
        "sess-1",
        &[json!({"op": "resolve", "ids": ["r_a", "r_c"]})],
    )
    .unwrap_err()
    .to_string();
    assert!(err.contains("no open conflict"), "{err}");
    let out = apply(
        &p,
        "sess-1",
        &[json!({"op": "resolve", "ids": ["r_b", "r_a"]})],
    )
    .unwrap();
    assert!(out.contains("1 resolved"), "{out}");
    let st = store(&p).load();
    assert_eq!(st.conflicts.len(), 1);
    assert_eq!(st.conflicts[0].note, "which port?");
    // the user settled it: one side is replaced, so the conflict closes by itself
    apply(
        &p,
        "sess-1",
        &[json!({"op": "supersede", "id": "r_d", "memory": {
            "requirement": "The API listens on port 8080 everywhere", "kind": "fact"}})],
    )
    .unwrap();
    assert!(store(&p).load().conflicts.is_empty());
}

#[test]
fn create_reports_a_possible_duplicate() {
    let e = env();
    let p = e.project();
    let long = |tail: &str| {
        format!(
            "Always run database migrations inside a transaction, verify the rollback script locally, {tail} production tables beforehand, notify the release manager, and archive migration logs afterwards."
        )
    };
    let first = apply(&p, "sess-1", &[fact(&long("snapshot"))]).unwrap();
    assert!(!first.contains("possible duplicate"), "{first}");
    let old = created_id(&p, &long("snapshot"));
    let out = apply(&p, "sess-1", &[fact(&long("backup"))]).unwrap();
    let new = created_id(&p, &long("backup"));
    assert!(out.contains("1 created"), "{out}");
    assert!(
        out.contains(&format!("possible duplicate of {old}: {new}")),
        "{out}"
    );
}
