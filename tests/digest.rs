//! Episodes: the condensed session text and the candidate memories for the librarian.

#[path = "support/mod.rs"]
mod support;

use std::path::{Path, PathBuf};

use serde_json::json;
use support::*;
use torsyn::digest::{episode, finish, DIGEST_CHARS};
use torsyn::library::{Library, Link, Rule};
use torsyn::state::{Digest, Store};

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/transcripts")
        .join(name)
}

fn register(project: &Path, session: &str, transcript: &Path, updated: &str) {
    Store::new(&project.join(".torsyn"))
        .update(|s| {
            s.digests.insert(
                session.into(),
                Digest {
                    transcript: transcript.to_string_lossy().into_owned(),
                    agent: "claude".into(),
                    updated: updated.into(),
                    ..Digest::default()
                },
            );
        })
        .unwrap();
}

fn user_line(text: &str) -> String {
    format!(
        "{}\n",
        json!({"type": "user", "message": {"role": "user", "content": text}})
    )
}

fn call_lines(id: &str, cmd: &str, output: &str) -> String {
    format!(
        "{}\n{}\n",
        json!({"type": "assistant", "message": {"role": "assistant", "content": [
            {"type": "tool_use", "id": id, "name": "Bash", "input": {"command": cmd}}]}}),
        json!({"type": "user", "message": {"role": "user", "content": [
            {"type": "tool_result", "tool_use_id": id, "is_error": true, "content": output}]}})
    )
}

#[test]
fn episode_is_within_budget_and_redacted() {
    let e = env();
    let p = e.project();
    let t = p.join("t.jsonl");
    let mut body = user_line("Deploy with the key AKIAIOSFODNN7EXAMPLE please");
    let noisy: String = (0..3000)
        .map(|i| format!("noise line {i} filler\n"))
        .collect();
    for i in 0..5 {
        body += &call_lines(&format!("t{i}"), &format!("cargo build {i}"), &noisy);
    }
    std::fs::write(&t, body).unwrap();
    register(&p, "s1", &t, "2026-01-01T00:00:00Z");
    let ep = episode(&p, None, DIGEST_CHARS).unwrap().unwrap();
    assert_eq!(ep.session, "s1");
    assert!(ep.text.chars().count() <= 12_000);
    assert!(!ep.text.contains("AKIA"));
    assert!(ep.text.contains("[secret line removed]"));
    // a small budget serves the start; the rest stays pending
    let small = episode(&p, Some("s1"), 300).unwrap().unwrap();
    assert!(small.text.chars().count() <= 300);
    assert!(
        small.text.starts_with("User: [secret line removed]"),
        "{}",
        small.text
    );
    assert!(small.end < ep.end);
    // elision of long failed output
    assert!(ep.text.contains("lines elided]"));
}

#[test]
fn secret_in_short_session_is_redacted_in_text() {
    let e = env();
    let p = e.project();
    let t = p.join("t.jsonl");
    std::fs::write(
        &t,
        user_line("note this\nexport AWS_KEY=AKIAIOSFODNN7EXAMPLE\nthanks"),
    )
    .unwrap();
    register(&p, "s1", &t, "2026-01-01T00:00:00Z");
    let ep = episode(&p, None, DIGEST_CHARS).unwrap().unwrap();
    assert!(ep.text.contains("[secret line removed]"), "{}", ep.text);
    assert!(!ep.text.contains("AKIA"));
    assert!(ep.text.contains("note this") && ep.text.contains("thanks"));
}

#[test]
fn episode_is_at_least_10x_smaller() {
    let e = env();
    let p = e.project();
    let t = p.join("t.jsonl");
    let mut body = std::fs::read_to_string(fixture("claude.jsonl")).unwrap();
    let big: String = (0..2000)
        .map(|i| format!("output row {i} of a long log\n"))
        .collect();
    for i in 0..10 {
        body += &call_lines(&format!("pad{i}"), "cargo test --workspace", &big);
    }
    std::fs::write(&t, &body).unwrap();
    register(&p, "s1", &t, "2026-01-01T00:00:00Z");
    let ep = episode(&p, None, DIGEST_CHARS).unwrap().unwrap();
    assert!(
        body.len() >= 10 * ep.text.len(),
        "{} vs {}",
        body.len(),
        ep.text.len()
    );
    assert!(ep.text.contains("Files edited:\n/work/demo/src/sync.rs"));
    assert!(ep.text.contains("Failed commands:\ncargo test sync"));
}

#[test]
fn merged_branch_duplicates_are_listed() {
    let e = env();
    let p = e.project();
    let said = "Always run the sync migration before starting the retry worker";
    let mut lib = Library::load(&p).unwrap();
    for id in ["mem-aaa", "mem-bbb"] {
        lib.add(Rule::new(id, said));
    }
    lib.add(Rule::new("mem-ccc", "Bananas ripen faster beside apples"));
    lib.save().unwrap();
    let t = p.join("t.jsonl");
    std::fs::write(
        &t,
        user_line("start the retry worker after the sync migration"),
    )
    .unwrap();
    register(&p, "s1", &t, "2026-01-01T00:00:00Z");
    let ep = episode(&p, None, DIGEST_CHARS).unwrap().unwrap();
    assert!(
        ep.candidates
            .iter()
            .any(|c| c.starts_with("mem-aaa (rule)") || c.starts_with("mem-bbb (rule)")),
        "{:?}",
        ep.candidates
    );
    assert_eq!(ep.duplicates, vec![("mem-aaa".into(), "mem-bbb".into())]);
    assert!(ep.clusters.is_empty());
}

#[test]
fn memories_about_a_concept_covering_an_edited_file_are_candidates() {
    let e = env();
    let p = e.project();
    let mut lib = Library::load(&p).unwrap();
    let mut concept = Rule::new("con-sync", "The sync subsystem");
    concept.kind = "concept".into();
    concept.triggers = json!({"paths": ["src/**"]});
    lib.add(concept);
    let mut linked = Rule::new("mem-zzz", "Zebras graze on quiet plains");
    linked.links = vec![Link {
        rel: "about".into(),
        to: "con-sync".into(),
    }];
    lib.add(linked);
    lib.save().unwrap();
    let t = p.join("t.jsonl");
    std::fs::copy(fixture("claude.jsonl"), &t).unwrap();
    register(&p, "s1", &t, "2026-01-01T00:00:00Z");
    let ep = episode(&p, None, DIGEST_CHARS).unwrap().unwrap();
    assert!(
        ep.candidates.iter().any(|c| c.starts_with("mem-zzz")),
        "{:?}",
        ep.candidates
    );
}

#[test]
fn candidates_stay_at_15_with_both_kinds_in() {
    let e = env();
    let p = e.project();
    let mut lib = Library::load(&p).unwrap();
    let mut concept = Rule::new("con-sync", "The sync subsystem");
    concept.kind = "concept".into();
    concept.triggers = json!({"paths": ["src/**"]});
    lib.add(concept);
    for i in 0..20 {
        // keyword hits on the episode text
        lib.add(Rule::new(
            format!("kw-{i:02}"),
            format!("Retry the sync job carefully, variant {i}"),
        ));
        // linked to the concept that covers the edited file, no shared words
        let mut linked = Rule::new(
            format!("cl-{i:02}"),
            format!("Zebras graze on quiet plains {i}"),
        );
        linked.links = vec![Link {
            rel: "about".into(),
            to: "con-sync".into(),
        }];
        lib.add(linked);
    }
    lib.save().unwrap();
    let t = p.join("t.jsonl");
    std::fs::copy(fixture("claude.jsonl"), &t).unwrap();
    register(&p, "s1", &t, "2026-01-01T00:00:00Z");
    let ep = episode(&p, None, DIGEST_CHARS).unwrap().unwrap();
    assert_eq!(ep.candidates.len(), 15, "{:?}", ep.candidates);
    assert!(ep.candidates.iter().any(|c| c.starts_with("kw-")));
    assert!(ep.candidates.iter().any(|c| c.starts_with("cl-")));
}

#[test]
fn finish_advances_and_next_episode_is_empty() {
    let e = env();
    let p = e.project();
    let t = p.join("t.jsonl");
    std::fs::copy(fixture("claude.jsonl"), &t).unwrap();
    register(&p, "s1", &t, "2026-01-01T00:00:00Z");
    let ep = episode(&p, None, DIGEST_CHARS).unwrap().unwrap();
    assert_eq!(ep.end, std::fs::metadata(&t).unwrap().len());
    finish(&p, "s1", ep.end).unwrap();
    assert_eq!(
        Store::new(&p.join(".torsyn")).load().digests["s1"].offset,
        ep.end
    );
    assert!(episode(&p, None, DIGEST_CHARS).unwrap().is_none());
    assert!(episode(&p, Some("s1"), DIGEST_CHARS).unwrap().is_none());
    // the transcript grows: the session is pending again
    let mut more = std::fs::read_to_string(&t).unwrap();
    more += &user_line("one more thing about the retry");
    std::fs::write(&t, more).unwrap();
    let again = episode(&p, None, DIGEST_CHARS).unwrap().unwrap();
    assert!(again.text.contains("one more thing") && !again.text.contains("sync job"));
}

fn prose_line(text: &str) -> String {
    format!(
        "{}\n",
        json!({"type": "assistant", "message": {"role": "assistant", "content": [
            {"type": "text", "text": text}]}})
    )
}

fn bash_line(id: &str, cmd: &str) -> String {
    format!(
        "{}\n",
        json!({"type": "assistant", "message": {"role": "assistant", "content": [
            {"type": "tool_use", "id": id, "name": "Bash", "input": {"command": cmd}}]}})
    )
}

#[test]
fn long_episode_keeps_the_users_words_and_continues() {
    let e = env();
    let p = e.project();
    let t = p.join("t.jsonl");
    let mut body =
        user_line("Never use the staging DB for tests; use the local container. Remember that.");
    for i in 0..30 {
        body += &prose_line(&format!(
            "Step {i}: {}",
            "checking the build output carefully before the next call ".repeat(12)
        ));
        body += &bash_line(&format!("b{i}"), &format!("cargo test --package part{i}"));
    }
    std::fs::write(&t, &body).unwrap();
    let len = std::fs::metadata(&t).unwrap().len();
    register(&p, "s1", &t, "2026-01-01T00:00:00Z");
    let ep = episode(&p, None, DIGEST_CHARS).unwrap().unwrap();
    assert!(ep.text.chars().count() <= DIGEST_CHARS);
    assert!(
        ep.text
            .starts_with("User: Never use the staging DB for tests"),
        "{}",
        ep.text
    );
    assert!(ep.end < len, "{} of {len}", ep.end);
    assert!(ep.more);
    assert!(torsyn::digest::render(&ep).contains(torsyn::digest::MORE));
    // what was served is marked; the next episode starts right after it
    finish(&p, "s1", ep.end).unwrap();
    let next = episode(&p, Some("s1"), DIGEST_CHARS).unwrap().unwrap();
    assert!(!next.text.contains("staging DB"), "{}", next.text);
    assert_eq!(next.end, len);
    assert!(!next.more);
    // nothing fell between the two
    for i in 0..30 {
        let call = format!("Bash: cargo test --package part{i}\n");
        let seen =
            format!("{}\n", ep.text).contains(&call) || format!("{}\n", next.text).contains(&call);
        assert!(seen, "call {i} missing");
    }
}

#[test]
fn oldest_pending_session_goes_first() {
    let e = env();
    let p = e.project();
    let a = p.join("a.jsonl");
    let b = p.join("b.jsonl");
    std::fs::write(&a, user_line("newer session")).unwrap();
    std::fs::write(&b, user_line("older session")).unwrap();
    register(&p, "new", &a, "2026-02-01T00:00:00Z");
    register(&p, "old", &b, "2026-01-01T00:00:00Z");
    assert_eq!(episode(&p, None, 1000).unwrap().unwrap().session, "old");
}

#[test]
fn digest_command_finishes_only_with_done() {
    let e = env();
    let p = e.project();
    let t = p.join("t.jsonl");
    std::fs::copy(fixture("claude.jsonl"), &t).unwrap();
    register(&p, "s1", &t, "2026-01-01T00:00:00Z");
    let root = p.to_str().unwrap();
    let (code, out, _) = cli(&["--root", root, "digest"]);
    assert!(code == 0 && out.contains("Please add a retry"), "{out}");
    assert!(out.contains("torsyn digest --session s1 --done"), "{out}");
    // printing does not advance the offset
    let (code, out, _) = cli(&["--root", root, "digest"]);
    assert!(code == 0 && out.contains("Please add a retry"), "{out}");
    let (code, out, _) = cli(&["--root", root, "digest", "--done"]);
    assert!(code == 2 && out.contains("--session"), "{out}");
    let (code, out, _) = cli(&["--root", root, "digest", "--session", "s1", "--done"]);
    assert!(code == 0 && out.contains("digested"), "{out}");
    let (code, out, _) = cli(&["--root", root, "digest"]);
    assert!(code == 0 && out.contains("Nothing new to digest."), "{out}");
}

#[test]
fn secrets_are_redacted_before_cutting() {
    let e = env();
    let p = e.project();
    let t = p.join("t.jsonl");
    let key = "AKIAIOSFODNN7EXAMPLE";
    // each cut (user 800, assistant head 300 / tail 300, call arg 160) would fall inside the key
    let user = format!("{} {key} {}", "u".repeat(794), "v".repeat(50));
    let long = format!("{} {key} {}", "a".repeat(294), "b".repeat(400));
    let tailing = format!("{} {key} {}", "c ".repeat(400), "d".repeat(295));
    let cmd = format!("echo {} {key} {}", "x".repeat(149), "y".repeat(40));
    let mut body = user_line(&user);
    for (i, text) in [long, tailing].iter().enumerate() {
        body += &format!(
            "{}\n",
            json!({"type": "assistant", "message": {"role": "assistant", "content": [
                {"type": "text", "text": text}]}})
        );
        let _ = i;
    }
    body += &call_lines("t1", &cmd, "boom");
    std::fs::write(&t, body).unwrap();
    register(&p, "s1", &t, "2026-01-01T00:00:00Z");
    let ep = episode(&p, None, DIGEST_CHARS).unwrap().unwrap();
    assert!(ep.text.contains("[secret line removed]"));
    for frag in ["AKIA", "IOSFODNN", "EXAMPLE", "FODNN7"] {
        assert!(!ep.text.contains(frag), "{frag} leaked: {}", ep.text);
    }
}

#[test]
fn candidates_are_not_marked_shown() {
    let e = env();
    let p = e.project();
    let mut lib = Library::load(&p).unwrap();
    lib.add(Rule::new(
        "mem-aaa",
        "Always run the sync migration before starting the retry worker",
    ));
    lib.save().unwrap();
    let t = p.join("t.jsonl");
    std::fs::write(
        &t,
        user_line("start the retry worker after the sync migration"),
    )
    .unwrap();
    register(&p, "s1", &t, "2026-01-01T00:00:00Z");
    let store = Store::new(&p.join(".torsyn"));
    let before = store.load();
    let ep = episode(&p, None, DIGEST_CHARS).unwrap().unwrap();
    assert!(
        ep.candidates.iter().any(|c| c.starts_with("mem-aaa")),
        "{:?}",
        ep.candidates
    );
    let after = store.load();
    assert_eq!(after.shown, before.shown);
    assert!(!after.shown.contains_key("mem-aaa"));
}

#[test]
fn digest_command_done_with_end_finishes_there() {
    let e = env();
    let p = e.project();
    let t = p.join("t.jsonl");
    std::fs::write(&t, user_line("first part")).unwrap();
    let served = std::fs::metadata(&t).unwrap().len();
    register(&p, "s1", &t, "2026-01-01T00:00:00Z");
    let root = p.to_str().unwrap();
    let (_, out, _) = cli(&["--root", root, "digest"]);
    assert!(out.contains(&format!("--end {served}")), "{out}");
    let mut body = std::fs::read_to_string(&t).unwrap();
    body += &user_line("second part");
    std::fs::write(&t, body).unwrap();
    let end = served.to_string();
    let (code, out, _) = cli(&[
        "--root",
        root,
        "digest",
        "--session",
        "s1",
        "--done",
        "--end",
        &end,
    ]);
    assert_eq!(code, 0, "{out}");
    let next = episode(&p, Some("s1"), DIGEST_CHARS).unwrap().unwrap();
    assert!(next.text.contains("second part") && !next.text.contains("first part"));
}

#[test]
fn finished_session_is_not_pending_work_until_it_grows_and_counts() {
    let e = env();
    let p = e.project();
    let t = p.join("t.jsonl");
    std::fs::write(&t, user_line("hello")).unwrap();
    register(&p, "s1", &t, "2026-01-01T00:00:00Z");
    let store = Store::new(&p.join(".torsyn"));
    store
        .update(|s| {
            let d = s.digests.get_mut("s1").unwrap();
            (d.tools, d.edits, d.failures) = (40, 2, 1);
        })
        .unwrap();
    let end = std::fs::metadata(&t).unwrap().len();
    finish(&p, "s1", end).unwrap();
    std::fs::write(&t, format!("{}{}", user_line("hello"), user_line("more"))).unwrap();
    let d = store.load().digests["s1"].clone();
    assert_eq!((d.offset, d.tools, d.edits, d.failures), (end, 0, 0, 0));
    // the catch-up gate (8 tools and an edit, or 30 tools) no longer passes
    assert!(!(d.tools >= 30 || (d.tools >= 8 && d.edits + d.failures >= 1)));
}
