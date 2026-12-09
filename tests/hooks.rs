//! Port of tests/test_hooks.py. End-to-end: the real binary, real stdin/stdout, as Claude Code calls it.

#[path = "support/mod.rs"]
mod support;

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use serde_json::{json, Value};
use support::*;
use torsyn::library::Library;
use torsyn::memory::Memory;

fn raw_hook(event: &str, stdin: &str, root: &Path, extra_env: &[(&str, &str)]) -> (i32, String) {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_torsyn"));
    cmd.args(["hook", event])
        .env("CLAUDE_PROJECT_DIR", root)
        .env_remove("TORSYN_DISABLE")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (k, v) in extra_env {
        cmd.env(k, v);
    }
    let mut child = cmd.spawn().unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(stdin.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
    )
}

fn hook_env(event: &str, payload: Value, root: &Path, extra_env: &[(&str, &str)]) -> Option<Value> {
    let mut p = json!({"cwd": s(root)});
    for (k, v) in payload.as_object().unwrap() {
        p[k] = v.clone();
    }
    let (code, out) = raw_hook(event, &p.to_string(), root, extra_env);
    assert_eq!(code, 0);
    if out.trim().is_empty() {
        None
    } else {
        Some(serde_json::from_str(&out).unwrap())
    }
}

fn hook(event: &str, payload: Value, root: &Path) -> Option<Value> {
    hook_env(event, payload, root, &[])
}

fn ctx(out: Option<Value>) -> String {
    out.unwrap()["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .unwrap()
        .to_string()
}

#[test]
fn init_add_check_and_block() {
    let e = env();
    let project = e.project();
    let root = s(&project);
    let rf = s(&e.rule_file());
    assert_eq!(cli(&["--root", &root, "init"]).0, 0);
    assert_eq!(cli(&["--root", &root, "add-check", &rf]).0, 0);

    let out = hook(
        "pre-tool-use",
        json!({"tool_name": "Bash", "tool_input": {"command": "git push --force origin main"}}),
        &project,
    )
    .unwrap();
    let hso = &out["hookSpecificOutput"];
    assert_eq!(hso["permissionDecision"], "deny");
    assert!(hso["permissionDecisionReason"]
        .as_str()
        .unwrap()
        .contains("force-with-lease"));

    let ok = json!({"tool_name": "Bash", "tool_input": {"command": "git push --force-with-lease origin feature"}});
    assert!(hook("pre-tool-use", ok, &project).is_none());
    assert!(hook(
        "pre-tool-use",
        json!({"tool_name": "Read", "tool_input": {"file_path": "x"}}),
        &project
    )
    .is_none());

    // the lesson's block and the guard's own verdict are both logged
    let events = Memory::new(Some(&project)).events(20);
    let lessons: Vec<_> = events
        .iter()
        .filter(|e| !e.rule_id.starts_with("guard:"))
        .collect();
    assert!(lessons.len() == 1 && lessons[0].decision == "deny");
}

#[test]
fn warn_mode_does_not_block() {
    let e = env();
    let project = e.project();
    let root = s(&project);
    let rf = s(&e.rule_file());
    cli(&["--root", &root, "add-check", &rf]);
    let rid = Library::load(&project).unwrap().rules[0].id.clone();
    cli(&["--root", &root, "mode", &rid, "warn"]);
    guard_off(&project); // a force push also trips the guard; this test is about the lesson alone
    let out = hook(
        "pre-tool-use",
        json!({"tool_name": "Bash", "tool_input": {"command": "git push -f"}}),
        &project,
    );
    let out = out.unwrap();
    let hso = out["hookSpecificOutput"].as_object().unwrap();
    assert!(!hso.contains_key("permissionDecision"));
    assert!(hso["additionalContext"]
        .as_str()
        .unwrap()
        .contains("Torsyn warning"));
}

#[test]
fn fail_open_on_corrupt_library() {
    let e = env();
    let project = e.project();
    write(&project.join(".torsyn").join("library.json"), "{not json");
    let out = hook(
        "pre-tool-use",
        json!({"tool_name": "Bash", "tool_input": {"command": "ls src"}}),
        &project,
    );
    assert!(out.is_none());
    assert!(project.join(".torsyn").join("errors.log").exists());
    // the guard does not need the lessons: a broken library never lets this through
    let out = hook(
        "pre-tool-use",
        json!({"tool_name": "Bash", "tool_input": {"command": "rm -rf /"}}),
        &project,
    )
    .unwrap();
    assert_eq!(out["hookSpecificOutput"]["permissionDecision"], "deny");
}

fn guard_off(project: &std::path::Path) {
    write(
        &project.join(".torsyn").join("config.json"),
        r#"{"guard": false}"#,
    );
}

#[test]
fn fail_open_on_garbage_stdin() {
    let e = env();
    let project = e.project();
    let (code, out) = raw_hook("pre-tool-use", "garbage", &project, &[]);
    assert!(code == 0 && out.is_empty());
}

#[test]
fn works_in_any_folder_with_personal_lessons() {
    // Installed once for the user, the hooks work in folders that never ran `torsyn init`.
    let e = env();
    let mut lib = Library::personal().unwrap();
    let mut r = rule("p1", "Never force-push; use --force-with-lease.");
    r.status = "active".into();
    r.scope = "personal".into();
    r.check = Some(
        json!({"tools": ["Bash"], "match": [{"field": "command", "regex": r"git push.*(--force\b|-f\b)"}],
                          "unless": [{"field": "command", "regex": "--force-with-lease"}]}),
    );
    lib.add(r);
    lib.save().unwrap();
    let folder = e.tmp.join("anywhere");
    std::fs::create_dir(&folder).unwrap();
    let start = ctx(hook("session-start", json!({"cwd": s(&folder)}), &folder));
    assert!(start.contains("1 personal") && start.contains("p1 (enforced, personal)"));
    assert!(start.contains(&torsyn::pypath::as_posix(&folder)));
    let out = hook(
        "pre-tool-use",
        json!({"cwd": s(&folder), "tool_name": "Bash", "tool_input": {"command": "git push --force"}}),
        &folder,
    )
    .unwrap();
    assert_eq!(out["hookSpecificOutput"]["permissionDecision"], "deny");
    assert!(!folder.join(".torsyn").exists());
}

#[test]
fn prompt_hook_reminds_and_never_guesses() {
    let e = env();
    let project = e.project();
    let mut lib = Library::load(&project).unwrap();
    let mut r = rule(
        "r_pnpm",
        "This repo uses pnpm for packages, never npm or yarn",
    );
    r.kind = "fact".into();
    r.keywords = vec!["install".into(), "add dependency".into()];
    lib.add(r);
    lib.save().unwrap();
    // no keyword matching: the same one-line reminder whatever the message says; the agent judges
    for prompt in [
        "install the date packages",
        "don't put secrets in config files",
        "add a login page",
    ] {
        let c = ctx(hook(
            "user-prompt-submit",
            json!({"prompt": prompt}),
            &project,
        ));
        assert!(c.contains("torsyn_record") && !c.contains("pnpm") && c.chars().count() < 250);
    }
    write(
        &project.join(".torsyn").join("config.json"),
        r#"{"remind": false}"#,
    );
    assert!(hook(
        "user-prompt-submit",
        json!({"prompt": "never commit .env files"}),
        &project
    )
    .is_none());
}

#[test]
fn session_start_shows_every_lesson_with_ids() {
    let e = env();
    let project = e.project();
    let mut lib = Library::load(&project).unwrap();
    let mut r1 = rule("r1", "Run tests with pytest -q before saying done");
    r1.importance = torsyn::pyjson::float_value(0.9);
    let mut r2 = rule("r2", "Staging runs Postgres 14");
    r2.kind = "fact".into();
    lib.add(r1);
    lib.add(r2);
    lib.save().unwrap();
    let text = ctx(hook("session-start", json!({}), &project));
    assert!(
        text.contains("Torsyn is on")
            && text.contains("- r1 (lesson) Run tests")
            && text.contains("- r2 (fact)")
    );
    assert!(text.contains("torsyn_record") && text.contains("trust the repo"));
}

#[test]
fn session_start_on_empty_library_still_teaches_recording() {
    let e = env();
    let project = e.project();
    let text = ctx(hook("session-start", json!({}), &project));
    assert!(text.contains("0 project lessons") && text.contains("torsyn_record"));
}

#[test]
fn session_start_points_to_search_when_index_is_full() {
    let e = env();
    let project = e.project();
    let mut lib = Library::load(&project).unwrap();
    for i in 0..30 {
        lib.add(rule(
            &format!("r{i}"),
            &format!("Lesson {i}: {}", "word ".repeat(30)),
        ));
    }
    lib.save().unwrap();
    write(
        &project.join(".torsyn").join("config.json"),
        r#"{"index_chars": 1000}"#,
    );
    let text = ctx(hook("session-start", json!({}), &project));
    assert!(text.contains("more lessons are not listed") && text.contains("torsyn_search"));
}

#[test]
fn disable_env_prevents_recursion() {
    let e = env();
    let project = e.project();
    let rf = s(&e.rule_file());
    cli(&["--root", &s(&project), "add-check", &rf]);
    let payload = json!({"tool_name": "Bash", "tool_input": {"command": "git push --force"}});
    assert!(hook("pre-tool-use", payload.clone(), &project).is_some()); // blocks normally
    assert!(hook_env(
        "pre-tool-use",
        payload,
        &project,
        &[("TORSYN_DISABLE", "1")]
    )
    .is_none());
    let prompt = json!({"prompt": "never do that"});
    assert!(hook_env(
        "user-prompt-submit",
        prompt,
        &project,
        &[("TORSYN_DISABLE", "1")]
    )
    .is_none());
}

#[test]
fn just_in_time_lesson_once_per_session() {
    let e = env();
    let project = e.project();
    let root = s(&project);
    let (code, _, _) = cli(&[
        "--root",
        &root,
        "remember",
        "Never edit an applied migration; add a new one",
        "--path",
        "migrations/**",
        "--keyword",
        "alembic",
    ]);
    assert_eq!(code, 0);
    let file = s(&project.join("migrations").join("0042_x.py"));
    let call = |sid: &str| {
        json!({"session_id": sid, "tool_name": "Edit",
               "tool_input": {"file_path": file, "old_string": "a", "new_string": "b"}})
    };
    let out = hook("pre-tool-use", call("s1"), &project).unwrap();
    let c = out["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .unwrap();
    assert!(c.contains("Never edit an applied migration") && c.contains("trust the repo"));
    assert!(out["hookSpecificOutput"]
        .get("permissionDecision")
        .is_none()); // a lesson informs, never blocks
    assert!(hook("pre-tool-use", call("s1"), &project).is_none()); // already shown this session
                                                                   // a new session lists it at start AND reminds once right before the matching edit
    let start = ctx(hook("session-start", json!({"session_id": "s2"}), &project));
    assert!(start.contains("Never edit an applied migration"));
    assert!(hook("pre-tool-use", call("s2"), &project).is_some());
    assert!(hook("pre-tool-use", call("s2"), &project).is_none());
}

#[test]
fn just_in_time_hit_marks_seen_used_and_shown() {
    let e = env();
    let project = e.project();
    let mut lib = Library::load(&project).unwrap();
    let mut l = rule("l1", "Webhook handlers must be idempotent");
    l.triggers = json!({"paths": ["src/pay/**"]});
    lib.add(l);
    lib.save().unwrap();
    let store = torsyn::state::Store::new(&project.join(".torsyn"));
    // a call that shows nothing leaves state.json alone
    assert!(hook(
        "pre-tool-use",
        json!({"session_id": "s1", "tool_name": "Bash", "tool_input": {"command": "ls"}}),
        &project
    )
    .is_none());
    assert!(!store.state_path().exists());
    let file = s(&project.join("src").join("pay").join("a.rs"));
    let c = ctx(hook("pre-tool-use", edit_call("s1", &file), &project));
    assert!(c.contains("idempotent"), "{c}");
    let st = store.load();
    assert!(st.seen["s1"].contains_key("l1"));
    assert_eq!(st.usage["l1"].1, 1);
    assert_eq!(st.shown["l1"].len(), 1);
}

#[test]
fn session_start_prunes_state_of_ids_no_longer_live() {
    let e = env();
    let project = e.project();
    let mut lib = Library::load(&project).unwrap();
    lib.add(rule("keep", "Run the tests before saying done"));
    lib.add(rule("gone", "Use the old deploy script"));
    lib.retire("gone", "", None).unwrap();
    lib.save().unwrap();
    let store = torsyn::state::Store::new(&project.join(".torsyn"));
    let recent = torsyn::library::now_iso();
    store
        .update(|st| {
            // "elsewhere" is on another branch, touched recently; "ancient" left long ago
            for (id, ts) in [
                ("keep", recent.as_str()),
                ("gone", recent.as_str()),
                ("elsewhere", recent.as_str()),
                ("ancient", "2020-01-01T00:00:00Z"),
            ] {
                st.usage.insert(id.into(), (ts.into(), 3));
                st.shown.insert(id.into(), vec![ts.into()]);
                st.verified.insert(id.into(), ts.into());
                st.origin.insert(id.into(), "old".into());
                st.useful.insert(id.into(), (2.0, 1.0));
            }
            st.conflicts.push(torsyn::state::Conflict {
                ids: vec!["keep".into(), "ancient".into()],
                note: "long gone".into(),
                at: String::new(),
            });
            st.conflicts.push(torsyn::state::Conflict {
                ids: vec!["keep".into(), "elsewhere".into()],
                note: "on another branch".into(),
                at: String::new(),
            });
            st.seen.entry("other".into()).or_default().extend([
                ("keep".to_string(), recent.clone()),
                ("gone".to_string(), recent.clone()),
                ("elsewhere".to_string(), recent.clone()),
            ]);
        })
        .unwrap();
    hook("session-start", json!({"session_id": "s1"}), &project);
    let st = store.load();
    for m in [
        st.usage.keys().collect::<Vec<_>>(),
        st.shown.keys().collect(),
        st.verified.keys().collect(),
        st.origin.keys().collect(),
        st.useful.keys().collect(),
        st.seen["other"].keys().collect(),
    ] {
        assert_eq!(m, ["elsewhere", "keep"]);
    }
    let notes: Vec<&str> = st.conflicts.iter().map(|c| c.note.as_str()).collect();
    assert_eq!(notes, ["on another branch"]);
}

#[test]
fn switching_to_a_branch_without_a_memory_keeps_its_state_and_conflict() {
    let e = env();
    let p = e.project();
    let mut lib = Library::load(&p).unwrap();
    lib.add(rule("r_a", "Deploy on Fridays"));
    lib.add(rule("r_b", "Never deploy on Fridays"));
    lib.save().unwrap();
    let store = torsyn::state::Store::new(&p.join(".torsyn"));
    let now = torsyn::library::now_iso();
    store
        .update(|st| {
            st.usage.insert("r_b".into(), (now.clone(), 4));
            st.verified.insert("r_b".into(), now.clone());
            st.useful.insert("r_b".into(), (5.0, 1.0));
            st.origin.insert("r_b".into(), "sess".into());
            st.conflicts.push(torsyn::state::Conflict {
                ids: vec!["r_a".into(), "r_b".into()],
                note: "which day?".into(),
                at: String::new(),
            })
        })
        .unwrap();
    // an older branch has no r_b: the checked-out library does not hold it
    let file = Library::load(&p).unwrap().path;
    let body = std::fs::read(&file).unwrap();
    let mut older = Library::load(&p).unwrap();
    older.rules.retain(|r| r.id != "r_b");
    older.save().unwrap();
    let text = ctx(hook("session-start", json!({"session_id": "s1"}), &p));
    assert!(!text.contains("which day?"), "{text}");
    let st = store.load();
    assert_eq!(st.usage["r_b"].1, 4);
    assert!(st.verified.contains_key("r_b") && st.origin.contains_key("r_b"));
    assert_eq!(st.useful["r_b"], (5.0, 1.0));
    assert_eq!(st.conflicts.len(), 1);
    // back on the branch with r_b: nothing was lost
    std::fs::write(&file, body).unwrap();
    let text = ctx(hook("session-start", json!({"session_id": "s2"}), &p));
    assert!(text.contains("which day?"), "{text}");
    assert_eq!(store.load().usage["r_b"].1, 4);
}

// ---------------------------------------------------------------- Stop and catch-up

/// A Claude transcript with `calls` Bash calls and `edits` Edit calls.
fn transcript_with(path: &Path, calls: usize, edits: usize) {
    let mut body = String::new();
    for i in 0..calls {
        body.push_str(&format!(
            "{}\n",
            json!({"type": "assistant", "message": {"role": "assistant", "content": [
                {"type": "tool_use", "id": format!("b{i}"), "name": "Bash", "input": {"command": "ls"}}]}})
        ));
    }
    for i in 0..edits {
        body.push_str(&format!(
            "{}\n",
            json!({"type": "assistant", "message": {"role": "assistant", "content": [
                {"type": "tool_use", "id": format!("e{i}"), "name": "Edit", "input": {"file_path": "src/a.rs"}}]}})
        ));
    }
    std::fs::write(path, body).unwrap();
}

fn stop_with(project: &Path, calls: usize, edits: usize, extra: Value) -> Option<Value> {
    let t = project.join("t.jsonl");
    transcript_with(&t, calls, edits);
    let mut p = json!({"session_id": "s1", "transcript_path": s(&t), "stop_hook_active": false});
    for (k, v) in extra.as_object().unwrap() {
        p[k] = v.clone();
    }
    hook("stop", p, project)
}

#[test]
fn stop_quiet_for_small_turn() {
    let e = env();
    let p = e.project();
    assert!(stop_with(&p, 2, 1, json!({})).is_none());
}

#[test]
fn stop_asks_after_real_work() {
    let e = env();
    let p = e.project();
    let out = stop_with(&p, 8, 1, json!({})).unwrap();
    assert_eq!(out["decision"], "block");
    let reason = out["reason"].as_str().unwrap();
    assert!(reason.contains("torsyn-librarian") && reason.contains("session s1"));
    // the digest entry exists, its offset has not moved, and the ask is recorded with fresh counters
    let d = torsyn::state::Store::new(&p.join(".torsyn")).load().digests["s1"].clone();
    let len = std::fs::metadata(p.join("t.jsonl")).unwrap().len();
    assert_eq!(
        (d.offset, d.asked, d.tools, d.edits, d.agent.as_str()),
        (0, len, 0, 0, "claude")
    );
}

#[test]
fn stop_asks_once_until_new_real_work() {
    let e = env();
    let p = e.project();
    let t = p.join("t.jsonl");
    let stop = || {
        hook(
            "stop",
            json!({"session_id": "s1", "transcript_path": s(&t), "stop_hook_active": false}),
            &p,
        )
    };
    let append = |calls: usize, edits: usize| {
        let extra = p.join("extra.jsonl");
        transcript_with(&extra, calls, edits);
        let mut body = std::fs::read_to_string(&t).unwrap_or_default();
        body += &std::fs::read_to_string(&extra).unwrap();
        std::fs::write(&t, body).unwrap();
    };
    append(8, 1);
    assert!(stop().is_some());
    // the librarian is still running (or never ran): the next turn ends quietly
    assert!(stop().is_none());
    // a question with one call is not new real work
    append(1, 0);
    assert!(stop().is_none());
    // new real work since the ask: ask again
    append(8, 1);
    assert!(stop().is_some());
    assert!(stop().is_none());
    // an ask nobody finished is offered at the next session's start
    let other = p.join("other.jsonl");
    std::fs::write(&other, "{}\n").unwrap();
    let text = ctx(hook(
        "session-start",
        json!({"session_id": "s2", "transcript_path": s(&other)}),
        &p,
    ));
    assert!(
        text.contains("start torsyn-librarian for session s1"),
        "{text}"
    );
}

#[test]
fn stop_asks_after_30_calls() {
    let e = env();
    let p = e.project();
    assert!(stop_with(&p, 29, 0, json!({})).is_none());
    assert!(stop_with(&p, 30, 0, json!({})).is_some());
}

#[test]
fn stop_never_loops() {
    let e = env();
    let p = e.project();
    assert!(stop_with(&p, 40, 3, json!({"stop_hook_active": true})).is_none());
}

#[test]
fn stop_respects_config_off() {
    let e = env();
    let p = e.project();
    std::fs::write(
        p.join(".torsyn").join("config.json"),
        r#"{"librarian": false}"#,
    )
    .unwrap();
    assert!(stop_with(&p, 40, 3, json!({})).is_none());
}

#[test]
fn session_start_lists_pending_sessions_max_3() {
    let e = env();
    let p = e.project();
    let mut lib = Library::load(&p).unwrap();
    lib.add(rule("a", "The API listens on port 8080"));
    lib.add(rule("b", "The API listens on port 9090"));
    lib.save().unwrap();
    let store = torsyn::state::Store::new(&p.join(".torsyn"));
    for i in 0..5 {
        let t = p.join(format!("t{i}.jsonl"));
        std::fs::write(&t, "{}\n").unwrap();
        store
            .update(|st| {
                st.digests.insert(
                    format!("old{i}"),
                    torsyn::state::Digest {
                        transcript: s(&t),
                        agent: "claude".into(),
                        tools: 12,
                        edits: 2,
                        updated: format!("2026-01-0{}T00:00:00Z", i + 1),
                        ..Default::default()
                    },
                );
            })
            .unwrap();
    }
    store
        .update(|st| {
            st.conflicts.push(torsyn::state::Conflict {
                ids: vec!["a".into(), "b".into()],
                note: "ports differ".into(),
                at: String::new(),
            })
        })
        .unwrap();
    let cur = p.join("cur.jsonl");
    std::fs::write(&cur, "{}\n").unwrap();
    let text = ctx(hook(
        "session-start",
        json!({"session_id": "now", "transcript_path": s(&cur)}),
        &p,
    ));
    let n = text
        .matches("start torsyn-librarian for session old")
        .count();
    assert_eq!(n, 3, "{text}");
    assert!(text.contains("session old0") && !text.contains("session old3"));
    assert!(text.contains("ports differ"));
    // the current session got its own entry, offset untouched
    let d = store.load().digests["now"].clone();
    assert_eq!(d.offset, 0);
    assert!(!text.contains("session now"));
}

// ---------------------------------------------------------------- area map and just-in-time attempts

fn concept(id: &str, text: &str, glob: &str) -> torsyn::library::Rule {
    let mut c = rule(id, text);
    c.kind = "concept".into();
    c.triggers = json!({"paths": [glob]});
    c
}

fn attempt(id: &str, text: &str, outcome: &str, why: &str, about: &str) -> torsyn::library::Rule {
    let mut a = rule(id, text);
    a.kind = "attempt".into();
    a.outcome = Some(outcome.into());
    a.rationale = why.into();
    a.links = vec![torsyn::library::Link {
        rel: "about".into(),
        to: about.into(),
    }];
    a
}

#[test]
fn session_start_header_counts_lessons_not_attempts_or_concepts() {
    let e = env();
    let project = e.project();
    let mut lib = Library::load(&project).unwrap();
    lib.add(rule("r1", "Run tests with pytest -q before saying done"));
    lib.add(concept("c1", "Payments", "src/pay/**"));
    lib.add(attempt(
        "a1",
        "Tried retries",
        "failed",
        "double charge",
        "c1",
    ));
    lib.add(attempt("a2", "Tried locks", "worked", "one writer", "c1"));
    lib.save().unwrap();
    let text = ctx(hook("session-start", json!({}), &project));
    assert!(text.contains("Torsyn is on: 1 project lessons,"), "{text}");
}

#[test]
fn map_used_only_on_overflow() {
    let e = env();
    let project = e.project();
    let mut lib = Library::load(&project).unwrap();
    let mut r1 = rule("r1", "Run tests with pytest -q before saying done");
    r1.importance = torsyn::pyjson::float_value(0.9);
    let mut r2 = rule("r2", "Staging runs Postgres 14");
    r2.kind = "fact".into();
    let mut r3 = rule("r3", "Webhook handlers must be idempotent");
    r3.triggers = json!({"paths": ["src/pay/**"]});
    lib.add(r1);
    lib.add(r2);
    lib.add(r3);
    lib.save().unwrap();
    // today's flat index, byte for byte
    let index = format!(
        "Follow these; judge for yourself which apply to the task. {}\n\
         This project's rules:\n\
         - r1 (lesson) Run tests with pytest -q before saying done\n\
         - r3 (lesson) Webhook handlers must be idempotent\n\
         This project's facts and decisions:\n\
         - r2 (fact) Staging runs Postgres 14\n\
         Recently:\n\
         - saved in the last two weeks: r1, r2, r3\n\
         When the user corrects you",
        torsyn::hooks::PRECEDENCE
    );
    let text = ctx(hook("session-start", json!({}), &project));
    assert!(text.contains(&index), "{text}");
    // concepts and attempts never enter the flat index
    let mut lib = Library::load(&project).unwrap();
    lib.add(concept("c_pay", "payments: Stripe webhooks", "src/pay/**"));
    lib.add(attempt(
        "a1",
        "Retry webhooks with a fixed delay",
        "failed",
        "duplicates kept coming",
        "c_pay",
    ));
    lib.save().unwrap();
    let text = ctx(hook("session-start", json!({}), &project));
    assert!(text.contains(&index), "{text}");
    assert!(!text.contains("c_pay") && !text.contains("a1"), "{text}");
    // the flat index no longer fits: the area map replaces it
    let mut lib = Library::load(&project).unwrap();
    for i in 0..30 {
        lib.add(rule(
            &format!("x{i}"),
            &format!("Lesson {i}: {}", "word ".repeat(30)),
        ));
    }
    lib.save().unwrap();
    write(
        &project.join(".torsyn").join("config.json"),
        r#"{"index_chars": 1000}"#,
    );
    let text = ctx(hook("session-start", json!({}), &project));
    assert!(
        text.contains(
            "payments (src/pay/**): 1 lesson, 1 failed attempt, 0 decisions — torsyn_show c_pay"
        ),
        "{text}"
    );
    assert!(text.contains("more lessons are not listed"), "{text}");
}

#[test]
fn map_fits_budget_at_10k_items() {
    use torsyn::library::{ACTIVE, PERSONAL};
    let mut rules = Vec::new();
    for c in 0..40 {
        rules.push(concept(
            &format!("c{c:02}"),
            &format!("area{c}: part {c} of the code"),
            &format!("src/a{c}/**"),
        ));
    }
    for i in 0..10_000 {
        let c = i % 50; // ten in fifty point at no concept
        let mut r = if i % 7 == 0 {
            attempt(
                &format!("t{i:05}"),
                &format!("tried thing {i}"),
                "failed",
                "it broke",
                &format!("c{c:02}"),
            )
        } else {
            let mut r = rule(
                &format!("n{i:05}"),
                &format!("lesson number {i} about part {c}"),
            );
            r.triggers = json!({"paths": [format!("src/a{c}/f{i}.rs")]});
            r
        };
        if i % 3 == 0 && r.kind != "attempt" {
            r.kind = "decision".into();
        }
        rules.push(r);
    }
    let mut enf = rule("enf", "Never force-push");
    enf.status = ACTIVE.into();
    enf.check = Some(json!({"tools": ["Bash"], "match": [{"field": "command", "regex": "x"}]}));
    let mut me = rule("me", "Answer in short sentences");
    me.scope = PERSONAL.into();
    rules.extend([enf, me]);
    let view = Library {
        path: std::path::PathBuf::new(),
        version: 0,
        rules,
        readonly: true,
    };
    let st = torsyn::state::State::default();
    let (lines, omitted) = torsyn::areamap::render(&view, &st, 4000);
    let used: usize = lines.iter().map(|l| l.chars().count() + 1).sum();
    assert!(used <= 4000, "{used}");
    assert!(omitted > 0);
    let text = lines.join("\n");
    assert!(text.contains("- enf (enforced) Never force-push"), "{text}");
    assert!(text.contains("- me (lesson, personal) Answer"), "{text}");
    assert!(text.contains("— torsyn_show c"), "{text}");
    // enforced and personal lines come before any area
    let first_area = lines
        .iter()
        .position(|l| l.contains("torsyn_show"))
        .unwrap();
    let personal = lines.iter().position(|l| l.starts_with("- me ")).unwrap();
    assert!(personal < first_area);
    // nothing over budget, even a tiny one
    for budget in [0, 10, 100, 500] {
        let (lines, _) = torsyn::areamap::render(&view, &st, budget);
        assert!(lines.iter().map(|l| l.chars().count() + 1).sum::<usize>() <= budget);
    }
}

fn edit_call(sid: &str, file: &str) -> Value {
    json!({"session_id": sid, "tool_name": "Edit",
           "tool_input": {"file_path": file, "old_string": "a", "new_string": "b"}})
}

#[test]
fn editing_file_in_concept_shows_failed_attempts_once() {
    let e = env();
    let project = e.project();
    let mut lib = Library::load(&project).unwrap();
    lib.add(concept("c_pay", "payments: Stripe webhooks", "src/pay/**"));
    lib.add(attempt(
        "a1",
        "Retry webhooks with a fixed delay",
        "failed",
        "duplicates kept coming",
        "c_pay",
    ));
    lib.add(attempt(
        "a2",
        "Dedupe by event id in memory",
        "partial",
        "lost on restart",
        "c_pay",
    ));
    lib.save().unwrap();
    // room for both attempts and the concept line
    write(
        &project.join(".torsyn").join("config.json"),
        r#"{"tool_inject_k": 3}"#,
    );
    let file = s(&project.join("src").join("pay").join("hook.rs"));
    let c = ctx(hook("pre-tool-use", edit_call("s1", &file), &project));
    assert!(
        c.contains(
            "payments (src/pay/**): 0 lessons, 2 failed attempts, 0 decisions — torsyn_show c_pay"
        ),
        "{c}"
    );
    assert!(
        c.contains(
            "tried Retry webhooks with a fixed delay: failed because duplicates kept coming"
        ),
        "{c}"
    );
    assert!(
        c.contains("tried Dedupe by event id in memory: partial because lost on restart"),
        "{c}"
    );
    assert!(c.contains(torsyn::hooks::PRECEDENCE));
    // once per session per concept
    assert!(hook("pre-tool-use", edit_call("s1", &file), &project).is_none());
    // a file outside the area shows nothing; a new session shows it again
    let other = s(&project.join("src").join("ui").join("a.rs"));
    assert!(hook("pre-tool-use", edit_call("s2", &other), &project).is_none());
    assert!(hook("pre-tool-use", edit_call("s2", &file), &project).is_some());
}

#[test]
fn worked_attempts_never_injected() {
    let e = env();
    let project = e.project();
    let mut lib = Library::load(&project).unwrap();
    lib.add(concept("c_pay", "payments: Stripe webhooks", "src/pay/**"));
    let mut ok = attempt(
        "a_ok",
        "Use idempotency keys on every webhook",
        "worked",
        "no duplicates since",
        "c_pay",
    );
    ok.triggers = json!({"paths": ["src/pay/**"]});
    lib.add(ok);
    lib.save().unwrap();
    let file = s(&project.join("src").join("pay").join("hook.rs"));
    let c = ctx(hook("pre-tool-use", edit_call("s1", &file), &project));
    assert!(
        !c.contains("idempotency keys") && !c.contains("a_ok"),
        "{c}"
    );
    assert!(c.contains("0 failed attempts"), "{c}");
}

/// The injected items of one context: lesson lines, attempt lines and concept lines.
fn injected(c: &str) -> Vec<&str> {
    c.lines()
        .filter(|l| l.starts_with("- ") || l.starts_with("Torsyn: this file is in a known area"))
        .collect()
}

#[test]
fn tool_inject_k_bounds_everything_one_call_injects() {
    let e = env();
    let project = e.project();
    let mut lib = Library::load(&project).unwrap();
    lib.add(concept("c_pay", "payments: Stripe webhooks", "src/pay/**"));
    lib.add(concept("c_src", "source: all the code", "src/**"));
    for i in 0..4 {
        let about = if i % 2 == 0 { "c_pay" } else { "c_src" };
        lib.add(attempt(
            &format!("a{i}"),
            &format!("Approach number {i}"),
            "failed",
            "it broke",
            about,
        ));
    }
    for (i, text) in [
        "Webhook handlers must be idempotent",
        "Store amounts in cents, never as floats",
    ]
    .iter()
    .enumerate()
    {
        let mut l = rule(&format!("l{i}"), text);
        l.triggers = json!({"paths": ["src/pay/**"]});
        lib.add(l);
    }
    lib.save().unwrap();
    write(
        &project.join(".torsyn").join("config.json"),
        r#"{"tool_inject_k": 3}"#,
    );
    let file = s(&project.join("src").join("pay").join("hook.rs"));
    // lessons first, then failed attempts; no room left for concept lines
    let c = ctx(hook("pre-tool-use", edit_call("s1", &file), &project));
    let items = injected(&c);
    assert_eq!(items.len(), 3, "{c}");
    assert!(
        items[..2]
            .iter()
            .all(|l| l.contains("(path matches src/pay/**)")),
        "{c}"
    );
    assert!(items[2].starts_with("- tried Approach number"), "{c}");
    // what the cap held back comes on later calls, never more than k at once
    let c = ctx(hook("pre-tool-use", edit_call("s1", &file), &project));
    let items = injected(&c);
    assert_eq!(items.len(), 3, "{c}");
    assert!(items.iter().all(|l| l.starts_with("- tried")), "{c}");
    let c = ctx(hook("pre-tool-use", edit_call("s1", &file), &project));
    let items = injected(&c);
    assert_eq!(items.len(), 2, "{c}");
    assert!(items
        .iter()
        .all(|l| l.starts_with("Torsyn: this file is in a known area")));
    assert!(hook("pre-tool-use", edit_call("s1", &file), &project).is_none());
}

#[test]
fn session_start_shows_at_most_3_conflicts_within_index_chars() {
    let e = env();
    let p = e.project();
    let mut lib = Library::load(&p).unwrap();
    for i in 0..6 {
        lib.add(rule(&format!("k{i}"), &format!("Setting number {i} is on")));
    }
    lib.save().unwrap();
    let store = torsyn::state::Store::new(&p.join(".torsyn"));
    store
        .update(|st| {
            for i in 0..5 {
                st.conflicts.push(torsyn::state::Conflict {
                    ids: vec![format!("k{i}"), format!("k{}", i + 1)],
                    note: format!("note number {i}."),
                    at: String::new(),
                });
            }
        })
        .unwrap();
    let text = ctx(hook("session-start", json!({"session_id": "s1"}), &p));
    assert_eq!(text.matches("open conflict").count(), 3, "{text}");
    for i in [4, 3, 2] {
        assert!(text.contains(&format!("note number {i}.")), "{text}");
    }
    // the conflicts share the index budget with the lessons
    write(
        &p.join(".torsyn").join("config.json"),
        r#"{"index_chars": 450}"#,
    );
    let text = ctx(hook("session-start", json!({"session_id": "s2"}), &p));
    let index: Vec<&str> = text
        .lines()
        .skip(2)
        .take_while(|l| !l.starts_with("When the user corrects you"))
        .collect();
    let used: usize = index.iter().map(|l| l.chars().count() + 1).sum();
    assert!(used <= 450, "{used}: {text}");
    assert!(text.matches("open conflict").count() < 3, "{text}");
}

#[test]
fn retiring_a_member_closes_its_conflict() {
    let e = env();
    let p = e.project();
    let mut lib = Library::load(&p).unwrap();
    lib.add(rule("r_a", "Deploy on Fridays"));
    lib.add(rule("r_b", "Never deploy on Fridays"));
    lib.save().unwrap();
    let store = torsyn::state::Store::new(&p.join(".torsyn"));
    store
        .update(|st| {
            st.conflicts.push(torsyn::state::Conflict {
                ids: vec!["r_a".into(), "r_b".into()],
                note: "which day?".into(),
                at: String::new(),
            })
        })
        .unwrap();
    assert!(ctx(hook("session-start", json!({"session_id": "s1"}), &p)).contains("which day?"));
    let out =
        torsyn::record::retire(Some(&p), &json!("r_a"), "user: never on Fridays", "").unwrap();
    assert!(out.ok, "{:?}", out.lines);
    assert!(!ctx(hook("session-start", json!({"session_id": "s2"}), &p)).contains("which day?"));
    assert!(store.load().conflicts.is_empty());
}
