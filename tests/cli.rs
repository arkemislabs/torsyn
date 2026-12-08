//! The command line (new in the Rust port; v0.5 relied on argparse): parser behaviour and texts, doctor,
//! and fail-safe local state.

#[path = "support/mod.rs"]
mod support;

use serde_json::json;
use support::*;
use torsyn::library::Library;

#[test]
fn version_help_and_usage_errors_match_argparse() {
    let _e = env();
    assert_eq!(
        cli(&["--version"]),
        (0, "torsyn 1.0.0\n".into(), String::new())
    );
    let (code, out, _) = cli(&["--help"]);
    assert!(
        code == 0
            && out.starts_with("usage: torsyn [-h] [--version] [--root ROOT]")
            && !out.contains("learn")
            && out.contains("digest    ")
    );
    let (code, _, err) = cli(&[]);
    assert!(
        code == 2 && err.ends_with("torsyn: error: the following arguments are required: cmd\n")
    );
    let (code, _, err) = cli(&["bogus"]);
    assert_eq!(code, 2);
    assert!(
        err.contains("argument cmd: invalid choice: 'bogus' (choose from setup, doctor,"),
        "{err}"
    );
    let (code, _, err) = cli(&["remember", "x", "--importance", "abc"]);
    assert!(code == 2 && err.starts_with("usage: torsyn remember [-h]"));
    assert!(err
        .ends_with("torsyn remember: error: argument --importance: invalid float value: 'abc'\n"));
    let (code, _, err) = cli(&["remember", "x", "--k", "fact"]);
    assert!(
        code == 2 && err.contains("ambiguous option: --k could match --kind, --keyword"),
        "{err}"
    );
    let (code, _, err) = cli(&["mode", "r1"]);
    assert!(code == 2 && err.contains("the following arguments are required: mode"));
    let (code, _, err) = cli(&["mode", "r1", "loud"]);
    assert!(
        code == 2
            && err.contains("argument mode: invalid choice: 'loud' (choose from block, warn)")
    );
    let (code, _, err) = cli(&["list", "extra"]);
    assert!(code == 2 && err.ends_with("torsyn: error: unrecognized arguments: extra\n"));
    let (code, _, err) = cli(&["list", "--root"]);
    assert!(code == 2 && err.contains("argument --root: expected one argument"));
    let (code, out, _) = cli(&["hook", "--help"]);
    assert!(
        code == 0 && out.contains("{pre-tool-use,user-prompt-submit,session-start,post-tool-use}")
    );
}

#[test]
fn options_take_prefixes_attached_values_and_root_anywhere() {
    let e = env();
    let project = e.project();
    let root = s(&project);
    let (code, out, _) = cli(&[
        "remember",
        "Staging runs Postgres 14",
        "--root",
        &root,
        "--imp=0.9",
        "--kind",
        "fact",
    ]);
    assert_eq!(code, 0, "{out}");
    assert!(
        out.contains("[FACT]  imp=0.9  Staging runs Postgres 14"),
        "{out}"
    );
    let (code, out, _) = cli(&["--root", &root, "recall", "postgres", "-k1"]);
    assert!(
        code == 0 && out.contains("Staging runs Postgres 14"),
        "{out}"
    );
    let (code, out, _) = cli(&["--root", &root, "list"]);
    assert!(code == 0 && out.lines().count() == 1);
    let id = Library::load(&project).unwrap().rules[0].id.clone();
    let (code, out, _) = cli(&["--root", &root, "show", &id]);
    assert!(code == 0 && out.contains("\"requirement\": \"Staging runs Postgres 14\""));
    let (code, _, err) = cli(&["--root", &root, "disable", "r_nope"]);
    assert!(code == 1 && err.contains("no rule r_nope (torsyn list shows the ids)"));
}

#[test]
fn add_check_test_and_log() {
    let e = env();
    let project = e.project();
    let root = s(&project);
    let rf = s(&e.rule_file());
    let (code, out, _) = cli(&["--root", &root, "add-check", &rf]);
    assert!(
        code == 0 && out.contains("[ENFORCED]  imp=1.0  Never force-push"),
        "{out}"
    );
    let (code, out, _) = cli(&["--root", &root, "test"]);
    assert!(
        code == 0 && out.starts_with("ok   r_") && out.contains("(5 cases)"),
        "{out}"
    );
    let payload =
        json!({"cwd": root, "tool_name": "Bash", "tool_input": {"command": "git push -f"}});
    assert!(run_hook("pre-tool-use", &payload).is_some());
    let (code, out, _) = cli(&["--root", &root, "log"]);
    assert!(
        code == 0
            && out.contains(" deny  r_")
            && out.contains("Bash {\"command\": \"git push -f\"}"),
        "{out}"
    );
}

#[test]
fn broken_state_files_never_break_a_hook() {
    let e = env();
    let project = e.project();
    let root = s(&project);
    let rf = s(&e.rule_file());
    cli(&["--root", &root, "add-check", &rf]);
    write(&project.join(".torsyn").join("state.json"), "{half a fi");
    write(
        &project.join(".torsyn").join("events.jsonl"),
        "{\"ts\": \"x\"\ngarbage\n",
    );
    let payload =
        json!({"cwd": root, "tool_name": "Bash", "tool_input": {"command": "git push --force"}});
    let out = run_hook("pre-tool-use", &payload).unwrap();
    assert_eq!(out["hookSpecificOutput"]["permissionDecision"], "deny");
    let state = read_json(&project.join(".torsyn").join("state.json")); // rewritten whole
    assert_eq!(state["torsyn_state"], 1);
    assert!(read(&project.join(".torsyn").join("events.jsonl"))
        .lines()
        .last()
        .unwrap()
        .contains("\"deny\""));
}

#[test]
fn doctor_runs_the_real_server_and_hooks() {
    let e = env();
    let (_, out, _) = run_bin(&["doctor"], "", Some(&e.tmp));
    assert!(out.starts_with("Torsyn 1.0.0 at "), "{out}");
    assert!(
        out.contains(&format!(
            "[ok] the MCP server starts and offers {} tools",
            torsyn::mcp::TOOLS.len()
        )),
        "{out}"
    );
    assert!(out.contains("[ok] the hooks run"), "{out}");
    assert!(out.contains("Your personal lessons: 0"));
}
