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

use crate::error::{Error, Result};
use crate::hooks::{load_config, log_error, PRECEDENCE};
use crate::library::{find_project, home_dir, Library};
use crate::memory::{rule_line, Memory};
use crate::pyjson::{self, py_str, repr, truthy};
use crate::pypath;
use crate::pytext;
use crate::record::{self, CHECK_TOOLS};
use crate::{crew, lean};

pub const PROTOCOLS: [&str; 3] = ["2025-06-18", "2025-03-26", "2024-11-05"];

pub const INSTRUCTIONS: &str = "Torsyn is the memory and immune system for coding agents here. If no Torsyn lesson \
list is in your context, call torsyn_list at the start of a task and follow the lessons that apply. When the user \
corrects you, states a rule, convention or preference, or asks you to remember something lasting, record it with \
torsyn_record after handling their request (one-off instructions such as 'for now' or 'this time' are not lessons); \
the user's own preferences for every project take scope 'personal'. Knowledge about the code is kind 'fact', a \
choice and why it was made is kind 'decision', and something that only holds for a while takes 'until'. When a save \
shows an older lesson about the same thing, decide whether the new one replaces it (torsyn_retire with replaced_by) \
or ask the user. Use torsyn_search when you need a lesson that is not listed. Enforced checks block tool calls that \
repeat a corrected mistake. Size each request 0-3 (answer, change, feature, high stakes) and work at that size: \
torsyn_playbook gives the playbook for each step and the brief for each crew persona. When command output ends with a \
[torsyn: kept ...] line, torsyn_output with that id returns the full text or the lines matching a query.";

pub const RECORD_DESCRIPTION: &str = "Save what the user taught you so every future agent in this repo follows it. \
Call it after handling the user's request whenever they correct you, state a rule, convention or preference, or ask \
you to remember something lasting. Not for one-off instructions (\"for now\", \"this time\", \"just here\").\n\
\n\
One atomic rule per item; one message may hold several. A rule without a check is kept as memory (shown to agents, \
never blocks). If the rule is checkable from a tool call, add a check and cases: the check is tested on its cases \
before saving, and enforced afterwards. Enforce the checkable part of a mixed rule and keep the rest as memory. A \
tool call violates when any \"match\" pattern hits and no \"unless\" pattern hits; match and unless may use \
different fields (e.g. match content, unless file_path), and path_glob limits which files the check sees. Regexes \
are Python re.search on the raw text, case-sensitive; (?i) and (?m) work; ^ and $ mean start/end of the whole text \
unless (?m). Fields: command = the Bash command; content = text being written (Write, or only the new text of an \
Edit: Edit cases put it in content too); file_path = target file; old_content = text an Edit replaces; any = whole \
tool input. Catch common variants (flag order, long flags, other routes to the same mistake; Claude Code commits \
with -m \"$(cat <<'EOF' ...)\") without matching unrelated work.\n\
\n\
If a listed rule says the same thing or the opposite, use decision \"supersede\" with its id. If the result says \
NOT SAVED, fix the regex or the cases (never weaken the rule) and call again; dry_run tests without saving. Then \
tell the user in one line what you recorded.";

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
    json!({"type": "string", "description": "Absolute path of the folder you are working in (recommended)."})
}

fn rule_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "requirement": {"type": "string", "description": "One atomic rule or fact, in the user's words."},
            "kind": {"type": "string", "enum": ["rule", "fact", "decision"],
                     "description": "rule = how to act; fact = what is true about the code or setup; decision = a \
    choice that was made and why (put the why in rationale)."},
            "until": {"type": "string", "description": "Optional: when it stops applying, if the user said so ('for \
    this sprint', 'until the migration ships'): a date like 2027-01-31 or a span like 14d, 6w, 3 months. It is then \
    dropped by itself."},
            "importance": {"type": "number", "description": "0.2 style, 0.5 convention, 1.0 security or data loss."},
            "rationale": {"type": "string", "description": "Why, if the user said."},
            "triggers": {
                "type": "object",
                "description": "Optional: files and commands where this matters. The lesson is then shown to the \
    agent right before such a tool call (once per session).",
                "properties": {
                    "paths": str_list(Some("Globs relative to the repo root, e.g. migrations/**, **/*.tsx. **/ \
    matches zero or more folders.")),
                    "commands": str_list(Some("A command word or prefix, e.g. 'git push', 'npm'.")),
                },
            },
            "keywords": str_list(Some("Optional: other words people would search for (synonyms, tools, task \
    words) that the requirement doesn't say.")),
            "check": {
                "type": "object",
                "description": "Only if a regex over a tool call can judge the rule; then it is ENFORCED (the tool \
    call is blocked). Facts and judgment calls get no check and are kept as memory.",
                "properties": {
                    "tools": {"type": "array", "items": {"type": "string", "enum": CHECK_TOOLS}},
                    "path_glob": str_list(Some("Optional: only fire for these files.")),
                    "match": {"type": "array", "items": pattern_schema(), "description": "Any match = violation."},
                    "unless": {"type": "array", "items": pattern_schema(), "description": "Optional: any match = allowed."},
                    "message": {"type": "string", "description": "What to do instead."},
                    "mode": {"type": "string", "enum": ["block", "warn"]},
                },
                "required": ["tools", "match"],
            },
            "cases": {
                "type": "array",
                "description": "Required with a check: at least 2 expect 'violate' and 2 expect 'ok' (the right \
    way, or unrelated work that must not fire). Each case is a tool call: {tool, command | file_path + content, expect}.",
                "items": {
                    "type": "object",
                    "properties": {
                        "tool": {"type": "string", "enum": CHECK_TOOLS},
                        "command": {"type": "string"},
                        "file_path": {"type": "string"},
                        "content": {"type": "string"},
                        "old_content": {"type": "string"},
                        "expect": {"type": "string", "enum": ["violate", "ok", "comply", "na"]},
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
                "target_rule_id": {"type": "string", "description": "With supersede: the rule this replaces."},
                "scope": {"type": "string", "enum": ["project", "personal"],
                          "description": "project (default inside a repo): saved in the repo, shared with the team. \
    personal: the user's own preference, applies in every project."},
                "correction": {"type": "string", "description": "The user's words, quoted (kept as the source)."},
                "dry_run": {"type": "boolean", "description": "Validate and show the checks; save nothing."},
                "project_dir": project_dir_schema(),
            },
            "required": ["rules"],
        },
    })
}

fn spec_list() -> Value {
    json!({
        "name": "torsyn_list",
        "description": "The lessons for this project and the user's personal ones, with ids. Call it at the start \
    of a task if no Torsyn lesson list is in your context yet. all=true lists every lesson.",
        "inputSchema": {"type": "object", "properties": {"all": {"type": "boolean"}, "project_dir": project_dir_schema()}},
        "annotations": {"readOnlyHint": true},
    })
}

fn spec_search() -> Value {
    json!({
        "name": "torsyn_search",
        "description": "Find lessons about a topic. Use several words and synonyms (e.g. 'database migration \
    schema alembic'). You judge which results apply.",
        "inputSchema": {
            "type": "object",
            "properties": {"query": {"type": "string"}, "k": {"type": "integer", "minimum": 1, "maximum": 30},
                           "project_dir": project_dir_schema()},
            "required": ["query"],
        },
        "annotations": {"readOnlyHint": true},
    })
}

fn spec_show() -> Value {
    json!({
        "name": "torsyn_show",
        "description": "Show one lesson in full: its check, test cases, triggers, where it came from, and the older \
    versions it replaced.",
        "inputSchema": {"type": "object", "properties": {"id": {"type": "string"}, "project_dir": project_dir_schema()},
                        "required": ["id"]},
        "annotations": {"readOnlyHint": true},
    })
}

fn spec_retire() -> Value {
    json!({
        "name": "torsyn_retire",
        "description": "Turn a lesson off (kept as history). When the user says it is wrong or no longer applies, \
    or a newer lesson replaces it (pass replaced_by). To reword a lesson, use torsyn_record with decision 'supersede' \
    instead.",
        "inputSchema": {
            "type": "object",
            "properties": {"id": {"type": "string"}, "reason": {"type": "string"},
                           "replaced_by": {"type": "string", "description": "Optional: the id of the newer lesson \
    that replaces this one (kept as history)."},
                           "project_dir": project_dir_schema()},
            "required": ["id"],
        },
        "annotations": {"destructiveHint": true},
    })
}

fn spec_playbook() -> Value {
    json!({
        "name": "torsyn_playbook",
        "description": "Torsyn's engineering crew. With no name: how to size a request (0-3) and the list of \
    playbooks and personas. With a name: that playbook's rules (think, plan, build, ui, react, backend, debug, tests, \
    review, qa, ship, docs, lean, or the project's own) or one persona's brief (skeptic, architect, correctness, \
    security, performance, maintainer, design, qa). Read a playbook when you start the step it covers.",
        "inputSchema": {"type": "object", "properties": {"name": {"type": "string"}, "project_dir": project_dir_schema()}},
        "annotations": {"readOnlyHint": true},
    })
}

fn spec_output() -> Value {
    json!({
        "name": "torsyn_output",
        "description": "The full output of a command Torsyn shortened (its last line reads [torsyn: kept ... \
    torsyn_output id=out_...]). Pass query to get only the lines containing any of its words, with line numbers.",
        "inputSchema": {
            "type": "object",
            "properties": {"id": {"type": "string"}, "query": {"type": "string"}},
            "required": ["id"],
        },
        "annotations": {"readOnlyHint": true},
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
        let mut mem = Memory::new(root.as_deref());
        let hits = mem.search(&lib, &query, k as usize);
        if hits.is_empty() {
            return Ok((
                format!(
                    "No lesson mentions any of those words ({} lessons in total). Try synonyms, or torsyn_list to \
                     see them all.",
                    lib.live().len()
                ),
                false,
            ));
        }
        Ok((
            hits.iter()
                .map(|h| rule_line(&h.rule))
                .collect::<Vec<_>>()
                .join("\n"),
            false,
        ))
    }

    pub fn tool_list(&self, args: &Map<String, Value>) -> Result<(String, bool)> {
        let root = self.project(args);
        let lib = Library::view(root.as_deref())?;
        let cfg = load_config(root.as_deref());
        let budget = if args.get("all").map(truthy).unwrap_or(false) {
            10_000_000
        } else {
            crate::hooks::cfg_int(&cfg, "index_chars", 4000)?
        };
        let stale = crate::hooks::cfg_float(&cfg, "stale_days", 180.0)?;
        let mem = Memory::new(root.as_deref());
        let (lines, omitted) = mem.profile(&lib, budget, stale);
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
