//! `torsyn init`: create .torsyn/, register the MCP server and wire the hooks into Claude Code (idempotent).
//!
//! * .mcp.json: the `torsyn` MCP server the chat agent uses to record and find lessons.
//! * .claude/settings(.local).json: the hooks, plus approval of that server and its tools, so recording a
//!   lesson never stops the agent with a permission prompt (the tools only touch .torsyn/).

use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use crate::error::{Error, Result};
use crate::library::{Library, GITIGNORE, TORSYN_DIR};
use crate::pyjson;
use crate::pypath;
use crate::pytext;

/// The v0.5 (Python) hook command marker; entries holding it are recognized as Torsyn's.
pub const MARKER: &str = "-m torsyn hook";
/// The shared (portable) command: `torsyn` on PATH.
pub const SHARED_PROGRAM: &str = "torsyn";

/// event -> (torsyn hook argument, Claude Code matcher), in settings order.
pub const EVENTS: [(&str, &str, Option<&str>); 5] = [
    (
        "PreToolUse",
        "pre-tool-use",
        Some(crate::setup::CLAUDE_TOOL_MATCHER),
    ),
    ("PostToolUse", "post-tool-use", Some("Bash|PowerShell")),
    ("UserPromptSubmit", "user-prompt-submit", None),
    ("SessionStart", "session-start", None),
    ("Stop", "stop", None),
];

pub const SERVER: &str = "torsyn";
pub const TOOL_PERMISSION: &str = "mcp__torsyn";

/// The full path of the running torsyn executable (the command hooks and the MCP server run).
pub fn current_exe() -> String {
    std::env::current_exe()
        .map(|p| pypath::display(&pypath::strip_verbatim(p)))
        .unwrap_or_else(|_| SHARED_PROGRAM.to_string())
}

/// `"<exe>" hook <event>`.
pub fn hook_command(exe: &str, event_arg: &str) -> String {
    format!("\"{exe}\" hook {event_arg}")
}

/// A hook command Torsyn wrote: the v0.5 `python -m torsyn hook ...`, or a program named torsyn
/// (torsyn.exe), quoted or not, followed by ` hook `.
pub fn is_ours(command: &str) -> bool {
    if command.contains(MARKER) {
        return true;
    }
    let t = command.trim_start();
    let (program, rest) = if let Some(stripped) = t.strip_prefix('"') {
        match stripped.find('"') {
            Some(end) => (&stripped[..end], &stripped[end + 1..]),
            None => return false,
        }
    } else {
        match t.find(char::is_whitespace) {
            Some(end) => (&t[..end], &t[end..]),
            None => (t, ""),
        }
    };
    let name = program
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("")
        .to_lowercase();
    (name == "torsyn" || name == "torsyn.exe") && rest.starts_with(" hook ")
}

/// Any Torsyn hook command anywhere in this JSON value (strings under a "command" key).
pub fn value_has_ours(v: &Value) -> bool {
    match v {
        Value::Object(m) => m.iter().any(|(k, x)| match x {
            Value::String(s) if k == "command" => is_ours(s),
            other => value_has_ours(other),
        }),
        Value::Array(a) => a.iter().any(value_has_ours),
        _ => false,
    }
}

/// The hook entries of one event without Torsyn's hooks (entries left empty are dropped).
pub fn strip_ours(entries: &Value) -> Result<Vec<Value>> {
    let list = match entries {
        Value::Array(a) => a,
        Value::Null => return Ok(Vec::new()),
        other => {
            return Err(Error::type_error(format!(
                "'{}' object is not iterable",
                pyjson::type_name(other)
            )));
        }
    };
    let mut kept = Vec::new();
    for entry in list {
        let Value::Object(e) = entry else {
            return Err(Error::new(
                "AttributeError",
                format!(
                    "'{}' object has no attribute 'get'",
                    pyjson::type_name(entry)
                ),
            ));
        };
        let hooks: Vec<Value> = match e.get("hooks") {
            Some(Value::Array(hs)) => hs
                .iter()
                .filter(|h| {
                    let cmd = h.get("command").map(pyjson::py_str).unwrap_or_default();
                    !is_ours(&cmd)
                })
                .cloned()
                .collect(),
            None => Vec::new(),
            Some(_) => Vec::new(),
        };
        if !hooks.is_empty() {
            let mut ne = e.clone();
            ne.insert("hooks".into(), Value::Array(hooks));
            kept.push(Value::Object(ne));
        }
    }
    Ok(kept)
}

pub fn settings_path(root: &Path, shared: bool) -> PathBuf {
    root.join(".claude").join(if shared {
        "settings.json"
    } else {
        "settings.local.json"
    })
}

fn read(path: &Path) -> Result<Map<String, Value>> {
    if !path.exists() {
        return Ok(Map::new());
    }
    let text = pytext::read_text(path)?;
    let text = pytext::strip(&text);
    if text.is_empty() {
        return Ok(Map::new());
    }
    match serde_json::from_str::<Value>(text)? {
        Value::Object(m) => Ok(m),
        other => Err(Error::new(
            "AttributeError",
            format!(
                "'{}' object has no attribute 'setdefault'",
                pyjson::type_name(&other)
            ),
        )),
    }
}

/// `json.dumps(data, indent=2) + "\n"`, written with the platform's newlines (as Python's write_text).
pub fn write_json(path: &Path, data: &Map<String, Value>) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let text = pyjson::dumps_opts(&Value::Object(data.clone()), Some(2), true, false) + "\n";
    pytext::write_text(path, &text)?;
    Ok(())
}

/// `data.setdefault(key, default)` for an object member that must be an object.
pub fn obj_entry<'a>(
    data: &'a mut Map<String, Value>,
    key: &str,
) -> Result<&'a mut Map<String, Value>> {
    let v = data
        .entry(key.to_string())
        .or_insert_with(|| Value::Object(Map::new()));
    match v {
        Value::Object(m) => Ok(m),
        other => Err(Error::new(
            "AttributeError",
            format!(
                "'{}' object has no attribute 'setdefault'",
                pyjson::type_name(other)
            ),
        )),
    }
}

/// `data.setdefault(key, [])` for an object member that must be a list.
pub fn list_entry<'a>(data: &'a mut Map<String, Value>, key: &str) -> Result<&'a mut Vec<Value>> {
    let v = data
        .entry(key.to_string())
        .or_insert_with(|| Value::Array(Vec::new()));
    match v {
        Value::Array(a) => Ok(a),
        other => Err(Error::new(
            "AttributeError",
            format!(
                "'{}' object has no attribute 'append'",
                pyjson::type_name(other)
            ),
        )),
    }
}

fn mcp_path(root: &Path) -> PathBuf {
    root.join(".mcp.json")
}

/// The program hooks and the MCP server run: the full path of this executable, or `torsyn` when shared.
fn program(shared: bool, exe: &str) -> String {
    if shared {
        SHARED_PROGRAM.to_string()
    } else {
        exe.to_string()
    }
}

fn command(event_arg: &str, shared: bool, exe: &str) -> String {
    if shared {
        format!("{SHARED_PROGRAM} hook {event_arg}")
    } else {
        hook_command(exe, event_arg)
    }
}

pub fn install_mcp(root: &Path, shared: bool, exe: &str) -> Result<PathBuf> {
    let path = mcp_path(root);
    let mut data = read(&path)?;
    let servers = obj_entry(&mut data, "mcpServers")?;
    servers.insert(
        SERVER.into(),
        pyjson::obj([
            ("type", Value::String("stdio".into())),
            ("command", Value::String(program(shared, exe))),
            ("args", Value::Array(vec![Value::String("mcp".into())])),
        ]),
    );
    write_json(&path, &data)?;
    Ok(path)
}

fn approve(data: &mut Map<String, Value>) -> Result<()> {
    let enabled = list_entry(data, "enabledMcpjsonServers")?;
    if !enabled.iter().any(|v| v == SERVER) {
        enabled.push(Value::String(SERVER.into()));
    }
    let perms = obj_entry(data, "permissions")?;
    let allow = list_entry(perms, "allow")?;
    if !allow.iter().any(|v| v == TOOL_PERMISSION) {
        allow.push(Value::String(TOOL_PERMISSION.into()));
    }
    Ok(())
}

fn unapprove(data: &mut Map<String, Value>) {
    if let Some(Value::Array(enabled)) = data.get_mut("enabledMcpjsonServers") {
        if let Some(i) = enabled.iter().position(|v| v == SERVER) {
            enabled.remove(i);
            if enabled.is_empty() {
                data.shift_remove("enabledMcpjsonServers");
            }
        }
    }
    let mut drop_perms = false;
    if let Some(Value::Object(perms)) = data.get_mut("permissions") {
        if let Some(Value::Array(allow)) = perms.get_mut("allow") {
            if let Some(i) = allow.iter().position(|v| v == TOOL_PERMISSION) {
                allow.remove(i);
                if allow.is_empty() {
                    perms.shift_remove("allow");
                }
                drop_perms = perms.is_empty();
            }
        }
    }
    if drop_perms {
        data.shift_remove("permissions");
    }
}

pub fn install_hooks(root: &Path, shared: bool, exe: &str) -> Result<PathBuf> {
    let path = settings_path(root, shared);
    let mut data = read(&path)?;
    let hooks = obj_entry(&mut data, "hooks")?;
    for (event, arg, matcher) in EVENTS {
        let mut entries = strip_ours(hooks.get(event).unwrap_or(&Value::Null))?;
        let mut entry = Map::new();
        entry.insert(
            "hooks".into(),
            Value::Array(vec![pyjson::obj([
                ("type", Value::String("command".into())),
                ("command", Value::String(command(arg, shared, exe))),
                ("timeout", Value::from(10)),
            ])]),
        );
        if let Some(m) = matcher {
            entry.insert("matcher".into(), Value::String(m.into()));
        }
        entries.push(Value::Object(entry));
        hooks.insert(event.into(), Value::Array(entries));
    }
    approve(&mut data)?;
    write_json(&path, &data)?;
    Ok(path)
}

/// Strip Torsyn's hooks from every event of `data["hooks"]` (events left empty are dropped).
pub fn hooks_out(data: &mut Map<String, Value>) -> Result<()> {
    let drop_all;
    if let Some(hv) = data.get_mut("hooks") {
        let Value::Object(hooks) = hv else {
            return Err(Error::new(
                "AttributeError",
                format!("'{}' object has no attribute 'keys'", pyjson::type_name(hv)),
            ));
        };
        let events: Vec<String> = hooks.keys().cloned().collect();
        for event in events {
            let entries = strip_ours(hooks.get(&event).unwrap_or(&Value::Null))?;
            if entries.is_empty() {
                hooks.shift_remove(&event);
            } else {
                hooks.insert(event, Value::Array(entries));
            }
        }
        drop_all = hooks.is_empty();
    } else {
        drop_all = true;
    }
    if drop_all {
        data.shift_remove("hooks");
    }
    Ok(())
}

pub fn uninstall_hooks(root: &Path) -> Result<Vec<PathBuf>> {
    let mut changed = Vec::new();
    for shared in [false, true] {
        let path = settings_path(root, shared);
        if !path.exists() {
            continue;
        }
        let mut data = read(&path)?;
        hooks_out(&mut data)?;
        unapprove(&mut data);
        write_json(&path, &data)?;
        changed.push(path);
    }
    let mp = mcp_path(root);
    if mp.exists() {
        let mut data = read(&mp)?;
        let mut removed = false;
        let mut empty = false;
        if let Some(Value::Object(servers)) = data.get_mut("mcpServers") {
            if servers.shift_remove(SERVER).is_some_and(|v| !v.is_null()) {
                removed = true;
                empty = servers.is_empty();
            }
        }
        if removed {
            if empty {
                data.shift_remove("mcpServers");
            }
            if data.is_empty() {
                std::fs::remove_file(&mp)?;
            } else {
                write_json(&mp, &data)?;
            }
            changed.push(mp);
        }
    }
    Ok(changed)
}

/// `torsyn setup` already switched Torsyn on for every project of this user.
pub fn user_level_on(home: Option<&Path>) -> bool {
    let base = match home {
        Some(h) => h.to_path_buf(),
        None => pypath::user_home().unwrap_or_default(),
    };
    let path = base.join(".claude").join("settings.json");
    let Ok(text) = pytext::read_text(&path) else {
        return false;
    };
    if text.contains(MARKER) {
        return true;
    }
    serde_json::from_str::<Value>(pytext::strip(text.trim_start_matches('\u{feff}')))
        .map(|v| value_has_ours(&v))
        .unwrap_or(false)
}

/// Set up Torsyn in one project. `home` overrides the user's home folder, `exe` the program the hooks
/// and the MCP server run (default: this executable).
pub fn init(
    root: &Path,
    shared: bool,
    home: Option<&Path>,
    exe: Option<&str>,
) -> Result<Vec<String>> {
    let exe = exe.map(str::to_string).unwrap_or_else(current_exe);
    let root = pypath::resolve(root);
    let mut notes = Vec::new();
    let tdir = root.join(TORSYN_DIR);
    if !tdir.is_dir() {
        std::fs::create_dir(&tdir)?;
    }
    let mut lib = Library::load(&root)?;
    if !lib.path.exists() {
        lib.save()?;
        notes.push(format!(
            "created {} (commit this: it is the team's shared library)",
            pypath::relative_display(&lib.path, &root)
        ));
    }
    let gi = tdir.join(".gitignore");
    if !gi.exists() {
        pytext::write_text(&gi, GITIGNORE)?;
        notes.push(format!("created {}", pypath::relative_display(&gi, &root)));
    }
    if !shared && user_level_on(home) {
        notes.push("Torsyn is already on for all your projects (torsyn setup), so no project hooks were added".into());
        return Ok(notes);
    }
    let path = install_hooks(&root, shared, &exe)?;
    notes.push(format!(
        "hooks installed in {}",
        pypath::relative_display(&path, &root)
    ));
    let mp = install_mcp(&root, shared, &exe)?;
    notes.push(format!(
        "MCP server registered in {}{}",
        pypath::relative_display(&mp, &root),
        if shared {
            ""
        } else {
            " (uses this torsyn executable's full path; run init --shared for a portable one)"
        }
    ));
    Ok(notes)
}
