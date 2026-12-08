//! `torsyn graph`: a visual map of every lesson, as one self-contained HTML page (no network, no deps).
//!
//! Columns: about the user (personal), the project's rules, its facts and decisions, its areas
//! (concepts), its attempts, and history (older versions, retired and ended lessons). Lines join an
//! older version to the lesson that replaced it, and lessons that watch the same file or command.
//! Click a card for everything Torsyn knows about it.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use crate::compiler::describe_check_strict;
use crate::error::Result;
use crate::library::{home_dir, Library, Rule, PERSONAL, TORSYN_DIR};
use crate::memory::{Memory, STALE_DAYS};
use crate::pyjson::{self, truthy};
use crate::pypath;
use crate::pytext;

pub const PAGE: &str = include_str!("data/graph.html");

fn check_text(rule: &Rule) -> String {
    let Some(check) = rule.check.as_ref().filter(|c| truthy(c)) else {
        return String::new();
    };
    describe_check_strict(check).unwrap_or_else(|| pyjson::dumps(check))
}

fn first10(s: &str) -> String {
    pytext::take(s, 10).to_string()
}

fn opt_str(v: &Option<String>) -> Value {
    v.clone().map(Value::String).unwrap_or(Value::Null)
}

pub fn lessons_data(project: Option<&Path>) -> Result<Value> {
    let view = Library::view(project)?;
    let mem = Memory::new(project);
    let usage = mem.usage();
    let stale: HashMap<String, i64> = mem
        .stale(&view, STALE_DAYS)
        .into_iter()
        .map(|(r, a)| (r.id.clone(), a))
        .collect();
    let blocks = mem.block_counts(None);
    let mut rows = Vec::new();
    for r in &view.rules {
        let live = r.live();
        let column = if live {
            if r.kind == "concept" {
                "areas"
            } else if r.kind == "attempt" {
                "attempts"
            } else if r.scope == PERSONAL {
                "you"
            } else if r.kind == "rule" {
                "rules"
            } else {
                "knowledge"
            }
        } else {
            "history"
        };
        let state = if live {
            if r.enforced() {
                "enforced".to_string()
            } else if r.kind == "fact" || r.kind == "decision" || r.kind == "concept" {
                r.kind.clone()
            } else if r.kind == "attempt" {
                r.outcome.clone().unwrap_or_else(|| "attempt".into())
            } else {
                "lesson".to_string()
            }
        } else if r.expired() {
            "ended".to_string()
        } else if r.superseded_by.as_deref().is_some_and(|s| !s.is_empty()) {
            "replaced".to_string()
        } else {
            "retired".to_string()
        };
        let quote = if truthy(&r.source) {
            r.quote()
        } else {
            Value::String(String::new())
        };
        let ended = if live {
            String::new()
        } else {
            let src = r
                .invalid_at
                .as_deref()
                .filter(|s| !s.is_empty())
                .or(r.expires_at.as_deref())
                .unwrap_or("");
            first10(src)
        };
        let cases: Vec<Value> = r
            .cases
            .iter()
            .take(12)
            .map(|c| {
                pyjson::obj([
                    ("input", c.get("input").cloned().unwrap_or(Value::Null)),
                    ("expect", c.get("expect").cloned().unwrap_or(Value::Null)),
                ])
            })
            .collect();
        let triggers = if truthy(&r.triggers) {
            r.triggers.clone()
        } else {
            Value::Object(Map::new())
        };
        rows.push(pyjson::obj([
            ("id", Value::String(r.id.clone())),
            ("text", Value::String(r.requirement.clone())),
            ("column", Value::String(column.into())),
            ("state", Value::String(state)),
            ("kind", Value::String(r.kind.clone())),
            ("personal", Value::Bool(r.scope == PERSONAL)),
            ("importance", r.importance.clone()),
            (
                "until",
                Value::String(first10(r.expires_at.as_deref().unwrap_or(""))),
            ),
            (
                "stale_days",
                stale
                    .get(&r.id)
                    .map(|a| Value::from(*a))
                    .unwrap_or(Value::Null),
            ),
            ("rationale", Value::String(r.rationale.clone())),
            ("quote", quote),
            ("saved", Value::String(first10(&r.created_at))),
            ("ended", Value::String(ended)),
            ("replaced_by", opt_str(&r.superseded_by)),
            ("check", Value::String(check_text(r))),
            ("mode", Value::String(r.mode.clone())),
            ("cases", Value::Array(cases)),
            ("triggers", triggers),
            (
                "shown",
                Value::from(usage.get(&r.id).map(|u| u.1).unwrap_or(0)),
            ),
            (
                "blocked",
                Value::from(blocks.get(&r.id).copied().unwrap_or(0)),
            ),
        ]));
    }
    let where_ = match project {
        Some(p) => pypath::display(p),
        None => "no project (personal lessons only)".into(),
    };
    Ok(pyjson::obj([
        ("project", Value::String(where_)),
        ("lessons", Value::Array(rows)),
    ]))
}

fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#x27;")
}

pub fn write_graph(project: Option<&Path>, out: Option<PathBuf>) -> Result<PathBuf> {
    let out = match out {
        Some(o) => o,
        None => {
            let base = match project {
                Some(p) if p.join(TORSYN_DIR).is_dir() => p.join(TORSYN_DIR),
                _ => home_dir(),
            };
            base.join("graph.html")
        }
    };
    if let Some(parent) = out.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)?;
    }
    let data = pyjson::dumps_utf8(&lessons_data(project)?).replace("</", "<\\/");
    let page = PAGE
        .replace("__DATA__", &data)
        .replace("__TITLE__", &html_escape("torsyn: lesson map"));
    pytext::write_text(&out, &page)?;
    Ok(out)
}

/// Open a file in the default browser (best effort, never waits for it).
pub fn open_in_browser(path: &Path) {
    let uri = pypath::as_uri(&pypath::resolve(path));
    let mut cmd = if cfg!(windows) {
        let mut c = std::process::Command::new("rundll32");
        c.arg("url.dll,FileProtocolHandler").arg(&uri);
        c
    } else if cfg!(target_os = "macos") {
        let mut c = std::process::Command::new("open");
        c.arg(&uri);
        c
    } else {
        let mut c = std::process::Command::new("xdg-open");
        c.arg(&uri);
        c
    };
    let _ = cmd
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
}
