//! Transcript reading. Fixtures: `claude.jsonl` keeps the structure and field names of a Claude Code
//! session file under ~/.claude/projects/ with every string replaced by neutral invented text;
//! `codex.jsonl` follows the Codex rollout format (response_item lines; the machine's own rollouts are
//! compressed, so none was used) with invented content.

#[path = "support/mod.rs"]
mod support;

use std::io::Write;
use std::path::PathBuf;

use support::*;
use torsyn::transcript::{codex_rollout, read_from, Item, MAX_BYTES};

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/transcripts")
        .join(name)
}

#[test]
fn claude_items_parse() {
    let r = read_from(&fixture("claude.jsonl"), 0, MAX_BYTES, "claude").unwrap();
    assert!(!r.reset);
    assert_eq!(
        r.end,
        std::fs::metadata(fixture("claude.jsonl")).unwrap().len()
    );
    assert_eq!(
        r.items,
        vec![
            Item::User("Please add a retry to the sync job.".into()),
            Item::Assistant("I will read the job first.".into()),
            Item::Call {
                tool: "Bash".into(),
                arg: "cargo test sync".into()
            },
            Item::Failed {
                tool: "Bash".into(),
                text: "Exit code 1\nerror: test failed".into()
            },
            Item::Edit {
                path: "/work/demo/src/sync.rs".into()
            },
            Item::Call {
                tool: "Edit".into(),
                arg: "/work/demo/src/sync.rs".into()
            },
            Item::Assistant("The retry is in place and the tests pass.".into()),
        ]
    );
}

#[test]
fn codex_items_parse() {
    let r = read_from(&fixture("codex.jsonl"), 0, MAX_BYTES, "codex").unwrap();
    assert_eq!(
        r.items,
        vec![
            Item::User("Please add a retry to the sync job.".into()),
            Item::Assistant("I will run the tests first.".into()),
            Item::Call {
                tool: "shell".into(),
                arg: "cargo test sync".into()
            },
            Item::Failed {
                tool: "shell".into(),
                text: "error: test failed".into()
            },
            Item::Edit {
                path: "src/sync.rs".into()
            },
            Item::Call {
                tool: "apply_patch".into(),
                arg: "src/sync.rs".into()
            },
        ]
    );
}

#[test]
fn half_written_last_line_is_left_for_later() {
    let e = env();
    let p = e.tmp.join("t.jsonl");
    let first = r#"{"type":"user","message":{"role":"user","content":"one"}}"#;
    let second = r#"{"type":"user","message":{"role":"user","content":"two"}}"#;
    std::fs::write(&p, format!("{first}\n{}", &second[..20])).unwrap();
    let r = read_from(&p, 0, MAX_BYTES, "claude").unwrap();
    assert_eq!(r.items, vec![Item::User("one".into())]);
    assert_eq!(r.end, first.len() as u64 + 1);
    // the agent finishes the line
    let mut f = std::fs::OpenOptions::new().append(true).open(&p).unwrap();
    writeln!(f, "{}", &second[20..]).unwrap();
    let r2 = read_from(&p, r.end, MAX_BYTES, "claude").unwrap();
    assert_eq!(r2.items, vec![Item::User("two".into())]);
    assert!(!r2.reset);
}

#[test]
fn offset_past_end_resets() {
    let e = env();
    let p = e.tmp.join("t.jsonl");
    std::fs::write(
        &p,
        "{\"type\":\"user\",\"message\":{\"role\":\"user\",\"content\":\"fresh\"}}\n",
    )
    .unwrap();
    let r = read_from(&p, 10_000, MAX_BYTES, "claude").unwrap();
    assert!(r.reset);
    assert_eq!(r.items, vec![Item::User("fresh".into())]);
}

#[test]
fn max_bytes_is_respected() {
    let e = env();
    let p = e.tmp.join("big.jsonl");
    let line = format!(
        "{{\"type\":\"user\",\"message\":{{\"role\":\"user\",\"content\":\"{}\"}}}}\n",
        "x".repeat(1000)
    );
    {
        let mut f = std::io::BufWriter::new(std::fs::File::create(&p).unwrap());
        for _ in 0..(50 * 1024 * 1024 / line.len() + 1) {
            f.write_all(line.as_bytes()).unwrap();
        }
    }
    let total = std::fs::metadata(&p).unwrap().len();
    assert!(total >= 50 * 1024 * 1024);
    let (mut off, mut chunks, mut users) = (0u64, 0, 0);
    while off < total {
        let r = read_from(&p, off, MAX_BYTES, "claude").unwrap();
        assert!(r.end > off && r.end - off <= MAX_BYTES);
        users += r.items.len();
        off = r.end;
        chunks += 1;
    }
    assert!(chunks >= 7, "{chunks}");
    assert_eq!(users as u64, total / line.len() as u64);
}

#[test]
fn codex_rollout_finds_newest_by_session_id() {
    let e = env();
    let sessions = e.tmp.join("codex/sessions/2026/01/01");
    std::fs::create_dir_all(&sessions).unwrap();
    std::env::set_var("CODEX_HOME", e.tmp.join("codex"));
    assert!(codex_rollout("abc-123").is_none());
    let a = sessions.join("rollout-2026-01-01T00-00-00-abc-123.jsonl");
    std::fs::write(&a, "{}\n").unwrap();
    std::fs::write(sessions.join("rollout-other.jsonl"), "{}\n").unwrap();
    assert_eq!(codex_rollout("abc-123"), Some(a));
    std::env::remove_var("CODEX_HOME");
}
