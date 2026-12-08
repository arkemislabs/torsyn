//! Port of tests/test_setup.py: `torsyn setup` is global, idempotent, reversible. Every test runs in a
//! throwaway home folder.

#[path = "support/mod.rs"]
mod support;

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use serde_json::{json, Value};
use support::*;
use torsyn::hooks::{pre_tool_use, tool_calls};
use torsyn::install::{init, is_ours, user_level_on};
use torsyn::library::{find_project, Library};
use torsyn::setup::{
    remove_block_text, upsert_block, Setup, INSTRUCTIONS_MD, MD_END, MD_START, TOML_START,
};

const EXE: &str = "/usr/bin/torsyn";

type Calls = Rc<RefCell<Vec<Vec<String>>>>;

fn make_with(home: &Path, have: &[&str], code: i32) -> (Setup, Calls) {
    let calls: Calls = Rc::new(RefCell::new(Vec::new()));
    let have: Vec<String> = have.iter().map(|s| s.to_string()).collect();
    let rec = calls.clone();
    let s = Setup::with(
        Some(home.to_path_buf()),
        Some(EXE.into()),
        Box::new(move |n: &str| {
            if have.iter().any(|h| h == n) {
                Some(format!("/bin/{n}"))
            } else {
                None
            }
        }),
        Box::new(move |argv: &[String]| {
            rec.borrow_mut().push(argv.to_vec());
            code
        }),
    );
    (s, calls)
}

fn make(home: &Path) -> Setup {
    make_with(home, &[], 0).0
}

fn hooks_of(path: &Path) -> Value {
    read_json(path)["hooks"].clone()
}

fn files(dir: &Path, out: &mut BTreeMap<PathBuf, String>) {
    for e in std::fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        if p.is_dir() {
            files(&p, out);
        } else {
            out.insert(p.clone(), read(&p));
        }
    }
}

fn snapshot(dir: &Path) -> BTreeMap<PathBuf, String> {
    let mut m = BTreeMap::new();
    files(dir, &mut m);
    m
}

#[test]
fn nothing_installed_touches_nothing() {
    let e = env();
    let reports = make(&e.tmp).all(false, None);
    assert!(!reports.iter().any(|r| r.found));
    assert_eq!(std::fs::read_dir(&e.tmp).unwrap().count(), 0);
}

#[test]
fn claude_code_gets_hooks_permission_and_user_mcp() {
    let e = env();
    let tmp = &e.tmp;
    let settings = tmp.join(".claude").join("settings.json");
    write(
        &settings,
        &json!({"theme": "dark", "permissions": {"allow": ["Bash(ls)"]},
                "hooks": {"PreToolUse": [{"matcher": "Bash", "hooks": [
                    {"type": "command", "command": "my-own-hook"}]}]}})
        .to_string(),
    );
    let (s, calls) = make_with(tmp, &["claude"], 0);
    let rep = s.claude(false).unwrap();
    let data = read_json(&settings);
    assert!(
        data["theme"] == "dark"
            && data["permissions"]["allow"] == json!(["Bash(ls)", "mcp__torsyn"])
    );
    let pre = &data["hooks"]["PreToolUse"];
    assert_eq!(pre[0]["hooks"][0]["command"], "my-own-hook"); // the user's hook is kept
    assert!(is_ours(pre[1]["hooks"][0]["command"].as_str().unwrap()));
    assert_eq!(
        pre[1]["hooks"][0]["command"],
        format!("\"{EXE}\" hook pre-tool-use")
    );
    assert_eq!(
        pre[1]["matcher"],
        "Bash|PowerShell|Edit|Write|MultiEdit|NotebookEdit"
    );
    assert_eq!(
        data["hooks"]["PostToolUse"][0]["matcher"],
        "Bash|PowerShell"
    );
    assert!(
        data["hooks"].get("SessionStart").is_some()
            && data["hooks"].get("UserPromptSubmit").is_some()
    );
    let last = calls.borrow().last().unwrap().clone();
    assert_eq!(
        last,
        [
            "/bin/claude",
            "mcp",
            "add",
            "-s",
            "user",
            "torsyn",
            "--",
            EXE,
            "mcp"
        ]
    );
    assert!(rep.found && !rep.todo.iter().any(|t| t.contains("failed")));
    assert!(user_level_on(Some(tmp)));
}

#[test]
fn setup_twice_changes_nothing_and_remove_restores() {
    let e = env();
    let tmp = &e.tmp;
    write(
        &tmp.join(".claude").join("settings.json"),
        &json!({"theme": "dark"}).to_string(),
    );
    write(
        &tmp.join(".codex").join("config.toml"),
        "model = \"gpt-5\"\n",
    );
    write(&tmp.join(".codex").join("AGENTS.md"), "# My notes\n");
    std::fs::create_dir_all(tmp.join(".gemini")).unwrap();
    let s = make(tmp);
    s.all(false, None);
    let snap = snapshot(tmp);
    s.all(false, None);
    assert_eq!(snapshot(tmp), snap);
    s.all(true, None);
    assert_eq!(
        read_json(&tmp.join(".claude").join("settings.json")),
        json!({"theme": "dark", "permissions": {"allow": []}})
    );
    assert_eq!(
        read(&tmp.join(".codex").join("config.toml")).trim(),
        "model = \"gpt-5\""
    );
    assert_eq!(read(&tmp.join(".codex").join("AGENTS.md")), "# My notes\n");
    assert!(!tmp.join(".gemini").join("GEMINI.md").exists());
    assert!(!read_json(&tmp.join(".gemini").join("settings.json"))
        .to_string()
        .contains("torsyn"));
    assert!(!user_level_on(Some(tmp)));
}

#[test]
fn claude_without_cli_writes_user_mcp_config() {
    let e = env();
    let tmp = &e.tmp;
    std::fs::create_dir_all(tmp.join(".claude")).unwrap();
    write(
        &tmp.join(".claude.json"),
        &json!({"numStartups": 3}).to_string(),
    );
    make(tmp).claude(false).unwrap();
    let cfg = read_json(&tmp.join(".claude.json"));
    assert!(cfg["numStartups"] == 3 && cfg["mcpServers"]["torsyn"]["args"] == json!(["mcp"]));
    assert_eq!(cfg["mcpServers"]["torsyn"]["command"], EXE);
}

#[test]
fn codex_gets_hooks_mcp_and_instructions() {
    let e = env();
    let tmp = &e.tmp;
    std::fs::create_dir_all(tmp.join(".codex")).unwrap();
    let rep = make(tmp).codex(false).unwrap();
    let hooks = hooks_of(&tmp.join(".codex").join("hooks.json"));
    assert_eq!(
        hooks["PreToolUse"][0]["matcher"],
        "Bash|apply_patch|Edit|Write"
    );
    let toml = read(&tmp.join(".codex").join("config.toml"));
    assert!(toml.contains(TOML_START) && toml.contains("[mcp_servers.torsyn]"));
    assert!(toml.contains(&format!("command = '{EXE}'")) && toml.contains("args = [\"mcp\"]"));
    assert!(read(&tmp.join(".codex").join("AGENTS.md")).contains(MD_START));
    assert!(rep.todo.iter().any(|t| t.contains("/hooks")));
}

#[test]
fn codex_leaves_a_hand_written_server_alone() {
    let e = env();
    let tmp = &e.tmp;
    write(
        &tmp.join(".codex").join("config.toml"),
        "[mcp_servers.torsyn]\ncommand = 'x'\n",
    );
    let rep = make(tmp).codex(false).unwrap();
    assert_eq!(
        read(&tmp.join(".codex").join("config.toml"))
            .matches("[mcp_servers.torsyn]")
            .count(),
        1
    );
    assert!(rep.todo.iter().any(|t| t.contains("already has")));
}

#[test]
fn unparseable_config_is_never_rewritten() {
    let e = env();
    let tmp = &e.tmp;
    let bad = "{ // my comment\n \"mcpServers\": {} }";
    write(&tmp.join(".cursor").join("mcp.json"), bad);
    let rep = make(tmp).cursor(false).unwrap();
    assert_eq!(
        std::fs::read_to_string(tmp.join(".cursor").join("mcp.json")).unwrap(),
        bad
    );
    assert!(rep.todo.iter().any(|t| t.contains("left alone")));
}

#[test]
fn opencode_and_jsonc() {
    let e = env();
    let oc = e.tmp.join(".config").join("opencode");
    std::fs::create_dir_all(&oc).unwrap();
    make(&e.tmp).opencode(false).unwrap();
    let cfg = read_json(&oc.join("opencode.json"));
    assert_eq!(
        cfg["mcp"]["torsyn"],
        json!({"type": "local", "command": [EXE, "mcp"], "enabled": true})
    );
    assert!(read(&oc.join("AGENTS.md")).contains(MD_START));
    std::fs::remove_file(oc.join("opencode.json")).unwrap();
    write(&oc.join("opencode.jsonc"), "// comments\n{}");
    let rep = make(&e.tmp).opencode(false).unwrap();
    assert!(
        rep.found
            && rep.todo.iter().any(|t| t.contains("by hand"))
            && !oc.join("opencode.json").exists()
    );
}

#[test]
fn instruction_block_is_replaced_not_duplicated() {
    let e = env();
    let f = e.tmp.join("AGENTS.md");
    write(&f, "intro\n");
    upsert_block(&f, INSTRUCTIONS_MD).unwrap();
    upsert_block(&f, &INSTRUCTIONS_MD.replace("Torsyn:", "Torsyn (v2):")).unwrap();
    let text = read(&f);
    assert!(
        text.matches(MD_START).count() == 1
            && text.contains("Torsyn (v2):")
            && text.starts_with("intro")
    );
    assert_eq!(remove_block_text(&text, MD_START, MD_END), "intro\n");
}

#[test]
fn project_init_does_not_double_the_user_hooks() {
    let e = env();
    let home = e.tmp.join("home");
    std::fs::create_dir_all(home.join(".claude")).unwrap();
    make(&home).claude(false).unwrap();
    let repo = e.tmp.join("repo");
    std::fs::create_dir(&repo).unwrap();
    let notes = init(&repo, false, Some(&home), Some(EXE)).unwrap();
    assert!(notes.iter().any(|n| n.contains("already on")));
    assert!(!repo.join(".claude").join("settings.local.json").exists());
}

// ---------------------------------------------------------------- Codex tool calls

const PATCH: &str = "*** Begin Patch
*** Add File: src/new.py
+print(\"hi\")
*** Update File: src/old.py
@@
-x = 1
+x = 2
*** End Patch";

#[test]
fn apply_patch_becomes_writes_and_edits() {
    let calls = tool_calls("apply_patch", &json!({"command": PATCH}));
    assert_eq!(
        calls,
        vec![
            (
                "Write".to_string(),
                json!({"file_path": "src/new.py", "content": "print(\"hi\")"})
            ),
            (
                "Edit".to_string(),
                json!({"file_path": "src/old.py", "old_string": "x = 1", "new_string": "x = 2"})
            ),
        ]
    );
    assert_eq!(
        tool_calls("shell", &json!({"command": ["git", "push", "-f"]})),
        vec![("Bash".to_string(), json!({"command": "git push -f"}))]
    );
}

#[test]
fn codex_patch_that_breaks_a_rule_is_blocked() {
    let e = env();
    let tmp = e.project();
    let mut lib = Library::load(&tmp).unwrap();
    let mut r = rule("r1", "No print() in src; use the logger.");
    r.status = "active".into();
    r.check = Some(json!({"tools": ["Write", "Edit"], "paths": ["src/**"],
                          "match": [{"field": "content", "regex": r"\bprint\("}]}));
    lib.add(r);
    lib.save().unwrap();
    let out = pre_tool_use(
        &json!({"tool_name": "apply_patch", "tool_input": {"command": PATCH}}),
        Some(&tmp),
    )
    .unwrap()
    .unwrap();
    let hso = &out["hookSpecificOutput"];
    assert_eq!(hso["permissionDecision"], "deny");
    assert!(hso["permissionDecisionReason"]
        .as_str()
        .unwrap()
        .contains("r1"));
}

#[test]
fn home_folder_is_never_a_project_even_with_git() {
    let e = env();
    let user_home = e.user.clone();
    std::fs::create_dir_all(user_home.join(".git")).unwrap();
    let sub = user_home.join("notes");
    std::fs::create_dir_all(&sub).unwrap();
    assert!(find_project(Some(&sub)).is_none());
}

#[test]
fn setup_writes_stop_hook_for_claude_and_codex() {
    let e = env();
    let tmp = &e.tmp;
    std::fs::create_dir_all(tmp.join(".codex")).unwrap();
    let (s, _) = make_with(tmp, &["claude"], 0);
    s.claude(false).unwrap();
    s.codex(false).unwrap();
    let claude = read_json(&tmp.join(".claude").join("settings.json"));
    let codex = hooks_of(&tmp.join(".codex").join("hooks.json"));
    for stop in [&claude["hooks"]["Stop"], &codex["Stop"]] {
        assert_eq!(
            stop[0]["hooks"][0]["command"],
            format!("\"{EXE}\" hook stop")
        );
        assert!(stop[0].get("matcher").is_none());
    }
}

#[test]
fn doctor_reports_the_stop_hook() {
    let e = env();
    let tmp = &e.tmp;
    let exe = env!("CARGO_BIN_EXE_torsyn").to_string();
    let (s, _) = make_with(tmp, &["claude"], 0);
    s.claude(false).unwrap();
    let (_, lines) =
        torsyn::setup::doctor(Some(tmp), Some(tmp.clone()), Some(exe.clone())).unwrap();
    assert!(
        lines
            .iter()
            .any(|l| l.starts_with("[ok] Claude Code: on for every project, Stop hook on")),
        "{lines:?}"
    );
    let path = tmp.join(".claude").join("settings.json");
    let mut data = read_json(&path);
    data["hooks"].as_object_mut().unwrap().remove("Stop");
    std::fs::write(&path, data.to_string()).unwrap();
    let (ok, lines) = torsyn::setup::doctor(Some(tmp), Some(tmp.clone()), Some(exe)).unwrap();
    assert!(!ok);
    assert!(
        lines
            .iter()
            .any(|l| l.contains("Claude Code: Stop hook missing")),
        "{lines:?}"
    );
}

#[test]
fn doctor_reports_the_codex_stop_hook() {
    let e = env();
    let tmp = &e.tmp;
    std::fs::create_dir_all(tmp.join(".codex")).unwrap();
    make(tmp).codex(false).unwrap();
    let exe = env!("CARGO_BIN_EXE_torsyn").to_string();
    let (_, lines) =
        torsyn::setup::doctor(Some(tmp), Some(tmp.clone()), Some(exe.clone())).unwrap();
    assert!(
        lines
            .iter()
            .any(|l| l.starts_with("[ok] Codex: on, Stop hook on")),
        "{lines:?}"
    );
    let path = tmp.join(".codex").join("hooks.json");
    let mut data = read_json(&path);
    data["hooks"].as_object_mut().unwrap().remove("Stop");
    std::fs::write(&path, data.to_string()).unwrap();
    let (ok, lines) = torsyn::setup::doctor(Some(tmp), Some(tmp.clone()), Some(exe)).unwrap();
    assert!(!ok);
    assert!(
        lines.iter().any(|l| l.contains("Codex: Stop hook missing")),
        "{lines:?}"
    );
}
