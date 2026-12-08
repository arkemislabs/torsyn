//! Torsyn as an MCP server (stdio): the chat agent drives Torsyn with its own judgment.
//!
//! The agent decides what is a lesson, records it (`torsyn_record`), finds lessons (`torsyn_search`,
//! `torsyn_list`, `torsyn_show`) and retires them (`torsyn_retire`). The hooks only do what a tool cannot:
//! block a tool call that breaks an enforced check, and remind the agent at the right moments.
//!
//! Newline-delimited JSON-RPC 2.0 on stdin/stdout, per the MCP stdio transport. The server never exits
//! on bad input; every problem goes back to the agent as text it can act on.
//!
//! Adding a tool: write its schema function and its handler, and add one `Tool` entry to `TOOLS`.

use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};

use serde_json::{json, Map, Value};

use crate::areamap::Area;
use crate::error::{Error, Result};
use crate::hooks::{load_config, log_error, PRECEDENCE};
use crate::library::{find_project, home_dir, Library, Rule};
use crate::memory::{rule_line, Memory, RetrieveOpts};
use crate::pyjson::{self, py_str, repr, truthy};
use crate::pypath;
use crate::pytext;
use crate::record::{self, CHECK_TOOLS};
use crate::{crew, digest, lean, librarian};

pub const PROTOCOLS: [&str; 3] = ["2025-06-18", "2025-03-26", "2024-11-05"];

pub const INSTRUCTIONS: &str = "Torsyn is this repo's memory and immune system. If no Torsyn lesson list is in your \
context, call torsyn_list when a task starts and follow the lessons that apply. When the user corrects you, states a \
rule, convention or preference, or asks you to remember something lasting, record it with torsyn_record after \
handling the request (not one-off 'for now' instructions). Preferences for every project take scope 'personal'; \
code knowledge is kind 'fact', a choice and its why is 'decision', a temporary one takes 'until'. When a save shows \
an older lesson on the same thing, retire it (replaced_by) or ask the user. Size each request 0-3 (answer, change, \
feature, high stakes) and work at that size; torsyn_playbook has the playbooks and persona briefs. Output ending in \
[torsyn: kept ...] is shortened: torsyn_output returns the rest.";

pub const RECORD_DESCRIPTION: &str = "Save what the user taught you so future agents here follow it. Call it after \
handling their request when they correct you, state a rule, convention or preference, or ask you to remember \
something lasting; not for one-off instructions (\"for now\", \"this time\").\n\
One atomic rule per item. Without a check it is memory (shown, never blocks). If a tool call can show the rule \
broken, add a check and cases: it is tested on the cases, then enforced. Enforce the checkable part of a mixed rule. \
A call violates when any match hits and no unless hits; they may use different fields, and path_glob limits the \
files. Regex: Python re.search, case-sensitive, ^ and $ = whole text unless (?m). Fields: command (Bash), content \
(Write text, or an Edit's new text), file_path, old_content (an Edit's old text), any. Catch variants (flag order, \
long flags, heredoc commit messages) without hitting unrelated work.\n\
Same as or opposite to a listed rule: decision supersede with its id. NOT SAVED: fix the regex or cases (never \
weaken the rule) and retry; dry_run only tests. Then tell the user in one line what you recorded.";

fn str_list(description: Option<&str>) -> Value {
    let mut v = json!({"type": "array", "items": {"type": "string"}});
    if let (Some(d), Value::Object(m)) = (description, &mut v) {
        m.insert("description".into(), Value::String(d.into()));
    }
    v
}

fn pattern_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "field": {"type": "string", "enum": ["command", "content", "file_path", "old_content", "any"]},
            "regex": {"type": "string"},
        },
        "required": ["field", "regex"],
    })
}

fn project_dir_schema() -> Value {
    json!({"type": "string", "description": "Absolute path of your working folder."})
}

fn rule_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "requirement": {"type": "string", "description": "One atomic rule or fact, in the user's words."},
            "kind": {"type": "string", "enum": ["rule", "fact", "decision", "attempt"],
                     "description": "rule: how to act; fact: true of the code; decision: a choice made (why in \
    rationale); attempt: an approach tried (needs outcome, evidence in rationale)."},
            "outcome": {"type": "string", "enum": ["worked", "failed", "partial"],
                        "description": "How an attempt ended."},
            "links": {
                "type": "array",
                "description": "Links to existing memories by id.",
                "items": {
                    "type": "object",
                    "properties": {
                        "rel": {"type": "string", "enum": crate::library::RELATIONS},
                        "to": {"type": "string"},
                    },
                    "required": ["rel", "to"],
                },
            },
            "until": {"type": "string", "description": "When it stops applying, if said: 2027-01-31 or 14d, 6w, 3 \
    months."},
            "importance": {"type": "number", "description": "0.2 style, 0.5 convention, 1.0 security or data loss."},
            "rationale": {"type": "string"},
            "triggers": {
                "type": "object",
                "description": "Show the lesson before tool calls on these.",
                "properties": {
                    "paths": str_list(Some("Repo-relative globs, e.g. migrations/**")),
                    "commands": str_list(Some("Command prefixes, e.g. git push")),
                },
            },
            "keywords": str_list(Some("Search words the requirement lacks.")),
            "check": {
                "type": "object",
                "description": "Only if a regex over a tool call can judge the rule; it is then enforced.",
                "properties": {
                    "tools": {"type": "array", "items": {"type": "string", "enum": CHECK_TOOLS}},
                    "path_glob": str_list(None),
                    "match": {"type": "array", "items": pattern_schema(), "description": "Any hit = violation."},
                    "unless": {"type": "array", "items": pattern_schema(), "description": "Any hit = allowed."},
                    "message": {"type": "string", "description": "What to do instead."},
                    "mode": {"type": "string", "enum": ["block", "warn"]},
                },
                "required": ["tools", "match"],
            },
            "cases": {
                "type": "array",
                "description": "With a check: 2+ violate and 2+ ok (the right way, or unrelated work).",
                "items": {
                    "type": "object",
                    "properties": {
                        "tool": {"type": "string", "enum": CHECK_TOOLS},
                        "command": {"type": "string"},
                        "file_path": {"type": "string"},
                        "content": {"type": "string"},
                        "old_content": {"type": "string"},
                        "expect": {"type": "string", "enum": ["violate", "ok"]},
                    },
                    "required": ["tool", "expect"],
                },
            },
        },
        "required": ["requirement"],
    })
}

/// A tool handler: the call's arguments in, (result text, is_error) out.
pub type Handler = fn(&Server, &Map<String, Value>) -> Result<(String, bool)>;

/// One tool: its name, its description and input schema (plus annotations), and its handler.
pub struct Tool {
    pub name: &'static str,
    pub spec: fn() -> Value,
    pub handler: Handler,
}

fn spec_record() -> Value {
    json!({
        "name": "torsyn_record",
        "description": RECORD_DESCRIPTION,
        "inputSchema": {
            "type": "object",
            "properties": {
                "rules": {"type": "array", "items": rule_schema(), "minItems": 1},
                "decision": {"type": "string", "enum": ["add", "supersede"], "default": "add"},
                "target_rule_id": {"type": "string", "description": "With supersede: the id it replaces."},
                "scope": {"type": "string", "enum": ["project", "personal"],
                          "description": "project (default): in the repo, shared. personal: the user's, every project."},
                "correction": {"type": "string", "description": "The user's words, quoted."},
                "dry_run": {"type": "boolean"},
                "project_dir": project_dir_schema(),
            },
            "required": ["rules"],
        },
    })
}

fn spec_list() -> Value {
    json!({
        "name": "torsyn_list",
        "description": "This project's lessons and the user's personal ones, with ids. all=true lists every lesson, \
    attempts and areas too.",
        "inputSchema": {"type": "object", "properties": {"all": {"type": "boolean"}, "project_dir": project_dir_schema()}},
        "annotations": {"readOnlyHint": true},
    })
}

fn spec_search() -> Value {
    json!({
        "name": "torsyn_search",
        "description": "Find lessons on a topic. Use several words and synonyms; you judge which apply.",
        "inputSchema": {
            "type": "object",
            "properties": {"query": {"type": "string"}, "k": {"type": "integer", "minimum": 1, "maximum": 30},
                           "all": {"type": "boolean", "description": "Also search older memories outside the most active ones (the archive), and show weaker matches."},
                           "project_dir": project_dir_schema()},
            "required": ["query"],
        },
        "annotations": {"readOnlyHint": true},
    })
}

fn spec_show() -> Value {
    json!({
        "name": "torsyn_show",
        "description": "One lesson in full: check, cases, triggers, source and the versions it replaced. An area \
    (concept) also lists its lessons, decisions and attempts.",
        "inputSchema": {"type": "object", "properties": {"id": {"type": "string"}, "project_dir": project_dir_schema()},
                        "required": ["id"]},
        "annotations": {"readOnlyHint": true},
    })
}

fn spec_retire() -> Value {
    json!({
        "name": "torsyn_retire",
        "description": "Turn a lesson off (kept as history) when it is wrong, no longer applies, or a newer one \
    replaces it. To reword one, use torsyn_record with decision supersede.",
        "inputSchema": {
            "type": "object",
            "properties": {"id": {"type": "string"}, "reason": {"type": "string"},
                           "replaced_by": {"type": "string", "description": "The newer lesson's id."},
                           "project_dir": project_dir_schema()},
            "required": ["id"],
        },
        "annotations": {"destructiveHint": true},
    })
}

fn spec_playbook() -> Value {
    json!({
        "name": "torsyn_playbook",
        "description": "No name: how to size a request (0-3) and the playbook and persona names. A name: that \
    playbook (read it when its step starts) or persona brief.",
        "inputSchema": {"type": "object", "properties": {"name": {"type": "string"}, "project_dir": project_dir_schema()}},
        "annotations": {"readOnlyHint": true},
    })
}

fn spec_output() -> Value {
    json!({
        "name": "torsyn_output",
        "description": "Full output of a command Torsyn shortened (id from its [torsyn: kept ...] line). query: \
    only lines with any of its words, numbered.",
        "inputSchema": {
            "type": "object",
            "properties": {"id": {"type": "string"}, "query": {"type": "string"}},
            "required": ["id"],
        },
        "annotations": {"readOnlyHint": true},
    })
}

pub const DIGEST_DESCRIPTION: &str = "For the librarian: a session as a short episode with candidate memories. apply: ops, all validated before any is written. done: true (after apply) marks the episode digested.";

fn spec_digest() -> Value {
    json!({
        "name": "torsyn_digest",
        "description": DIGEST_DESCRIPTION,
        "inputSchema": {
            "type": "object",
            "properties": {
                "session": {"type": "string", "description": "The session id (the episode's first line). Without it: the oldest session not yet digested."},
                "apply": {
                    "type": "array",
                    "description": "create {memory}, same_as {id}, supersede {id, memory}, link {from, rel, to}, conflict {ids, note}, resolve {ids} (an open conflict the user settled), verdict {id, verdict: helped|ignored|wrong}, merge {ids, memory}. memory is a torsyn_record rule plus outcome (attempts) and links [{rel, to}].",
                    "items": {
                        "type": "object",
                        "properties": {"op": {"type": "string", "enum": librarian::OPS}},
                        "required": ["op"],
                    },
                },
                "done": {"type": "boolean"},
                "end": {"type": "integer", "minimum": 0, "description": "With done: the end the episode gave. Nothing after it is marked digested."},
                "project_dir": project_dir_schema(),
            },
        },
    })
}

/// Every tool the server offers, in `tools/list` order.
pub const TOOLS: &[Tool] = &[
    Tool {
        name: "torsyn_record",
        spec: spec_record,
        handler: Server::tool_record,
    },
    Tool {
        name: "torsyn_list",
        spec: spec_list,
        handler: Server::tool_list,
    },
    Tool {
        name: "torsyn_search",
        spec: spec_search,
        handler: Server::tool_search,
    },
    Tool {
        name: "torsyn_show",
        spec: spec_show,
        handler: Server::tool_show,
    },
    Tool {
        name: "torsyn_retire",
        spec: spec_retire,
        handler: Server::tool_retire,
    },
    Tool {
        name: "torsyn_playbook",
        spec: spec_playbook,
        handler: Server::tool_playbook,
    },
    Tool {
        name: "torsyn_output",
        spec: spec_output,
        handler: Server::tool_output,
    },
    Tool {
        name: "torsyn_digest",
        spec: spec_digest,
        handler: Server::tool_digest,
    },
];

/// The `tools/list` payload.
pub fn tools_json() -> Value {
    Value::Array(TOOLS.iter().map(|t| (t.spec)()).collect())
}

fn arg_str(args: &Map<String, Value>, key: &str) -> String {
    match args.get(key) {
        Some(v) if truthy(v) => py_str(v),
        _ => String::new(),
    }
}

struct RpcError {
    code: i64,
    message: String,
}

enum Failure {
    Rpc(RpcError),
    Internal(String),
}

fn error_reply(mid: Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": mid, "error": {"code": code, "message": message}})
}

fn text_result(text: &str, is_error: bool) -> Value {
    json!({"content": [{"type": "text", "text": text}], "isError": is_error})
}

fn panic_text(p: &(dyn std::any::Any + Send)) -> String {
    if let Some(s) = p.downcast_ref::<&str>() {
        s.to_string()
    } else if let Some(s) = p.downcast_ref::<String>() {
        s.clone()
    } else {
        "panic".into()
    }
}

pub struct Server {
    pub fixed_root: Option<PathBuf>,
}

impl Server {
    pub fn new(root: Option<PathBuf>) -> Server {
        Server { fixed_root: root }
    }

    /// The folder the agent works in: the tool's project_dir, else the server's --root, else the project
    /// dir the client exported, else the server's working directory.
    pub fn start(&self, args: &Map<String, Value>) -> PathBuf {
        let given = pytext::strip(&arg_str(args, "project_dir")).to_string();
        if !given.is_empty() && Path::new(&given).is_dir() {
            return pypath::py_path(&given);
        }
        if let Some(r) = &self.fixed_root {
            return r.clone();
        }
        if let Ok(env) = std::env::var("CLAUDE_PROJECT_DIR") {
            if !env.is_empty() && Path::new(&env).is_dir() {
                return pypath::py_path(&env);
            }
        }
        std::env::current_dir()
            .map(pypath::strip_verbatim)
            .unwrap_or_default()
    }

    pub fn project(&self, args: &Map<String, Value>) -> Option<PathBuf> {
        find_project(Some(&self.start(args)))
    }

    fn log(&self, where_: &str, detail: &str) {
        log_error(&home_dir(), &format!("mcp {where_}"), detail);
    }

    // ---------------------------------------------------------------- tools

    pub fn tool_playbook(&self, args: &Map<String, Value>) -> Result<(String, bool)> {
        let root = self.project(args);
        let name = pytext::strip(&arg_str(args, "name")).to_string();
        if name.is_empty() {
            return Ok((crew::menu(root.as_deref()), false));
        }
        match crew::text(&name, root.as_deref()) {
            Some(t) => Ok((t, false)),
            None => {
                let pb = crew::load(crew::Kind::Playbook, root.as_deref());
                let ps = crew::load(crew::Kind::Persona, root.as_deref());
                let names: Vec<String> = pb.keys().chain(ps.keys()).cloned().collect();
                Ok((
                    format!(
                        "No playbook or persona named {}. Names: {}.",
                        repr(&Value::String(name)),
                        names.join(", ")
                    ),
                    true,
                ))
            }
        }
    }

    pub fn tool_output(&self, args: &Map<String, Value>) -> Result<(String, bool)> {
        let id = pytext::strip(&arg_str(args, "id")).to_string();
        let query = arg_str(args, "query");
        match lean::fetch(&id, Some(&query)) {
            Some(t) if t.is_empty() => Ok((
                format!("No line of {id} contains any of those words. Call again without query for all of it."),
                false,
            )),
            Some(t) => Ok((t, false)),
            None => Ok((
                format!(
                    "No stored output {}. Outputs are kept {} days; ids look like out_ and 16 hex digits.",
                    repr(&Value::String(id)),
                    lean::KEEP_DAYS
                ),
                true,
            )),
        }
    }

    pub fn tool_record(&self, args: &Map<String, Value>) -> Result<(String, bool)> {
        let dry = args.get("dry_run").map(truthy).unwrap_or(false);
        let out = record::record(Some(&self.start(args)), &Value::Object(args.clone()), dry)?;
        Ok((out.text(), !out.ok))
    }

    pub fn tool_search(&self, args: &Map<String, Value>) -> Result<(String, bool)> {
        let query = pytext::strip(&arg_str(args, "query")).to_string();
        if query.is_empty() {
            return Ok((
                "query is empty: pass a few words about the topic.".into(),
                true,
            ));
        }
        let k = match args.get("k").filter(|v| truthy(v)) {
            Some(v) => pyjson::py_int(v).map(|n| n.clamp(1, 30)).unwrap_or(8),
            None => 8,
        };
        let root = self.project(args);
        let lib = Library::view(root.as_deref())?;
        let all = args.get("all").map(truthy).unwrap_or(false);
        let opts = RetrieveOpts {
            budget_chars: 4000,
            include_archive: all,
            gate: !all,
            session_id: None,
            seed: None,
            record: true,
        };
        let mut mem = Memory::new(root.as_deref());
        // all=true lifts k: the character budget alone limits what is shown
        let cap = if all { usize::MAX } else { k as usize };
        let found = mem.retrieve_k(&lib, &query, &opts, cap);
        let hits = found.hits;
        if hits.is_empty() && found.hidden == 0 && !all {
            // the hot set had nothing: say so when older memories do match
            let older = mem
                .retrieve_k(
                    &lib,
                    &query,
                    &RetrieveOpts {
                        include_archive: true,
                        record: false,
                        ..opts.clone()
                    },
                    usize::MAX,
                )
                .hits
                .len();
            if older > 0 {
                let what = if older == 1 {
                    "memory matches"
                } else {
                    "memories match"
                };
                return Ok((
                    format!(
                        "No lesson among the {} most active matches, but {older} older {what} (in the archive): \
                         call torsyn_search again with all=true to see them.",
                        mem.hot_max()
                    ),
                    false,
                ));
            }
        }
        if hits.is_empty() && found.hidden == 0 {
            return Ok((
                format!(
                    "No lesson mentions any of those words ({} lessons in total). Try synonyms, or torsyn_list to \
                     see them all.",
                    lib.live().len()
                ),
                false,
            ));
        }
        let mut lines: Vec<String> = hits.iter().map(|h| rule_line(&h.rule)).collect();
        if found.hidden > 0 && !all {
            let n = found.hidden;
            let what = if n == 1 { "match" } else { "matches" };
            lines.push(format!("{n} weaker {what} hidden; pass all=true"));
        }
        Ok((lines.join("\n"), false))
    }

    pub fn tool_list(&self, args: &Map<String, Value>) -> Result<(String, bool)> {
        let root = self.project(args);
        let lib = Library::view(root.as_deref())?;
        let cfg = load_config(root.as_deref());
        let all = args.get("all").map(truthy).unwrap_or(false);
        let budget = if all {
            10_000_000
        } else {
            crate::hooks::cfg_int(&cfg, "index_chars", 4000)?
        };
        let stale = crate::hooks::cfg_float(&cfg, "stale_days", 180.0)?;
        let mem = Memory::new(root.as_deref());
        let (mut lines, omitted) = mem.profile(&lib, budget, stale);
        if all {
            // attempts and areas only on request: they would crowd the lessons
            for (title, kind) in [
                ("Attempts (what was tried and how it went):", "attempt"),
                ("Areas of the code (torsyn_show <id> lists one):", "concept"),
            ] {
                let items: Vec<String> = lib
                    .live()
                    .into_iter()
                    .filter(|r| r.kind == kind)
                    .map(rule_line)
                    .collect();
                if !items.is_empty() {
                    lines.push(title.into());
                    lines.extend(items);
                }
            }
        }
        if lines.is_empty() {
            return Ok((
                "No lessons yet. Record one with torsyn_record when the user teaches you something lasting.".into(),
                false,
            ));
        }
        let mut out = vec![format!("Follow these; judge which apply. {PRECEDENCE}")];
        out.extend(lines);
        if omitted > 0 {
            out.push(format!(
                "{omitted} more: torsyn_search finds them, or torsyn_list with all=true."
            ));
        }
        Ok((out.join("\n"), false))
    }

    pub fn tool_show(&self, args: &Map<String, Value>) -> Result<(String, bool)> {
        let lib = Library::view(self.project(args).as_deref())?;
        let id = pytext::strip(&arg_str(args, "id")).to_string();
        let Some(rule) = lib.get(&id) else {
            let shown = args.get("id").map(repr).unwrap_or_else(|| "None".into());
            return Ok((format!("No rule {shown}. torsyn_list shows the ids."), true));
        };
        let mut data = rule.to_value();
        if rule.kind == "concept" && rule.live() {
            let area = Area::new(rule);
            let mut members: Vec<&Rule> =
                lib.live().into_iter().filter(|r| area.holds(r)).collect();
            // lessons and decisions first, most important first; attempts after
            members.sort_by(|a, b| {
                (a.kind == "attempt")
                    .cmp(&(b.kind == "attempt"))
                    .then_with(|| b.importance_f64().total_cmp(&a.importance_f64()))
                    .then_with(|| a.id.cmp(&b.id))
            });
            let lines = members
                .iter()
                .map(|r| Value::String(rule_line(r)))
                .collect();
            if let Value::Object(m) = &mut data {
                m.insert("in_this_area".into(), Value::Array(lines));
            }
        }
        let older = lib.history(&rule.id);
        if !older.is_empty() {
            let mut list = Vec::new();
            for r in older {
                let quote = if truthy(&r.source) {
                    match &r.source {
                        Value::Object(_) => r.quote(),
                        other => {
                            return Err(Error::new(
                                "AttributeError",
                                format!(
                                    "'{}' object has no attribute 'get'",
                                    pyjson::type_name(other)
                                ),
                            ))
                        }
                    }
                } else {
                    Value::String(String::new())
                };
                list.push(pyjson::obj([
                    ("id", Value::String(r.id.clone())),
                    ("requirement", Value::String(r.requirement.clone())),
                    ("from", Value::String(r.valid_from.clone())),
                    (
                        "until",
                        r.invalid_at
                            .clone()
                            .map(Value::String)
                            .unwrap_or(Value::Null),
                    ),
                    ("quote", quote),
                ]));
            }
            if let Value::Object(m) = &mut data {
                m.insert("older_versions".into(), Value::Array(list));
            }
        }
        Ok((pyjson::dumps_opts(&data, Some(2), false, false), false))
    }

    pub fn tool_retire(&self, args: &Map<String, Value>) -> Result<(String, bool)> {
        let out = record::retire(
            Some(&self.start(args)),
            &Value::String(arg_str(args, "id")),
            &arg_str(args, "reason"),
            &arg_str(args, "replaced_by"),
        )?;
        Ok((out.text(), !out.ok))
    }

    /// No `apply` and no `done`: the episode. `apply`: the ops, all or none. `done`: the session's
    /// offset advances (only after `apply`, when given, succeeded).
    pub fn tool_digest(&self, args: &Map<String, Value>) -> Result<(String, bool)> {
        let Some(root) = self.project(args) else {
            return Ok((
                "No Torsyn project here (no .torsyn folder). Pass project_dir.".into(),
                true,
            ));
        };
        let session = pytext::strip(&arg_str(args, "session")).to_string();
        let done = args.get("done").map(truthy).unwrap_or(false);
        let ops = match args.get("apply") {
            None | Some(Value::Null) => None,
            Some(Value::Array(a)) => Some(a),
            Some(_) => return Ok(("apply must be a list of ops.".into(), true)),
        };
        if (ops.is_some() || done) && session.is_empty() {
            return Ok((
                "apply and done need session: the id on the episode's first line.".into(),
                true,
            ));
        }
        // everything `done` needs is checked first, so a bad done never follows a written apply
        let end = match args.get("end").filter(|v| !v.is_null()) {
            None => None,
            Some(v) => match v.as_u64() {
                Some(n) => Some(n),
                None => {
                    return Ok((
                        "end must be a byte offset (a whole number). Nothing was written.".into(),
                        true,
                    ))
                }
            },
        };
        if done {
            match digest::check_done(&root, &session, end) {
                Ok(_) => {}
                Err(e) if e.kind == digest::BAD_END => {
                    return Ok((format!("{} Nothing was written.", e.msg), true))
                }
                Err(e) => return Err(e),
            }
        }
        let mut lines = Vec::new();
        if let Some(ops) = ops {
            match librarian::apply(&root, &session, ops) {
                Ok(text) => lines.push(text),
                Err(e) if e.kind == librarian::INVALID => return Ok((e.msg, true)),
                Err(e) => return Err(e),
            }
        }
        if done {
            match digest::done(&root, &session, end) {
                Ok(Some(at)) => lines.push(format!("Session {session} is digested to byte {at}.")),
                Ok(None) => lines.push(format!("Session {session} had nothing left to digest.")),
                Err(e) => {
                    // the ops above are written: say so along with the failure
                    if e.kind != digest::BAD_END {
                        self.log("tools/call torsyn_digest (done)", &e.qualified());
                    }
                    lines.push(format!("Not finished: {}", e.msg));
                    return Ok((
                        lines.join(
                            "
",
                        ),
                        true,
                    ));
                }
            }
        }
        if !lines.is_empty() {
            return Ok((
                lines.join(
                    "
",
                ),
                false,
            ));
        }
        let sid = (!session.is_empty()).then_some(session.as_str());
        Ok(
            match digest::episode(&root, sid, digest::digest_chars(&root))? {
                None => ("Nothing new to digest.".into(), false),
                Some(ep) => (
                    format!(
                        "{}

Then call torsyn_digest with session \"{}\", end {}, apply [ops] and done true.",
                        digest::render(&ep),
                        ep.session,
                        ep.end
                    ),
                    false,
                ),
            },
        )
    }

    // ---------------------------------------------------------------- protocol

    /// One JSON-RPC message in, one response out (None for notifications).
    pub fn handle(&self, msg: &Value) -> Option<Value> {
        let obj = match msg {
            Value::Object(m)
                if m.get("jsonrpc") == Some(&Value::String("2.0".into()))
                    && matches!(m.get("method"), Some(Value::String(_))) =>
            {
                m
            }
            Value::Object(m) => {
                if m.contains_key("id") && !m.contains_key("method") {
                    return None; // a response to a request we never send: ignore
                }
                return Some(error_reply(
                    m.get("id").cloned().unwrap_or(Value::Null),
                    -32600,
                    "invalid request",
                ));
            }
            _ => return Some(error_reply(Value::Null, -32600, "invalid request")),
        };
        let method = obj.get("method").and_then(Value::as_str).unwrap_or("");
        let mid = obj.get("id").cloned().unwrap_or(Value::Null);
        let is_note = !obj.contains_key("id");
        let empty = Map::new();
        let params = match obj.get("params") {
            Some(Value::Object(p)) => p,
            _ => &empty,
        };
        match self.dispatch(method, params) {
            Ok(result) => {
                if is_note {
                    None
                } else {
                    Some(json!({"jsonrpc": "2.0", "id": mid, "result": result}))
                }
            }
            Err(Failure::Rpc(e)) => {
                if is_note {
                    None
                } else {
                    Some(error_reply(mid, e.code, &e.message))
                }
            }
            Err(Failure::Internal(text)) => {
                self.log(method, &text);
                if is_note {
                    None
                } else {
                    Some(error_reply(mid, -32603, &format!("internal error: {text}")))
                }
            }
        }
    }

    fn dispatch(
        &self,
        method: &str,
        params: &Map<String, Value>,
    ) -> std::result::Result<Value, Failure> {
        if method == "initialize" {
            let asked = match params.get("protocolVersion") {
                Some(v) if truthy(v) => py_str(v),
                _ => String::new(),
            };
            let version = if PROTOCOLS.contains(&asked.as_str()) {
                asked
            } else {
                PROTOCOLS[0].to_string()
            };
            return Ok(json!({
                "protocolVersion": version,
                "capabilities": {"tools": {"listChanged": false}},
                "serverInfo": {"name": "torsyn", "version": crate::VERSION},
                "instructions": INSTRUCTIONS,
            }));
        }
        if method == "ping" {
            return Ok(json!({}));
        }
        if method.starts_with("notifications/") {
            return Ok(Value::Null);
        }
        if method == "tools/list" {
            return Ok(json!({"tools": tools_json()}));
        }
        if method == "tools/call" {
            let name_v = params.get("name").cloned().unwrap_or(Value::Null);
            if let Value::Array(_) | Value::Object(_) = name_v {
                return Err(Failure::Internal(format!(
                    "unhashable type: '{}'",
                    pyjson::type_name(&name_v)
                )));
            }
            let tool = name_v
                .as_str()
                .and_then(|n| TOOLS.iter().find(|t| t.name == n));
            let Some(tool) = tool else {
                return Err(Failure::Rpc(RpcError {
                    code: -32602,
                    message: format!("unknown tool {}", repr(&name_v)),
                }));
            };
            let args = match params.get("arguments") {
                Some(v) if !truthy(v) => Map::new(),
                None => Map::new(),
                Some(Value::Object(m)) => m.clone(),
                Some(_) => return Ok(text_result("arguments must be an object.", true)),
            };
            let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                (tool.handler)(self, &args)
            }));
            let err = match res {
                Ok(Ok((text, is_error))) => return Ok(text_result(&text, is_error)),
                Ok(Err(e)) => e.qualified(),
                Err(p) => format!("Panic: {}", panic_text(p.as_ref())),
            };
            self.log(&format!("tools/call {}", tool.name), &err);
            return Ok(text_result(
                &format!(
                    "Torsyn error in {}: {err}. Nothing was changed by the failing step; check the arguments and \
                     try again.",
                    tool.name
                ),
                true,
            ));
        }
        if method == "resources/list" || method == "prompts/list" {
            let key = method.split('/').next().unwrap_or("");
            let mut m = Map::new();
            m.insert(key.into(), Value::Array(Vec::new()));
            return Ok(Value::Object(m));
        }
        Err(Failure::Rpc(RpcError {
            code: -32601,
            message: format!("method not found: {method}"),
        }))
    }

    /// One raw input line in, the bytes to write out (None: nothing).
    pub fn handle_line(&self, raw: &[u8]) -> Option<Vec<u8>> {
        let decoded = String::from_utf8_lossy(raw);
        let line = pytext::strip(&decoded).trim_start_matches('\u{feff}');
        if line.is_empty() {
            return None;
        }
        let reply = match serde_json::from_str::<Value>(line) {
            Err(_) => Some(error_reply(Value::Null, -32700, "parse error")),
            Ok(Value::Array(items)) => {
                // batch (2025-03-26)
                let replies: Vec<Value> = items.iter().filter_map(|m| self.handle(m)).collect();
                if replies.is_empty() {
                    None
                } else {
                    Some(Value::Array(replies))
                }
            }
            Ok(msg) => self.handle(&msg),
        }?;
        let mut data = pyjson::dumps_utf8(&reply).into_bytes();
        data.push(b'\n');
        Some(data)
    }
}

/// Read messages until stdin closes. Bytes in, bytes out: no platform newline translation.
pub fn serve(root: Option<PathBuf>, input: &mut dyn BufRead, out: &mut dyn Write) -> i32 {
    let server = Server::new(root);
    let mut buf = Vec::new();
    loop {
        buf.clear();
        match input.read_until(b'\n', &mut buf) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        if let Some(data) = server.handle_line(&buf) {
            if out.write_all(&data).and_then(|_| out.flush()).is_err() {
                break;
            }
        }
    }
    0
}
