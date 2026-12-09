//! Hook entry points (Claude Code and Codex share this format): the parts of Torsyn a tool call cannot do.
//!
//! The chat agent decides what is a lesson and records it through the MCP server (`torsyn mcp`); the
//! hooks only
//!   * SessionStart: show the agent every lesson (an index within a budget) and how to record new ones,
//!   * UserPromptSubmit: a one-line reminder to record anything the user teaches,
//!   * PreToolUse: block tool calls that break an enforced check, and remind the agent of lessons whose
//!     triggers (files / commands it named when recording) match, once per session.
//!
//! Hooks fail OPEN: any internal error or panic is logged to errors.log and the agent continues
//! untouched (exit 0, no output). Enforcement is fully local: no network, no model call.

use std::collections::HashSet;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use fancy_regex::Regex;
use serde_json::{Map, Value};

use crate::areamap::{self, Area};
use crate::checks;
use crate::crew;
use crate::error::{Error, Result};
use crate::immune;
use crate::lean;
use crate::library::{find_project, home_dir, now_iso, Library, Rule, PERSONAL, TORSYN_DIR};
use crate::memory::{Hit, Memory, TOOL_RECALL_TOOLS};
use crate::pyjson::{self, get, py_str, truthy};
use crate::pypath;
use crate::pytext;
use crate::state::{Digest, State, Store};
use crate::transcript::{self, Item};

pub const CONFIG_FILE: &str = "config.json";
/// Set for child processes so Torsyn's own hooks stay quiet.
pub const DISABLE_ENV: &str = "TORSYN_DISABLE";

/// Agents follow stale instruction files over the code 90% of the time; one precedence sentence fixes most
/// of it (arXiv 2610.30571). Every memory injection carries it.
pub const PRECEDENCE: &str =
    "If the repo's current state clearly contradicts a lesson, trust the repo and tell the user.";

/// librarian: the Stop hook asks for a librarian run after real work (`librarian_min_tools` tool calls).
/// digest_chars: most characters of an episode. hot_max: live memories kept in the fast set.
/// remind: the one-line reminder on every user message. index_chars: budget for the lesson index shown at
/// session start. tool_inject_k: lessons shown before one tool call. crew: the sizing card and hint.
/// guard: the destructive-command guard. shrink: shorten long command output (Claude Code).
pub fn default_config() -> Map<String, Value> {
    let mut m = Map::new();
    m.insert("remind".into(), Value::Bool(true));
    m.insert("crew".into(), Value::Bool(true));
    m.insert("guard".into(), Value::Bool(true));
    m.insert("shrink".into(), Value::Bool(true));
    m.insert("index_chars".into(), Value::from(4000));
    m.insert("tool_inject_k".into(), Value::from(2));
    m.insert("stale_days".into(), Value::from(180));
    m.insert("librarian".into(), Value::Bool(true));
    m.insert("librarian_min_tools".into(), Value::from(8));
    m.insert("digest_chars".into(), Value::from(12_000));
    m.insert("hot_max".into(), Value::from(2_000));
    m
}

// ---------------------------------------------------------------- helpers

fn env_nonempty(k: &str) -> Option<String> {
    std::env::var(k).ok().filter(|v| !v.is_empty())
}

fn cwd_string() -> String {
    std::env::current_dir()
        .map(|p| pypath::display(&p))
        .unwrap_or_default()
}

fn path_text(v: Option<&Value>) -> Result<Option<String>> {
    match v {
        Some(x) if truthy(x) => match x {
            Value::String(s) => Ok(Some(s.clone())),
            other => Err(Error::type_error(format!(
                "expected str, bytes or os.PathLike object, not {}",
                pyjson::type_name(other)
            ))),
        },
        _ => Ok(None),
    }
}

pub fn work_dir(payload: &Value) -> Result<Option<PathBuf>> {
    if let Some(s) = path_text(get(payload, "cwd"))? {
        return Ok(Some(pypath::py_path(&s)));
    }
    if let Some(s) = env_nonempty("CLAUDE_PROJECT_DIR") {
        return Ok(Some(pypath::py_path(&s)));
    }
    let c = cwd_string();
    Ok(if c.is_empty() {
        None
    } else {
        Some(pypath::py_path(&c))
    })
}

/// The project (nearest folder holding a .torsyn/) the agent works in, or None.
/// The folder the tool reports wins over the hook process's own working directory.
pub fn find_root(payload: &Value) -> Result<Option<PathBuf>> {
    if let Some(s) = env_nonempty("CLAUDE_PROJECT_DIR") {
        if let Some(root) = find_project(Some(&pypath::py_path(&s))) {
            return Ok(Some(root));
        }
    }
    let s = match path_text(get(payload, "cwd"))? {
        Some(s) => s,
        None => cwd_string(),
    };
    Ok(find_project(if s.is_empty() {
        None
    } else {
        Some(Path::new(&s))
    }))
}

pub fn state_dir(root: Option<&Path>) -> PathBuf {
    match root {
        Some(r) => r.join(TORSYN_DIR),
        None => home_dir(),
    }
}

/// Defaults, then the personal config, then the project's.
pub fn load_config(root: Option<&Path>) -> Map<String, Value> {
    let mut cfg = default_config();
    let mut dirs = vec![home_dir()];
    if root.is_some() {
        dirs.push(state_dir(root));
    }
    for d in dirs {
        let path = d.join(CONFIG_FILE);
        if !path.exists() {
            continue;
        }
        if let Ok(text) = pytext::read_text(&path) {
            if let Ok(Value::Object(m)) = serde_json::from_str::<Value>(&text) {
                for (k, v) in m {
                    cfg.insert(k, v);
                }
            }
        }
    }
    cfg
}

pub fn cfg_int(cfg: &Map<String, Value>, key: &str, default: i64) -> Result<i64> {
    match cfg.get(key) {
        Some(v) => pyjson::py_int(v),
        None => Ok(default),
    }
}

pub fn cfg_float(cfg: &Map<String, Value>, key: &str, default: f64) -> Result<f64> {
    match cfg.get(key) {
        Some(v) => pyjson::py_float(v),
        None => Ok(default),
    }
}

/// Append one entry to `errors.log` in the state folder (never fails).
pub fn log_error(dir: &Path, where_: &str, detail: &str) {
    let _ = std::fs::create_dir_all(dir);
    let _ = pytext::append_text(
        &dir.join("errors.log"),
        &format!("[{}] {where_}\n{detail}\n\n", now_iso()),
    );
}

// ---------------------------------------------------------------- tool calls from any harness

/// One normalized tool call: (Bash | Write | Edit | ..., tool input).
pub type Call = (String, Value);

fn patch_file_re() -> Option<&'static Regex> {
    static RX: std::sync::OnceLock<Option<Regex>> = std::sync::OnceLock::new();
    RX.get_or_init(|| Regex::new(r"^\*\*\* (Add|Update|Delete) File: (.+?)\s*$").ok())
        .as_ref()
}

/// Normalize one harness tool call into Torsyn's (Bash / Write / Edit) calls. Codex edits files with
/// one `apply_patch` call that can touch several files; each file becomes its own Write or Edit.
pub fn tool_calls(tool: &str, tool_input: &Value) -> Vec<Call> {
    let ti = if tool_input.is_object() {
        tool_input.clone()
    } else {
        Value::Object(Map::new())
    };
    if matches!(
        tool,
        "exec_command" | "shell" | "local_shell" | "shell_command" | "PowerShell"
    ) {
        let cmd = match get(&ti, "command") {
            Some(c) => c.clone(),
            None => get(&ti, "cmd")
                .cloned()
                .unwrap_or(Value::String(String::new())),
        };
        let text = match &cmd {
            Value::Array(a) => a.iter().map(py_str).collect::<Vec<_>>().join(" "),
            other => pyjson::str_or_empty(Some(other)),
        };
        return vec![(
            "Bash".into(),
            pyjson::obj([("command", Value::String(text))]),
        )];
    }
    if tool != "apply_patch" {
        return vec![(tool.to_string(), ti)];
    }
    let patch = ["command", "input", "patch"]
        .iter()
        .find_map(|k| pyjson::get_truthy(&ti, k))
        .map(py_str)
        .unwrap_or_default();
    let mut calls: Vec<Call> = Vec::new();
    let mut cur: Option<(String, String)> = None;
    let mut added: Vec<String> = Vec::new();
    let mut removed: Vec<String> = Vec::new();
    let flush = |calls: &mut Vec<Call>,
                 cur: &Option<(String, String)>,
                 added: &[String],
                 removed: &[String]| {
        if let Some((kind, path)) = cur {
            if kind == "Add" {
                calls.push((
                    "Write".into(),
                    pyjson::obj([
                        ("file_path", Value::String(path.clone())),
                        ("content", Value::String(added.join("\n"))),
                    ]),
                ));
            } else {
                calls.push((
                    "Edit".into(),
                    pyjson::obj([
                        ("file_path", Value::String(path.clone())),
                        ("old_string", Value::String(removed.join("\n"))),
                        ("new_string", Value::String(added.join("\n"))),
                    ]),
                ));
            }
        }
    };
    for line in pytext::splitlines(&patch) {
        let caps = patch_file_re().and_then(|re| re.captures(&line).ok().flatten());
        if let Some(c) = caps {
            flush(&mut calls, &cur, &added, &removed);
            let kind = c.get(1).map(|m| m.as_str().to_string()).unwrap_or_default();
            let path = c.get(2).map(|m| m.as_str().to_string()).unwrap_or_default();
            cur = Some((kind, path));
            added.clear();
            removed.clear();
        } else if cur.is_some() && line.starts_with('+') {
            added.push(line[1..].to_string());
        } else if cur.is_some() && line.starts_with('-') {
            removed.push(line[1..].to_string());
        }
    }
    flush(&mut calls, &cur, &added, &removed);
    if calls.is_empty() {
        return vec![(
            "Edit".into(),
            pyjson::obj([
                ("file_path", Value::String(String::new())),
                ("old_string", Value::String(String::new())),
                ("new_string", Value::String(patch)),
            ]),
        )];
    }
    calls
}

// ---------------------------------------------------------------- PreToolUse

fn is_proposal_file(tool_input: &Value) -> bool {
    let fp = pyjson::str_or_empty(get(tool_input, "file_path")).replace('\\', "/");
    let parts: Vec<&str> = fp.rsplitn(3, '/').collect();
    // rsplitn yields from the right: [last, second-to-last, rest]
    parts.len() >= 2
        && parts[1] == TORSYN_DIR
        && parts[0].starts_with("proposal")
        && fp.ends_with(".json")
}

/// A built-in guard step that runs before the lesson checks: given the normalized calls, it may return
/// the hook's whole output (for example a deny). Empty in 1.0; the guard crate plugs in here.
pub type GuardStep = fn(&[Call]) -> Option<Value>;

/// The guard steps run on every PreToolUse, in order, before the lessons' checks.
pub const GUARD_STEPS: &[GuardStep] = &[];

pub fn pre_tool_use(payload: &Value, root: Option<&Path>) -> Result<Option<Value>> {
    pre_tool_use_with(payload, root, GUARD_STEPS)
}

pub fn pre_tool_use_with(
    payload: &Value,
    root: Option<&Path>,
    guards: &[GuardStep],
) -> Result<Option<Value>> {
    let raw_tool_v = get(payload, "tool_name")
        .cloned()
        .unwrap_or(Value::String(String::new()));
    let raw_tool = raw_tool_v.as_str().unwrap_or("").to_string();
    let raw_input = get(payload, "tool_input")
        .filter(|v| truthy(v))
        .cloned()
        .unwrap_or(Value::Object(Map::new()));
    let calls: Vec<Call> = tool_calls(&raw_tool, &raw_input)
        .into_iter()
        .filter(|(_, ti)| !is_proposal_file(ti))
        .collect();
    if calls.is_empty() {
        return Ok(None); // the agent is recording a rule; its example cases must not trip existing rules
    }
    for guard in guards {
        if let Some(out) = guard(&calls) {
            return Ok(Some(out));
        }
    }
    let cfg = load_config(root);
    let cwd = work_dir(payload)?.unwrap_or_else(|| PathBuf::from("."));
    let mut ask: Option<String> = None;
    let mut guard_deny: Option<String> = None;
    if let Some(g) = immune::gate(&raw_tool, &raw_input, &calls, &cwd, root, &cfg) {
        let (kind, reason, rule) = match g {
            immune::Gate::Deny { reason, rule } => ("deny", reason, rule),
            immune::Gate::Ask { reason, rule } => ("ask", reason, rule),
        };
        let mem = Memory::new(root);
        let detail = pytext::take(&pyjson::dumps(&raw_input), 500).to_string();
        if let Err(e) = mem.log(&format!("guard:{rule}"), &raw_tool, kind, &detail) {
            log_error(&mem.dir, "hook pre-tool-use (event log)", &e.qualified());
        }
        if kind == "deny" {
            guard_deny = Some(reason); // shown with any lesson it breaks, below
        } else {
            ask = Some(reason); // a lesson that blocks still wins below
        }
    }
    let lib = match Library::view(root) {
        Ok(lib) => lib,
        Err(e) => match guard_deny {
            // the guard does not depend on the lessons: a broken library never lets `rm -rf ~` through
            Some(reason) => {
                log_error(
                    &state_dir(root),
                    "hook pre-tool-use (library)",
                    &e.qualified(),
                );
                return Ok(Some(immune::decision("deny", &reason)));
            }
            None => return Err(e),
        },
    };
    let mut blocks: Vec<String> = Vec::new();
    let mut warns: Vec<String> = Vec::new();
    let mut fired: Vec<(String, &'static str)> = Vec::new();
    for rule in lib.enforced() {
        let spec = rule.check.clone().unwrap_or(Value::Object(Map::new()));
        for (tool, tool_input) in &calls {
            let Ok(result) = checks::evaluate(&spec, tool, tool_input) else {
                continue; // a broken check never blocks ("unknown" is not a violation)
            };
            if result != checks::VIOLATE {
                continue;
            }
            let msg = get(&spec, "message")
                .filter(|m| truthy(m))
                .map(py_str)
                .unwrap_or_default();
            let mut line = format!("[{}] {}", rule.id, rule.requirement);
            if !msg.is_empty() && !rule.requirement.contains(&msg) {
                line.push(' ');
                line.push_str(&msg);
            }
            let block = rule.mode == "block";
            if block {
                blocks.push(line);
            } else {
                warns.push(line);
            }
            fired.push((rule.id.clone(), if block { "deny" } else { "warn" }));
            break;
        }
    }

    if !fired.is_empty() {
        let mem = Memory::new(root);
        let detail = pytext::take(&pyjson::dumps(&raw_input), 500).to_string();
        let tool_shown = match &raw_tool_v {
            Value::String(s) => s.clone(),
            other => py_str(other),
        };
        for (rid, decision) in &fired {
            if let Err(e) = mem.log(rid, &tool_shown, decision, &detail) {
                log_error(&mem.dir, "hook pre-tool-use (event log)", &e.qualified());
            }
        }
        let ids: Vec<String> = fired.iter().map(|(r, _)| r.clone()).collect();
        if let Err(e) = mem.mark_used(&ids) {
            log_error(&mem.dir, "hook pre-tool-use (usage)", &e.qualified());
        }
    }

    if !blocks.is_empty() {
        let mut reason = format!(
            "Blocked by Torsyn: this repeats a mistake that was already corrected.\n{}\nDo it the corrected way. If \
             you believe the rule is wrong here, explain why to the user instead of working around it; if the user \
             agrees, change it with torsyn_record (supersede) or torsyn_retire.",
            blocks.join("\n")
        );
        if let Some(g) = &guard_deny {
            reason.push('\n');
            reason.push_str(g);
        }
        return Ok(Some(pyjson::obj([(
            "hookSpecificOutput",
            pyjson::obj([
                ("hookEventName", Value::String("PreToolUse".into())),
                ("permissionDecision", Value::String("deny".into())),
                ("permissionDecisionReason", Value::String(reason)),
            ]),
        )])));
    }
    if let Some(reason) = guard_deny {
        return Ok(Some(immune::decision("deny", &reason)));
    }
    let mut notes: Vec<String> = Vec::new();
    if !warns.is_empty() {
        notes.push(format!(
            "Torsyn warning (lessons this call may break):\n{}",
            warns.join("\n")
        ));
    }
    let exclude: HashSet<String> = fired.iter().map(|(r, _)| r.clone()).collect();
    let lessons = just_in_time(payload, root, &lib, &calls, exclude)?;
    if !lessons.is_empty() {
        notes.push(lessons);
    }
    if let Some(reason) = ask {
        let mut out = immune::decision("ask", &reason);
        if !notes.is_empty() {
            if let Some(Value::Object(h)) = out.get_mut("hookSpecificOutput") {
                h.insert(
                    "additionalContext".into(),
                    Value::String(notes.join("\n\n")),
                );
            }
        }
        return Ok(Some(out));
    }
    if !notes.is_empty() {
        return Ok(Some(pyjson::obj([(
            "hookSpecificOutput",
            pyjson::obj([
                ("hookEventName", Value::String("PreToolUse".into())),
                ("additionalContext", Value::String(notes.join("\n\n"))),
            ]),
        )])));
    }
    Ok(None)
}

fn session_id(payload: &Value) -> Option<String> {
    pyjson::get_truthy(payload, "session_id").map(py_str)
}

/// Lessons that matter for THIS file or command, shown once per session right before the action.
pub fn just_in_time(
    payload: &Value,
    root: Option<&Path>,
    lib: &Library,
    calls: &[Call],
    exclude: HashSet<String>,
) -> Result<String> {
    let cfg = load_config(root);
    let sid = session_id(payload);
    // enforced rules speak for themselves when violated; don't remind about them on every call
    let mut exclude = exclude;
    exclude.extend(lib.enforced().iter().map(|r| r.id.clone()));
    let k = cfg_int(&cfg, "tool_inject_k", 2)?;
    let mem = Memory::new(root);
    // the state is read at most once, and only when something matches
    let mut st: Option<State> = None;
    let mut hits: Vec<Hit> = Vec::new();
    for (tool, tool_input) in calls {
        let kk = k.max(0) as usize;
        for h in mem.tool_hits(lib, tool, tool_input, kk, sid.as_deref(), &exclude, &mut st) {
            if (hits.len() as i64) < k && !hits.iter().any(|x| x.rule.id == h.rule.id) {
                hits.push(h);
            }
        }
    }
    let mut parts: Vec<String> = Vec::new();
    let hit_ids: Vec<String> = hits.iter().map(|h| h.rule.id.clone()).collect();
    if !hits.is_empty() {
        let lines: Vec<String> = hits
            .iter()
            .map(|h| format!("- {} ({})", h.rule.requirement, h.why))
            .collect();
        let what = if calls[0].0 == "Bash" {
            "command"
        } else {
            "file"
        };
        parts.push(format!(
            "Torsyn: lessons for this {what}:\n{}",
            lines.join("\n")
        ));
    }
    let (notes, area_ids) = area_notes(
        &mem,
        lib,
        calls,
        sid.as_deref(),
        (k.max(0) as usize).saturating_sub(hits.len()),
        &mut st,
    );
    parts.extend(notes);
    // one state write for everything this call showed
    if let Err(e) = mem.mark_tool_shown(sid.as_deref(), &hit_ids, &area_ids) {
        log_error(&mem.dir, "hook pre-tool-use (shown marks)", &e.qualified());
    }
    if parts.is_empty() {
        return Ok(String::new());
    }
    Ok(format!("{}\n{PRECEDENCE}", parts.join("\n")))
}

/// What the areas (concepts) the calls' files lie in add, within `left` items: the lesson hits took
/// their share of `tool_inject_k` first, then failed attempts fill what is left, then concept lines.
/// Returns the notes and the ids they show; the caller marks those seen, so one held back by the cap
/// can come on a later call, and a concept line shows once per session. Only the concepts' globs are
/// matched against the paths (no search, no graph), and the state is read only when a concept matches.
fn area_notes(
    mem: &Memory,
    lib: &Library,
    calls: &[Call],
    sid: Option<&str>,
    left: usize,
    st: &mut Option<State>,
) -> (Vec<String>, Vec<String>) {
    if left == 0 {
        return (Vec::new(), Vec::new());
    }
    let paths: Vec<String> = calls
        .iter()
        .filter(|(tool, _)| tool != "Bash" && TOOL_RECALL_TOOLS.contains(&tool.as_str()))
        .filter_map(|(_, ti)| {
            ["file_path", "path", "notebook_path"]
                .iter()
                .find_map(|key| pyjson::get_truthy(ti, key))
                .map(py_str)
        })
        .collect();
    if paths.is_empty() {
        return (Vec::new(), Vec::new());
    }
    let hit: Vec<Area> = Area::all(lib)
        .into_iter()
        .filter(|a| paths.iter().any(|p| a.covers_path(p)))
        .collect();
    let live = lib.live();
    // failed attempts whose own triggers name one of the files, in an area or not
    let named: Vec<&Rule> = live
        .iter()
        .copied()
        .filter(|r| areamap::is_failed_attempt(r))
        .filter(|r| {
            let globs: Vec<String> = r
                .trigger_list("paths")
                .iter()
                .map(py_str)
                .filter(|g| !g.trim().is_empty())
                .collect();
            !globs.is_empty() && paths.iter().any(|p| checks::path_matches(p, &globs))
        })
        .collect();
    if hit.is_empty() && named.is_empty() {
        return (Vec::new(), Vec::new());
    }
    let st: &State = st.get_or_insert_with(|| Store::new(&mem.dir).load());
    let seen = sid.and_then(|s| st.seen.get(s));
    let was_seen = |id: &str| seen.is_some_and(|m| m.contains_key(id));
    let areas: Vec<&Area> = hit.iter().filter(|a| !was_seen(&a.concept.id)).collect();
    let members: Vec<Vec<&Rule>> = areas
        .iter()
        .map(|a| live.iter().copied().filter(|r| a.holds(r)).collect())
        .collect();
    // failed attempts of every unseen area, most important and newest first
    let mut failed: Vec<&Rule> = Vec::new();
    for r in named
        .iter()
        .copied()
        .chain(members.iter().flatten().copied())
    {
        if areamap::is_failed_attempt(r) && !was_seen(&r.id) && !failed.iter().any(|f| f.id == r.id)
        {
            failed.push(r);
        }
    }
    failed.sort_by(|a, b| {
        b.importance_f64()
            .total_cmp(&a.importance_f64())
            .then_with(|| b.updated_at.cmp(&a.updated_at))
            .then_with(|| a.id.cmp(&b.id))
    });
    failed.truncate(left);
    let concepts = areas.len().min(left - failed.len());
    let mut shown: Vec<String> = failed.iter().map(|r| r.id.clone()).collect();
    let mut notes = Vec::new();
    if !failed.is_empty() {
        let lines: Vec<String> = failed.iter().map(|r| areamap::attempt_line(r)).collect();
        notes.push(format!(
            "Torsyn: tried before on this file:\n{}",
            lines.join("\n")
        ));
    }
    for (area, m) in areas.iter().zip(&members).take(concepts) {
        notes.push(format!(
            "Torsyn: this file is in a known area: {}",
            area.line(m)
        ));
        shown.push(area.concept.id.clone());
    }
    (notes, shown)
}

// ---------------------------------------------------------------- UserPromptSubmit

pub const REMINDER: &str =
    "Torsyn: if this message corrects you or teaches something lasting (a rule, convention, \
preference or fact), record it with the torsyn_record tool after handling it.";

/// The reminder when the crew is on: sizing first (hooks beat prose: a per-prompt hint got skills loaded
/// in 58 of 60 sessions against 0 of 60 without it).
pub const CREW_REMINDER: &str = "Torsyn: size this request (crew 0-3) and work at that size; try before calling anything impossible (research playbook). If it corrects you or teaches something lasting, record it with torsyn_record after handling it.";

/// The agent judges whether the message is a lesson; this only keeps the habit alive in long sessions.
pub fn user_prompt_submit(payload: &Value, root: Option<&Path>) -> Result<Option<Value>> {
    let prompt = pyjson::str_or_empty(get(payload, "prompt"));
    if pytext::strip(&prompt).is_empty() {
        return Ok(None);
    }
    let cfg = load_config(root);
    if !cfg.get("remind").map(truthy).unwrap_or(true) {
        return Ok(None);
    }
    let text = if cfg.get("crew").map(truthy).unwrap_or(true) {
        CREW_REMINDER
    } else {
        REMINDER
    };
    Ok(Some(pyjson::obj([(
        "hookSpecificOutput",
        pyjson::obj([
            ("hookEventName", Value::String("UserPromptSubmit".into())),
            ("additionalContext", Value::String(text.into())),
        ]),
    )])))
}

// ---------------------------------------------------------------- SessionStart

pub const HOW_TO_RECORD: &str = "When the user corrects you, states a rule, convention or preference, or asks you to \
remember something lasting, record it with the torsyn_record tool after handling their request; one-off instructions \
('for now', 'this time') are not lessons. Lessons about this project go to the project (shared with the team); the \
user's own preferences for all projects take scope \"personal\". Knowledge about the code is kind \"fact\"; a choice \
and why it was made is kind \"decision\"; something that only holds for a while takes \"until\". To change or drop a \
lesson, use its id (torsyn_record supersede, torsyn_retire).";

/// New, resumed, cleared or compacted context: show the agent every lesson and reset the
/// once-per-session reminders.
pub fn session_start(payload: &Value, root: Option<&Path>) -> Result<Option<Value>> {
    let cfg = load_config(root);
    let lib = Library::view(root)?;
    let mem = Memory::new(root);
    if let Err(e) = mem.reset_session(session_id(payload).as_deref()) {
        log_error(&mem.dir, "hook session-start (seen marks)", &e.qualified());
    }
    if let Err(e) = mem.prune(&lib, mem.hot_max()) {
        log_error(&mem.dir, "hook session-start (prune)", &e.qualified());
    }
    let index_chars = cfg_int(&cfg, "index_chars", 4000)?;
    let (mut lines, mut omitted) =
        mem.profile(&lib, index_chars, cfg_float(&cfg, "stale_days", 180.0)?);
    let st = Store::new(&mem.dir).load();
    let budget = index_chars.max(0) as usize;
    if omitted > 0 {
        // the flat index does not fit: the area map takes its place (open conflicts included)
        (lines, omitted) = areamap::render(&lib, &st, budget);
    } else {
        // the newest open conflicts, in what the budget has left
        let mut used: usize = lines.iter().map(|l| pytext::len(l) + 1).sum();
        for line in areamap::conflict_lines(&lib, &st) {
            let cost = pytext::len(&line) + 1;
            if used + cost <= budget {
                lines.push(line);
                used += cost;
            }
        }
    }
    // attempts and concepts are graph nodes, not lessons: they never count here
    let live: Vec<_> = lib
        .live()
        .into_iter()
        .filter(|r| r.kind != "attempt" && r.kind != "concept")
        .collect();
    let n_personal = live.iter().filter(|r| r.scope == PERSONAL).count();
    let mut out = vec![format!(
        "Torsyn is on: {} project lessons, {n_personal} personal, {} enforced (a tool call that breaks an enforced \
         one is blocked).",
        live.len() - n_personal,
        lib.enforced().len()
    )];
    if !lines.is_empty() {
        out.push(format!(
            "Follow these; judge for yourself which apply to the task. {PRECEDENCE}"
        ));
        out.extend(lines);
    }
    if omitted > 0 {
        out.push(format!(
            "{omitted} more lessons are not listed: use torsyn_search with the topic when one might apply."
        ));
    }
    out.push(HOW_TO_RECORD.into());
    if let Some(dir) = immune::frozen_to(root) {
        out.push(format!(
            "Edits are frozen to {}: Torsyn blocks writes outside it until the user runs `torsyn unfreeze`.",
            pypath::as_posix(&dir)
        ));
    }
    if cfg.get("crew").map(truthy).unwrap_or(true) {
        out.push(crew::card(root));
    }
    if let Some(root) = root {
        let sid = session_id(payload);
        if let Err(e) = track_session(payload, root, sid.as_deref()) {
            log_error(
                &mem.dir,
                "hook session-start (digest entry)",
                &e.qualified(),
            );
        }
        out.extend(catch_up_lines(root, sid.as_deref(), &cfg));
    }
    lean::prune();
    if let Some(wd) = work_dir(payload)? {
        out.push(format!(
            "Pass project_dir \"{}\" to Torsyn tools.",
            pypath::as_posix(&wd)
        ));
    }
    Ok(Some(pyjson::obj([(
        "hookSpecificOutput",
        pyjson::obj([
            ("hookEventName", Value::String("SessionStart".into())),
            ("additionalContext", Value::String(out.join("\n"))),
        ]),
    )])))
}

// ---------------------------------------------------------------- Stop and catch-up

/// Most sessions session start asks about.
const CATCH_UP_MAX: usize = 3;
/// Tool calls of any kind that always count as real work.
const ANY_CALL_THRESHOLD: u32 = 30;

fn real_work(d: &Digest, min_tools: i64) -> bool {
    (i64::from(d.tools) >= min_tools && d.edits + d.failures >= 1) || d.tools >= ANY_CALL_THRESHOLD
}

fn librarian_request(session: &str) -> String {
    format!(
        "start torsyn-librarian for session {session} (in the background where supported), then finish."
    )
}

/// Create or refresh the session's digest entry: the transcript path (from the payload, or the Codex
/// rollout found by session id) and the agent. The offset is never advanced here.
fn track_session(payload: &Value, root: &Path, sid: Option<&str>) -> Result<Option<Digest>> {
    let Some(sid) = sid else { return Ok(None) };
    let given = path_text(get(payload, "transcript_path")).unwrap_or(None);
    let path = match given {
        Some(p) => PathBuf::from(p),
        None => match transcript::codex_rollout(sid) {
            Some(p) => p,
            None => return Ok(None),
        },
    };
    let text = pypath::display(&path);
    let norm = text.replace('\\', "/");
    let agent = if norm.contains("/.codex/") || norm.contains("/rollout-") {
        "codex"
    } else {
        "claude"
    };
    let store = Store::new(&state_dir(Some(root)));
    let mut out = None;
    store.update(|s| {
        let d = s.digests.entry(sid.to_string()).or_default();
        d.transcript = text;
        d.agent = agent.into();
        d.updated = now_iso();
        out = Some(d.clone());
    })?;
    Ok(out)
}

/// Pending sessions other than `current` that passed the gate, or were asked for and never finished, oldest
/// first, at most three; one line each.
fn catch_up_lines(root: &Path, current: Option<&str>, cfg: &Map<String, Value>) -> Vec<String> {
    if !cfg.get("librarian").map(truthy).unwrap_or(true) {
        return Vec::new();
    }
    let min_tools = cfg_int(cfg, "librarian_min_tools", 8).unwrap_or(8);
    let state = Store::new(&state_dir(Some(root))).load();
    let mut pending: Vec<(&String, &Digest)> = state
        .digests
        .iter()
        .filter(|(sid, d)| {
            Some(sid.as_str()) != current
                && (real_work(d, min_tools) || d.asked > d.offset)
                && std::fs::metadata(&d.transcript).is_ok_and(|m| m.len() != d.offset)
        })
        .collect();
    pending.sort_by(|a, b| a.1.updated.cmp(&b.1.updated).then_with(|| a.0.cmp(b.0)));
    pending
        .iter()
        .take(CATCH_UP_MAX)
        .map(|(sid, _)| {
            format!(
                "Torsyn: an earlier session was never digested: {}",
                librarian_request(sid)
            )
        })
        .collect()
}

/// Stop: after real work, ask once for the librarian. Counters come from the transcript past the digest
/// offset, or past the last ask when that is later: an ask is recorded with the transcript length and
/// fresh counters, so later turns stay quiet until new real work (a request still running, or one that
/// failed, is not asked again on every turn). The offset itself only moves when the librarian finishes
/// an episode.
pub fn stop(payload: &Value, root: Option<&Path>) -> Result<Option<Value>> {
    if get(payload, "stop_hook_active").is_some_and(truthy) {
        return Ok(None);
    }
    let Some(root) = root else { return Ok(None) };
    let cfg = load_config(Some(root));
    if !cfg.get("librarian").map(truthy).unwrap_or(true) {
        return Ok(None);
    }
    let sid = session_id(payload);
    let Some(sid) = sid else { return Ok(None) };
    let Some(d) = track_session(payload, root, Some(&sid))? else {
        return Ok(None);
    };
    let read = transcript::read_from(
        Path::new(&d.transcript),
        d.offset.max(d.asked),
        transcript::MAX_BYTES,
        &d.agent,
    )?;
    let (mut tools, mut edits, mut failures) = (0u32, 0u32, 0u32);
    for it in &read.items {
        match it {
            Item::Call { .. } => tools += 1,
            Item::Edit { .. } => edits += 1,
            Item::Failed { .. } => failures += 1,
            _ => {}
        }
    }
    let mut counted = d.clone();
    counted.tools = tools;
    counted.edits = edits;
    counted.failures = failures;
    let ask = real_work(&counted, cfg_int(&cfg, "librarian_min_tools", 8)?);
    Store::new(&state_dir(Some(root))).update(|s| {
        if let Some(e) = s.digests.get_mut(&sid) {
            (e.tools, e.edits, e.failures) = (tools, edits, failures);
            if read.reset {
                (e.offset, e.asked) = (0, 0);
            }
            if ask {
                // the request is out: count again from here
                e.asked = read.end;
                (e.tools, e.edits, e.failures) = (0, 0, 0);
            }
        }
    })?;
    if !ask {
        return Ok(None);
    }
    Ok(Some(pyjson::obj([
        ("decision", Value::String("block".into())),
        (
            "reason",
            Value::String(format!("Torsyn: {}", librarian_request(&sid))),
        ),
    ])))
}

// ---------------------------------------------------------------- PostToolUse

/// Shorten long Bash/PowerShell output (Claude Code). The original stays retrievable with torsyn_output.
pub fn post_tool_use(payload: &Value, root: Option<&Path>) -> Result<Option<Value>> {
    Ok(lean::post_tool_use(payload, &load_config(root)))
}

pub const EVENTS: [&str; 5] = [
    "pre-tool-use",
    "user-prompt-submit",
    "session-start",
    "post-tool-use",
    "stop",
];

/// One hook: the payload and the project root in, the hook's output (None: print nothing) out.
pub type Handler = fn(&Value, Option<&Path>) -> Result<Option<Value>>;

fn handler(event: &str) -> Option<Handler> {
    match event {
        "pre-tool-use" => Some(pre_tool_use),
        "user-prompt-submit" => Some(user_prompt_submit),
        "session-start" => Some(session_start),
        "post-tool-use" => Some(post_tool_use),
        "stop" => Some(stop),
        _ => None,
    }
}

/// The hook's stdout for one payload (None: print nothing). Errors are the caller's to log.
pub fn handle(event: &str, raw: &str, root_out: &mut Option<PathBuf>) -> Result<Option<String>> {
    let text = if raw.is_empty() { "{}" } else { raw };
    let payload: Value = serde_json::from_str(text.trim_start_matches('\u{feff}'))?;
    if !payload.is_object() {
        return Ok(None);
    }
    let root = find_root(&payload)?;
    *root_out = root.clone();
    let Some(h) = handler(event) else {
        return Ok(None);
    };
    Ok(h(&payload, root.as_deref())?.map(|v| pyjson::dumps(&v)))
}

fn panic_text(p: &Box<dyn std::any::Any + Send>) -> String {
    if let Some(s) = p.downcast_ref::<&str>() {
        s.to_string()
    } else if let Some(s) = p.downcast_ref::<String>() {
        s.clone()
    } else {
        "panic".into()
    }
}

/// Entry point of `torsyn hook <event>`: reads stdin, writes the hook's JSON, always exits 0 (fail open).
pub fn run(event: &str, stdin_text: Option<&str>) -> i32 {
    if env_nonempty(DISABLE_ENV).is_some() {
        return 0; // inside Torsyn's own child process: never recurse
    }
    let raw = match stdin_text {
        Some(t) => t.to_string(),
        None => {
            let mut buf = Vec::new();
            let _ = std::io::stdin().read_to_end(&mut buf);
            String::from_utf8_lossy(&buf).into_owned()
        }
    };
    let mut root: Option<PathBuf> = None;
    let prev_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        handle(event, &raw, &mut root)
    }));
    std::panic::set_hook(prev_hook);
    let where_ = format!("hook {event}");
    match res {
        Ok(Ok(Some(out))) => {
            let mut so = std::io::stdout();
            let _ = so.write_all(out.as_bytes());
            let _ = so.flush();
        }
        Ok(Ok(None)) => {}
        Ok(Err(e)) => log_error(&state_dir(root.as_deref()), &where_, &e.qualified()),
        Err(p) => log_error(
            &state_dir(root.as_deref()),
            &where_,
            &format!("panic: {}", panic_text(&p)),
        ),
    }
    0
}
