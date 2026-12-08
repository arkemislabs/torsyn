//! Torsyn 1.0's additions around the core: the crew (sizing card, playbooks, persona subagents), the
//! destructive-command guard and freeze in the PreToolUse hook, and output shrinking in PostToolUse.

#[path = "support/mod.rs"]
mod support;

use std::path::Path;

use serde_json::{json, Value};
use support::*;
use torsyn::hooks::{post_tool_use, pre_tool_use, session_start, user_prompt_submit};
use torsyn::mcp::Server;
use torsyn::setup::Setup;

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

fn context(out: Option<Value>) -> String {
    out.unwrap()["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .unwrap()
        .to_string()
}

fn decision(out: &Option<Value>) -> Option<String> {
    out.as_ref()
        .and_then(|o| o["hookSpecificOutput"]["permissionDecision"].as_str())
        .map(str::to_string)
}

fn bash(project: &Path, tool: &str, command: &str) -> Value {
    json!({"tool_name": tool, "tool_input": {"command": command}, "cwd": s(project)})
}

fn config(project: &Path, cfg: Value) {
    write(
        &project.join(".torsyn").join("config.json"),
        &cfg.to_string(),
    );
}

// ---------------------------------------------------------------- crew

#[test]
fn session_start_shows_the_crew_card_unless_turned_off() {
    let e = env();
    let project = e.project();
    let payload = json!({"cwd": s(&project)});
    let text = context(session_start(&payload, Some(&project)).unwrap());
    assert!(text.contains("Torsyn crew") && text.contains("3 High stakes"));
    assert!(text.contains("review") && text.contains("torsyn_playbook"));
    assert!(
        text.len() < 10_000,
        "Claude Code shows only a preview past 10,000 characters"
    );
    config(&project, json!({"crew": false}));
    let text = context(session_start(&payload, Some(&project)).unwrap());
    assert!(!text.contains("Torsyn crew"));
}

#[test]
fn every_prompt_asks_for_a_size_when_the_crew_is_on() {
    let e = env();
    let project = e.project();
    let payload = json!({"prompt": "add a login page", "cwd": s(&project)});
    assert!(
        context(user_prompt_submit(&payload, Some(&project)).unwrap())
            .contains("size this request")
    );
    config(&project, json!({"crew": false}));
    let text = context(user_prompt_submit(&payload, Some(&project)).unwrap());
    assert!(!text.contains("size") && text.contains("torsyn_record"));
}

#[test]
fn playbook_tool_lists_reads_and_rejects() {
    let e = env();
    let project = e.project();
    let srv = Server::new(Some(project.clone()));
    let (menu, err) = call(&srv, "torsyn_playbook", json!({}));
    assert!(!err && menu.contains("Playbooks:") && menu.contains("Personas:"));
    for name in [
        "think", "plan", "build", "review", "qa", "ship", "lean", "ui",
    ] {
        assert!(
            menu.contains(&format!("- {name}:")),
            "{name} missing from the menu"
        );
    }
    let (review, err) = call(&srv, "torsyn_playbook", json!({"name": "Review"}));
    assert!(
        !err && review.contains("torsyn-"),
        "a playbook names its persona agents"
    );
    let (skeptic, err) = call(&srv, "torsyn_playbook", json!({"name": "skeptic"}));
    assert!(!err && skeptic.contains("skeptic"));
    let (msg, err) = call(&srv, "torsyn_playbook", json!({"name": "nope"}));
    assert!(
        err && msg.contains("review"),
        "an unknown name lists the real ones"
    );
}

#[test]
fn a_project_playbook_overrides_the_built_in_one() {
    let e = env();
    let project = e.project();
    let dir = project.join(".torsyn").join("playbooks");
    std::fs::create_dir_all(&dir).unwrap();
    write(
        &dir.join("ship.md"),
        "---\nname: ship\ntitle: Ship here\nwhen: releasing this repo\n---\nRun `make release`, never `npm publish`.\n",
    );
    let srv = Server::new(Some(project.clone()));
    let (text, err) = call(&srv, "torsyn_playbook", json!({"name": "ship"}));
    assert!(!err && text.contains("make release"));
}

#[test]
fn setup_installs_crew_agents_and_leaves_the_users_own_alone() {
    let e = env();
    let home = e.user.clone();
    let agents = home.join(".claude").join("agents");
    std::fs::create_dir_all(&agents).unwrap();
    write(
        &agents.join("torsyn-skeptic.md"),
        "---\nname: torsyn-skeptic\n---\nmine\n",
    );
    write(
        &agents.join("reviewer.md"),
        "---\nname: reviewer\n---\nalso mine\n",
    );
    let s = Setup::with(
        Some(home.clone()),
        Some("/usr/bin/torsyn".into()),
        Box::new(|_| None),
        Box::new(|_| 0),
    );
    let rep = s.claude(false).unwrap();
    assert!(rep.todo.iter().any(|t| t.contains("torsyn-skeptic.md")));
    let sec = read(&agents.join("torsyn-security.md"));
    assert!(sec.starts_with("---\nname: torsyn-security\n") && sec.contains("description: "));
    assert_eq!(
        read(&agents.join("torsyn-skeptic.md")),
        "---\nname: torsyn-skeptic\n---\nmine\n"
    );
    let managed = std::fs::read_dir(&agents)
        .unwrap()
        .filter(|e| {
            let p = e.as_ref().unwrap().path();
            torsyn::crew::is_managed(&p)
        })
        .count();
    assert_eq!(
        managed, 9,
        "ten personas, one name taken by the user's own file"
    );

    let data = read_json(&home.join(".claude").join("settings.json"));
    assert_eq!(
        data["hooks"]["PostToolUse"][0]["matcher"],
        "Bash|PowerShell"
    );

    s.claude(true).unwrap();
    let left: Vec<String> = std::fs::read_dir(&agents)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        left.len(),
        2,
        "remove takes only the files setup wrote: {left:?}"
    );
}

#[test]
fn codex_gets_toml_agents_and_no_output_hook() {
    let e = env();
    let home = e.user.clone();
    std::fs::create_dir_all(home.join(".codex")).unwrap();
    let s = Setup::with(
        Some(home.clone()),
        Some("/usr/bin/torsyn".into()),
        Box::new(|_| None),
        Box::new(|_| 0),
    );
    s.codex(false).unwrap();
    let qa = read(&home.join(".codex").join("agents").join("torsyn-qa.toml"));
    assert!(qa.contains("name = \"torsyn-qa\"") && qa.contains("developer_instructions = "));
    let hooks = read_json(&home.join(".codex").join("hooks.json"));
    assert!(
        hooks["hooks"].get("PostToolUse").is_none(),
        "Codex cannot rewrite tool output"
    );
    assert!(hooks["hooks"].get("PreToolUse").is_some());
    s.codex(true).unwrap();
    assert!(!home
        .join(".codex")
        .join("agents")
        .join("torsyn-qa.toml")
        .exists());
}

// ---------------------------------------------------------------- guard and freeze

#[test]
fn the_guard_denies_the_catastrophic_and_allows_ordinary_work() {
    let e = env();
    let project = e.project();
    let out = pre_tool_use(&bash(&project, "Bash", "rm -rf ~"), Some(&project)).unwrap();
    assert_eq!(decision(&out).as_deref(), Some("deny"));
    assert!(
        out.unwrap()["hookSpecificOutput"]["permissionDecisionReason"]
            .as_str()
            .unwrap()
            .starts_with("Torsyn guard")
    );
    for ok in [
        "ls -la",
        "cargo test",
        "rm -rf target",
        "git commit -m 'rm -rf ~ is bad'",
    ] {
        let out = pre_tool_use(&bash(&project, "Bash", ok), Some(&project)).unwrap();
        assert!(decision(&out).is_none(), "{ok} should run");
    }
    let events = torsyn::memory::Memory::new(Some(&project)).events(10);
    assert!(events
        .iter()
        .any(|e| e.rule_id.starts_with("guard:") && e.decision == "deny"));
}

#[test]
fn powershell_and_codex_commands_are_guarded_too() {
    let e = env();
    let project = e.project();
    let out = pre_tool_use(
        &bash(&project, "PowerShell", "Remove-Item -Recurse -Force ~"),
        Some(&project),
    )
    .unwrap();
    assert_eq!(decision(&out).as_deref(), Some("deny"));
    let out = pre_tool_use(&bash(&project, "exec_command", "rm -rf ~"), Some(&project)).unwrap();
    assert_eq!(decision(&out).as_deref(), Some("deny"));
}

#[test]
fn an_ask_on_claude_is_a_deny_on_codex() {
    let e = env();
    let project = e.project();
    let cmd = "git push --force origin feature";
    let claude = pre_tool_use(&bash(&project, "Bash", cmd), Some(&project)).unwrap();
    assert_eq!(decision(&claude).as_deref(), Some("ask"));
    let codex = pre_tool_use(&bash(&project, "exec_command", cmd), Some(&project)).unwrap();
    assert_eq!(
        decision(&codex).as_deref(),
        Some("deny"),
        "Codex has no ask"
    );
}

#[test]
fn the_guard_can_be_turned_off() {
    let e = env();
    let project = e.project();
    config(&project, json!({"guard": false}));
    let out = pre_tool_use(&bash(&project, "Bash", "rm -rf ~"), Some(&project)).unwrap();
    assert!(decision(&out).is_none());
}

#[test]
fn freeze_blocks_edits_and_writes_outside_the_folder() {
    let e = env();
    let project = e.project();
    let root = s(&project);
    std::fs::create_dir_all(project.join("src")).unwrap();
    let (code, out, _) = cli(&["--root", &root, "freeze", &s(&project.join("src"))]);
    assert_eq!(code, 0, "{out}");
    let edit = |p: &str| json!({"tool_name": "Edit", "tool_input": {"file_path": p, "old_string": "a", "new_string": "b"}, "cwd": root});
    let outside = pre_tool_use(&edit(&s(&project.join("README.md"))), Some(&project)).unwrap();
    assert_eq!(decision(&outside).as_deref(), Some("deny"));
    let inside = pre_tool_use(
        &edit(&s(&project.join("src").join("lib.rs"))),
        Some(&project),
    )
    .unwrap();
    assert!(decision(&inside).is_none());
    let redirect = pre_tool_use(
        &bash(&project, "Bash", "echo hi > notes.txt"),
        Some(&project),
    )
    .unwrap();
    assert_eq!(decision(&redirect).as_deref(), Some("deny"));
    let text = context(session_start(&json!({"cwd": root}), Some(&project)).unwrap());
    assert!(text.contains("frozen to"));
    assert!(read(&project.join(".torsyn").join(".gitignore")).contains("freeze.json"));

    assert_eq!(cli(&["--root", &root, "unfreeze"]).0, 0);
    let after = pre_tool_use(&edit(&s(&project.join("README.md"))), Some(&project)).unwrap();
    assert!(decision(&after).is_none());
}

// ---------------------------------------------------------------- shrink

fn long_test_log() -> String {
    let mut out = String::from(
        "============================= test session starts ==============================\n",
    );
    for i in 0..400 {
        out.push_str(&format!(
            "tests/test_mod_{i}.py::test_case_{i} PASSED{}\n",
            " ".repeat(10)
        ));
    }
    out.push_str("tests/test_auth.py::test_login FAILED\n");
    out.push_str(
        "=================================== FAILURES ===================================\n",
    );
    out.push_str(
        "___________________________________ test_login ___________________________________\n",
    );
    out.push_str("E       AssertionError: expected 200, got 401\n");
    out.push_str(
        "=========================== short test summary info ============================\n",
    );
    out.push_str("FAILED tests/test_auth.py::test_login - AssertionError: expected 200, got 401\n");
    out.push_str(
        "======================== 1 failed, 400 passed in 3.21s =========================\n",
    );
    out
}

fn post(tool: &str, command: &str, stdout: &str) -> Value {
    json!({"tool_name": tool, "tool_input": {"command": command},
           "tool_response": {"stdout": stdout, "stderr": "", "interrupted": false, "isImage": false}})
}

#[test]
fn long_output_is_shrunk_and_the_original_is_one_call_away() {
    let e = env();
    let project = e.project();
    let log = long_test_log();
    let out = post_tool_use(&post("Bash", "pytest", &log), Some(&project))
        .unwrap()
        .unwrap();
    let hso = &out["hookSpecificOutput"];
    assert_eq!(hso["hookEventName"], "PostToolUse");
    let resp = &hso["updatedToolOutput"];
    let short = resp["stdout"].as_str().unwrap();
    assert!(
        short.len() < log.len() / 2,
        "kept {} of {}",
        short.len(),
        log.len()
    );
    assert!(short.contains("test_login") && short.contains("expected 200, got 401"));
    assert_eq!(resp["interrupted"], false);
    assert_eq!(resp["isImage"], false);
    let id = short
        .split("torsyn_output id=")
        .nth(1)
        .unwrap()
        .trim_end_matches(|c: char| c == ']' || c.is_whitespace())
        .to_string();

    let srv = Server::new(Some(project.clone()));
    let (full, err) = call(&srv, "torsyn_output", json!({"id": id}));
    assert!(!err && full == log);
    let (some, err) = call(
        &srv,
        "torsyn_output",
        json!({"id": id, "query": "test_case_7 "}),
    );
    assert!(!err && some.lines().count() < 20 && some.contains(": tests/test_mod_7.py"));
    let (_, err) = call(&srv, "torsyn_output", json!({"id": "out_0000000000000000"}));
    assert!(err);
}

#[test]
fn short_secret_and_other_tool_output_is_left_alone() {
    let e = env();
    let project = e.project();
    assert!(post_tool_use(&post("Bash", "ls", "a\nb\n"), Some(&project))
        .unwrap()
        .is_none());
    assert!(
        post_tool_use(&post("Read", "", &long_test_log()), Some(&project))
            .unwrap()
            .is_none()
    );
    let secret = format!("{}AWS_KEY=AKIAABCDEFGHIJKLMNOP\n", long_test_log());
    assert!(
        post_tool_use(&post("Bash", "pytest", &secret), Some(&project))
            .unwrap()
            .is_none()
    );
    config(&project, json!({"shrink": false}));
    assert!(
        post_tool_use(&post("Bash", "pytest", &long_test_log()), Some(&project))
            .unwrap()
            .is_none()
    );
}

#[test]
fn the_hook_binary_runs_post_tool_use() {
    let e = env();
    let project = e.project();
    let mut payload = post("Bash", "pytest", &long_test_log());
    payload["cwd"] = Value::String(s(&project));
    let out = run_hook("post-tool-use", &payload).unwrap();
    assert!(out["hookSpecificOutput"]["updatedToolOutput"]["stdout"]
        .as_str()
        .unwrap()
        .contains("[torsyn: kept"));
}

#[test]
fn research_playbook_and_researcher_persona_ship() {
    let pb = torsyn::crew::text("research", None).unwrap();
    assert!(pb.contains("attempt") && pb.contains("not possible this way"));
    let names: Vec<_> = torsyn::crew::installable_personas()
        .into_iter()
        .map(|d| d.name)
        .collect();
    assert!(names.contains(&"researcher".to_string()));
    assert!(torsyn::hooks::CREW_REMINDER.contains("research"));
    assert!(torsyn::crew::text("debug", None)
        .unwrap()
        .contains("research"));
}

#[test]
fn librarian_tools_exclude_record() {
    let d = torsyn::crew::load(torsyn::crew::Kind::Persona, None)
        .remove("librarian")
        .unwrap();
    assert_eq!(torsyn::crew::PERSONAS.len(), 10);
    assert!(torsyn::crew::installable_personas().len() >= 10);
    let agent = torsyn::crew::claude_agent(&d);
    let tools = agent.lines().find(|l| l.starts_with("tools:")).unwrap();
    assert!(tools.contains("mcp__torsyn__torsyn_digest") && !tools.contains("torsyn_record"));
    assert!(d.body.len() < 3000, "{}", d.body.len());
    assert!(d.body.contains("done: true") && d.body.contains("second `apply`"));
}

#[test]
fn librarian_model_from_config() {
    let e = env();
    let home = e.user.clone();
    write(
        &std::path::PathBuf::from(std::env::var("TORSYN_HOME").unwrap()).join("config.json"),
        r#"{"librarian_model": "haiku"}"#,
    );
    let s = Setup::with(
        Some(home.clone()),
        Some("/usr/bin/torsyn".into()),
        Box::new(|_| None),
        Box::new(|_| 0),
    );
    std::fs::create_dir_all(home.join(".claude")).unwrap();
    std::fs::create_dir_all(home.join(".codex")).unwrap();
    s.claude(false).unwrap();
    s.codex(false).unwrap();
    let md = read(
        &home
            .join(".claude")
            .join("agents")
            .join("torsyn-librarian.md"),
    );
    assert!(md.contains(
        "
model: haiku
"
    ));
    assert!(!read(&home.join(".claude").join("agents").join("torsyn-qa.md")).contains("model:"));
    let toml = read(
        &home
            .join(".codex")
            .join("agents")
            .join("torsyn-librarian.toml"),
    );
    assert!(toml.contains("model = \"haiku\""), "{toml}");
}
