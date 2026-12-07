//! Lean context: shrink long command output before the agent reads it.
//!
//! Every byte a command prints enters the agent's context and is paid for again on each later turn.
//! The PostToolUse hook (Claude Code only: Codex cannot rewrite tool output) cuts passing tests, build
//! noise, repeated log lines and unchanged diff context with `torsyn-shrink`, keeps the original in
//! `~/.torsyn/outputs/`, and leaves a one-line marker so the agent can fetch it back with `torsyn_output`.
//! Fail closed: anything unexpected leaves the output exactly as it was.

use std::path::PathBuf;

use serde_json::{Map, Value};
use torsyn_shrink::{marker, shrink, Hint, Store};

use crate::library::home_dir;
use crate::pyjson::{self, get};

pub const OUTPUTS_DIR: &str = "outputs";
/// Stored originals older than this are deleted at session start.
pub const KEEP_DAYS: u64 = 7;
/// And the oldest go once the store is larger than this.
pub const KEEP_BYTES: u64 = 200 * 1024 * 1024;

pub fn outputs_dir() -> PathBuf {
    home_dir().join(OUTPUTS_DIR)
}

/// Delete old originals; quiet if the store was never created.
pub fn prune() {
    let dir = outputs_dir();
    if dir.is_dir() {
        if let Ok(store) = Store::open(&dir) {
            let _ = store.prune(KEEP_DAYS, KEEP_BYTES);
        }
    }
}

/// One stored original, whole or the lines matching `query`.
pub fn fetch(id: &str, query: Option<&str>) -> Option<String> {
    let store = Store::open(&outputs_dir()).ok()?;
    store.get(id.trim(), query.filter(|q| !q.trim().is_empty()))
}

fn shrink_one(store: &Store, text: &str, hint: &Hint) -> Option<String> {
    let s = shrink(text, hint)?;
    let handle = store.put(text).ok()?; // refuses secrets: then the agent keeps the full text
    let mut out = s.text.clone();
    if !out.ends_with('\n') {
        out.push('\n');
    }
    out.push_str(&marker(&handle, &s));
    Some(out)
}

/// The PostToolUse output for one Bash/PowerShell call, or None to leave it untouched.
pub fn post_tool_use(payload: &Value, cfg: &Map<String, Value>) -> Option<Value> {
    if !cfg.get("shrink").map(pyjson::truthy).unwrap_or(true) {
        return None;
    }
    let tool = get(payload, "tool_name")?.as_str()?;
    if !matches!(tool, "Bash" | "PowerShell") {
        return None;
    }
    let resp = get(payload, "tool_response")?.as_object()?;
    if resp.get("isImage").map(pyjson::truthy).unwrap_or(false) {
        return None;
    }
    let command = get(payload, "tool_input")
        .and_then(|ti| get(ti, "command"))
        .and_then(Value::as_str);
    let hint = Hint {
        tool,
        command,
        exhaustive: false,
    };
    let store = Store::open(&outputs_dir()).ok()?;
    let mut updated = resp.clone();
    let mut changed = false;
    for key in ["stdout", "stderr"] {
        let Some(text) = resp.get(key).and_then(Value::as_str) else {
            continue;
        };
        if let Some(s) = shrink_one(&store, text, &hint) {
            updated.insert(key.into(), Value::String(s));
            changed = true;
        }
    }
    if !changed {
        return None;
    }
    Some(pyjson::obj([(
        "hookSpecificOutput",
        pyjson::obj([
            ("hookEventName", Value::String("PostToolUse".into())),
            ("updatedToolOutput", Value::Object(updated)),
        ]),
    )]))
}
