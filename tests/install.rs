//! Port of tests/test_install.py (`torsyn init` / `torsyn uninstall`).
//!
//! The hook command is now `"<torsyn exe>" hook <event>` (portable: `torsyn hook <event>`) and the MCP
//! server is the executable with args ["mcp"]; v0.5's `-m torsyn hook` entries are still recognized.

#[path = "support/mod.rs"]
mod support;

use serde_json::json;
use support::*;
use torsyn::install::{init, is_ours, settings_path, uninstall_hooks};

const EXE: &str = r"C:\Program Files\torsyn\torsyn.exe";

#[test]
fn init_is_idempotent_and_preserves_user_hooks() {
    let e = env();
    let tmp = e.tmp.clone();
    let path = settings_path(&tmp, false);
    let user_hook =
        json!({"matcher": "Bash", "hooks": [{"type": "command", "command": "echo mine"}]});
    write(
        &path,
        &json!({"hooks": {"PreToolUse": [user_hook]}, "model": "x"}).to_string(),
    );

    init(&tmp, false, None, Some(EXE)).unwrap();
    init(&tmp, false, None, Some(EXE)).unwrap();
    let data = read_json(&path);
    let pre = data["hooks"]["PreToolUse"].as_array().unwrap();
    let ours: Vec<_> = pre
        .iter()
        .flat_map(|e| e["hooks"].as_array().unwrap().iter())
        .filter(|h| is_ours(h["command"].as_str().unwrap()))
        .collect();
    assert!(ours.len() == 1 && pre.contains(&user_hook) && data["model"] == "x");
    let mut events: Vec<_> = data["hooks"].as_object().unwrap().keys().cloned().collect();
    events.sort();
    assert_eq!(
        events,
        [
            "PostToolUse",
            "PreToolUse",
            "SessionStart",
            "Stop",
            "UserPromptSubmit"
        ]
    );
    assert_eq!(ours[0]["command"], format!("\"{EXE}\" hook pre-tool-use"));
    assert!(tmp.join(".torsyn").join("library.json").exists());
    let gi = read(&tmp.join(".torsyn").join(".gitignore"));
    assert!(
        gi.contains("state.sqlite") && gi.contains("state.json") && gi.contains("events.jsonl")
    );

    uninstall_hooks(&tmp).unwrap();
    let data = read_json(&path);
    assert_eq!(data["hooks"], json!({"PreToolUse": [user_hook]}));
}

#[test]
fn shared_uses_portable_command() {
    let e = env();
    init(&e.tmp, true, None, Some(EXE)).unwrap();
    let data = read_json(&settings_path(&e.tmp, true));
    assert_eq!(
        data["hooks"]["SessionStart"][0]["hooks"][0]["command"],
        "torsyn hook session-start"
    );
}

#[test]
fn init_registers_mcp_server_and_uninstall_removes_only_ours() {
    let e = env();
    let tmp = e.tmp.clone();
    let mcp = tmp.join(".mcp.json");
    write(
        &mcp,
        &json!({"mcpServers": {"other": {"command": "x"}}}).to_string(),
    );
    init(&tmp, false, None, Some(EXE)).unwrap();
    init(&tmp, false, None, Some(EXE)).unwrap();
    let servers = read_json(&mcp)["mcpServers"].clone();
    let mut names: Vec<_> = servers.as_object().unwrap().keys().cloned().collect();
    names.sort();
    assert_eq!(names, ["other", "torsyn"]);
    assert_eq!(servers["torsyn"]["args"], json!(["mcp"]));
    assert_eq!(servers["torsyn"]["command"], EXE);
    let settings = read_json(&settings_path(&tmp, false));
    assert_eq!(settings["enabledMcpjsonServers"], json!(["torsyn"]));
    assert_eq!(settings["permissions"]["allow"], json!(["mcp__torsyn"]));

    uninstall_hooks(&tmp).unwrap();
    assert_eq!(
        read_json(&mcp),
        json!({"mcpServers": {"other": {"command": "x"}}})
    );
    let settings = read_json(&settings_path(&tmp, false));
    assert!(
        settings.get("enabledMcpjsonServers").is_none() && settings.get("permissions").is_none()
    );
}

#[test]
fn shared_mcp_uses_portable_command() {
    let e = env();
    init(&e.tmp, true, None, Some(EXE)).unwrap();
    assert_eq!(
        read_json(&e.tmp.join(".mcp.json"))["mcpServers"]["torsyn"]["command"],
        "torsyn"
    );
}

#[test]
fn v05_python_entries_are_recognized_and_replaced() {
    // an install made by v0.5 (python -m torsyn hook ...) is replaced, not doubled
    let e = env();
    let tmp = e.tmp.clone();
    let path = settings_path(&tmp, false);
    let old = json!({"hooks": {"PreToolUse": [{"matcher": "Bash", "hooks": [
        {"type": "command", "command": "\"C:\\Python312\\python.exe\" -m torsyn hook pre-tool-use", "timeout": 10}]}]}});
    write(&path, &old.to_string());
    init(&tmp, false, None, Some(EXE)).unwrap();
    let pre = read_json(&path)["hooks"]["PreToolUse"].clone();
    assert_eq!(pre.as_array().unwrap().len(), 1);
    assert_eq!(
        pre[0]["hooks"][0]["command"],
        format!("\"{EXE}\" hook pre-tool-use")
    );
    for cmd in [
        "torsyn hook session-start",
        "/usr/local/bin/torsyn hook x",
        "\"C:\\a b\\torsyn.exe\" hook y",
    ] {
        assert!(is_ours(cmd), "{cmd}");
    }
    for cmd in [
        "echo torsyn hook",
        "torsyn-other hook x",
        "mytorsyn hook x",
        "torsyn mcp",
    ] {
        assert!(!is_ours(cmd), "{cmd}");
    }
}
