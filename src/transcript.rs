//! Incremental reading of Claude Code and Codex session transcripts (JSON lines). Only complete lines
//! are consumed, so a line the agent is still writing is picked up on the next read.

use std::fs::File;
use std::io::{Read as _, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::error::Result;

/// The default most bytes one read takes.
pub const MAX_BYTES: u64 = 8 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq)]
pub enum Item {
    User(String),
    Assistant(String),
    Call { tool: String, arg: String },
    Failed { tool: String, text: String },
    Edit { path: String },
}

#[derive(Debug, Clone, Default)]
pub struct Read {
    pub items: Vec<Item>,
    /// per item: the byte offset just past the line it came from
    pub ends: Vec<u64>,
    /// byte offset just past the last complete line read
    pub end: u64,
    /// the file was shorter than the offset, so reading started over from 0
    pub reset: bool,
}

/// Read at most `max_bytes` from `offset`, up to the last complete line. `agent` is "claude" or "codex".
pub fn read_from(path: &Path, offset: u64, max_bytes: u64, agent: &str) -> Result<Read> {
    let mut f = File::open(path)?;
    let len = f.metadata()?.len();
    let reset = len < offset;
    let start = if reset { 0 } else { offset };
    let max = max_bytes.max(1);
    f.seek(SeekFrom::Start(start))?;
    let mut buf = Vec::new();
    f.take(max).read_to_end(&mut buf)?;
    let limit_hit = buf.len() as u64 >= max && start + (buf.len() as u64) < len;
    let used = match buf.iter().rposition(|&b| b == b'\n') {
        Some(i) => i + 1,
        // one line longer than the limit would block the reader forever: skip it
        None if limit_hit => buf.len(),
        None => 0,
    };
    let mut items = Vec::new();
    let mut ends = Vec::new();
    let mut calls: Vec<(String, String)> = Vec::new();
    let mut pos = 0usize;
    for raw in buf[..used].split_inclusive(|&b| b == b'\n') {
        pos += raw.len();
        let line = String::from_utf8_lossy(raw);
        let Ok(v) = serde_json::from_str::<Value>(line.trim_end()) else {
            continue;
        };
        if agent == "codex" {
            codex_line(&v, &mut items, &mut calls);
        } else {
            claude_line(&v, &mut items, &mut calls);
        }
        ends.resize(items.len(), start + pos as u64);
    }
    Ok(Read {
        items,
        ends,
        end: start + used as u64,
        reset,
    })
}

/// The newest rollout file under `$CODEX_HOME/sessions` (default `~/.codex/sessions`) whose name
/// contains `session_id`.
pub fn codex_rollout(session_id: &str) -> Option<PathBuf> {
    if session_id.is_empty() {
        return None;
    }
    let home = match std::env::var_os("CODEX_HOME") {
        Some(h) if !h.is_empty() => PathBuf::from(h),
        _ => PathBuf::from(std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"))?)
            .join(".codex"),
    };
    let mut best: Option<(std::time::SystemTime, PathBuf)> = None;
    let mut stack = vec![home.join("sessions")];
    while let Some(dir) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else if p
                .file_name()
                .is_some_and(|n| n.to_string_lossy().contains(session_id))
            {
                let m = e
                    .metadata()
                    .and_then(|m| m.modified())
                    .unwrap_or(std::time::UNIX_EPOCH);
                if best.as_ref().is_none_or(|(t, _)| m > *t) {
                    best = Some((m, p));
                }
            }
        }
    }
    best.map(|(_, p)| p)
}

const EDIT_TOOLS: [&str; 4] = ["Edit", "Write", "MultiEdit", "NotebookEdit"];

fn s(v: &Value) -> &str {
    v.as_str().unwrap_or("")
}

fn tool_of(calls: &[(String, String)], id: &str) -> String {
    calls
        .iter()
        .find(|(i, _)| i == id)
        .map_or("tool", |(_, n)| n.as_str())
        .to_string()
}

fn claude_line(v: &Value, items: &mut Vec<Item>, calls: &mut Vec<(String, String)>) {
    let kind = s(&v["type"]);
    if (kind != "user" && kind != "assistant") || v["isMeta"].as_bool() == Some(true) {
        return;
    }
    let blocks: Vec<Value> = match &v["message"]["content"] {
        Value::String(t) => vec![serde_json::json!({"type": "text", "text": t})],
        Value::Array(a) => a.clone(),
        _ => return,
    };
    for b in &blocks {
        match s(&b["type"]) {
            "text" => {
                let t = s(&b["text"]).trim();
                if t.is_empty() {
                    continue;
                }
                items.push(if kind == "user" {
                    Item::User(t.to_string())
                } else {
                    Item::Assistant(t.to_string())
                });
            }
            "tool_use" => {
                let name = s(&b["name"]).to_string();
                let input = &b["input"];
                calls.push((s(&b["id"]).to_string(), name.clone()));
                if EDIT_TOOLS.contains(&name.as_str()) {
                    if let Some(p) = ["file_path", "notebook_path", "path"]
                        .iter()
                        .find_map(|k| input[*k].as_str())
                    {
                        items.push(Item::Edit {
                            path: p.to_string(),
                        });
                    }
                }
                let arg = ["command", "file_path", "pattern", "path", "url", "query"]
                    .iter()
                    .find_map(|k| input[*k].as_str())
                    .unwrap_or("")
                    .to_string();
                items.push(Item::Call { tool: name, arg });
            }
            "tool_result" if b["is_error"].as_bool() == Some(true) => {
                items.push(Item::Failed {
                    tool: tool_of(calls, s(&b["tool_use_id"])),
                    text: result_text(&b["content"]),
                });
            }
            _ => {}
        }
    }
}

fn result_text(c: &Value) -> String {
    match c {
        Value::String(t) => t.clone(),
        Value::Array(a) => a
            .iter()
            .filter_map(|x| x["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// Codex rollout lines: `{"type": "response_item", "payload": {...}}`.
fn codex_line(v: &Value, items: &mut Vec<Item>, calls: &mut Vec<(String, String)>) {
    if s(&v["type"]) != "response_item" {
        return;
    }
    let p = &v["payload"];
    match s(&p["type"]) {
        "message" => {
            let text: String = p["content"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|c| c["text"].as_str())
                        .collect::<Vec<_>>()
                        .join("\n")
                })
                .unwrap_or_default();
            let text = text.trim();
            if text.is_empty() {
                return;
            }
            match s(&p["role"]) {
                "user" => items.push(Item::User(text.to_string())),
                "assistant" => items.push(Item::Assistant(text.to_string())),
                _ => {}
            }
        }
        "function_call" => {
            let name = s(&p["name"]).to_string();
            calls.push((s(&p["call_id"]).to_string(), name.clone()));
            let args: Value = serde_json::from_str(s(&p["arguments"])).unwrap_or(Value::Null);
            let arg = match &args["command"] {
                Value::Array(a) => a.last().map(|x| s(x).to_string()).unwrap_or_default(),
                Value::String(c) => c.clone(),
                _ => String::new(),
            };
            items.push(Item::Call { tool: name, arg });
        }
        "custom_tool_call" => {
            let name = s(&p["name"]).to_string();
            calls.push((s(&p["call_id"]).to_string(), name.clone()));
            let mut first: Option<String> = None;
            for line in s(&p["input"]).lines() {
                for tag in ["*** Update File:", "*** Add File:", "*** Delete File:"] {
                    if let Some(path) = line.strip_prefix(tag) {
                        let path = path.trim().to_string();
                        first.get_or_insert_with(|| path.clone());
                        items.push(Item::Edit { path });
                    }
                }
            }
            items.push(Item::Call {
                tool: name,
                arg: first.unwrap_or_default(),
            });
        }
        "function_call_output" | "custom_tool_call_output" => {
            let raw = s(&p["output"]);
            // shell output is a JSON string {"output": ..., "metadata": {"exit_code": N}}
            let (text, code) = match serde_json::from_str::<Value>(raw) {
                Ok(o) if o.is_object() => (
                    s(&o["output"]).to_string(),
                    o["metadata"]["exit_code"].as_i64().unwrap_or(0),
                ),
                _ => (raw.to_string(), 0),
            };
            if code != 0 {
                items.push(Item::Failed {
                    tool: tool_of(calls, s(&p["call_id"])),
                    text,
                });
            }
        }
        _ => {}
    }
}
