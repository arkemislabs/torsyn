//! `torsyn setup`: turn Torsyn on for every project, in every coding tool found on this computer.
//!
//! What each tool gets:
//! * Claude Code (CLI, desktop app, IDE extensions share ~/.claude): user hooks (lesson list at session start,
//!   one-line reminder, blocking before tool calls), the MCP server at user scope, and permission for its tools.
//! * Codex: the same hooks in ~/.codex/hooks.json (Codex uses Claude Code's hook format), the MCP server in
//!   ~/.codex/config.toml, and a short note in ~/.codex/AGENTS.md. Codex asks the user to trust new hooks once.
//! * OpenCode, Cursor, Gemini CLI: the MCP server, plus a short note in the tool's global instructions file
//!   where it has one. They get memory and recording; automatic blocking needs hooks they don't offer.
//!
//! Every change is idempotent and marked, so `torsyn setup --remove` takes out exactly what was added.
//! Files that can't be parsed are never rewritten: the step is reported for the user (or agent) to do.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{json, Map, Value};

use crate::crew;
use crate::error::Result;
use crate::hooks;
use crate::install::{self, list_entry, obj_entry, strip_ours, value_has_ours};
use crate::library::{find_project, home_dir, Library};
use crate::pyjson;
use crate::pypath;
use crate::pytext;

pub const SERVER: &str = "torsyn";
pub const TOOL_PERMISSION: &str = "mcp__torsyn";
pub const MD_START: &str = "<!-- torsyn:start -->";
pub const MD_END: &str = "<!-- torsyn:end -->";
pub const TOML_START: &str =
    "# >>> torsyn (added by `torsyn setup`; `torsyn setup --remove` takes it out)";
pub const TOML_END: &str = "# <<< torsyn";

pub const INSTRUCTIONS_MD: &str = "<!-- torsyn:start -->
## Torsyn: lessons from the user's corrections
- At the start of each task, if no Torsyn lesson list is in your context yet, call the `torsyn_list` tool (pass
  `project_dir`) and follow the lessons that apply. If the current code clearly contradicts one, trust the code
  and tell the user.
- When the user corrects you, states a rule, convention or preference, or asks you to remember something
  lasting, record it with `torsyn_record` after handling the request. One-off instructions (\"for now\", \"this
  time\") are not lessons. The user's preferences for every project take `scope: \"personal\"`.
- Size each request 0-3 (answer, change, feature, high stakes) and work at that size: `torsyn_playbook` gives the
  playbook for each step and each crew persona's brief; run personas as `torsyn-<name>` agents where you can.
<!-- torsyn:end -->
";

/// event -> (torsyn hook argument, Claude Code matcher, Codex matcher)
pub const HOOK_EVENTS: [(&str, &str, Option<&str>, Option<&str>); 5] = [
    ("SessionStart", "session-start", None, None),
    ("UserPromptSubmit", "user-prompt-submit", None, None),
    (
        "PreToolUse",
        "pre-tool-use",
        Some(CLAUDE_TOOL_MATCHER),
        Some("Bash|apply_patch|Edit|Write"),
    ),
    // Codex cannot rewrite tool output, so this one is Claude Code only (see CLAUDE_ONLY)
    (
        "PostToolUse",
        "post-tool-use",
        Some("Bash|PowerShell"),
        None,
    ),
    ("Stop", "stop", None, None),
];

/// The Claude Code tools the PreToolUse hook sees: commands (guard, lessons) and edits (lessons, freeze).
pub const CLAUDE_TOOL_MATCHER: &str = "Bash|PowerShell|Edit|Write|MultiEdit|NotebookEdit";

/// Hook events only Claude Code gets.
pub const CLAUDE_ONLY: [&str; 1] = ["PostToolUse"];

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Report {
    pub tool: String,
    pub found: bool,
    pub done: Vec<String>,
    pub todo: Vec<String>,
}

impl Report {
    fn new(tool: &str, found: bool) -> Report {
        Report {
            tool: tool.into(),
            found,
            ..Default::default()
        }
    }
}

// ---------------------------------------------------------------- small file helpers

/// {} for a missing or empty file, None if it exists but isn't plain JSON (never rewrite that).
pub fn read_json(path: &Path) -> Result<Option<Map<String, Value>>> {
    if !path.exists() {
        return Ok(Some(Map::new()));
    }
    let text = pytext::read_text_sig(path)?;
    let text = pytext::strip(&text);
    if text.is_empty() {
        return Ok(Some(Map::new()));
    }
    Ok(match serde_json::from_str::<Value>(text) {
        Ok(Value::Object(m)) => Some(m),
        _ => None,
    })
}

fn write_json(path: &Path, data: &Map<String, Value>) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut name = path
        .file_name()
        .map(|n| n.to_os_string())
        .unwrap_or_default();
    name.push(".torsyn-tmp");
    let tmp = path.with_file_name(name);
    let text = pyjson::dumps_opts(&Value::Object(data.clone()), Some(2), true, false) + "\n";
    pytext::write_text(&tmp, &text)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

fn read_text_or_empty(path: &Path) -> Result<String> {
    if path.exists() {
        Ok(pytext::read_text(path)?)
    } else {
        Ok(String::new())
    }
}

/// Put (or refresh) the marked block in a text file. Returns true if the file changed.
pub fn upsert_block(path: &Path, block: &str) -> Result<bool> {
    let old = read_text_or_empty(path)?;
    let rest = remove_block_text(&old, MD_START, MD_END);
    let rest = rest.trim_end_matches(pytext::is_space);
    let new = if rest.is_empty() {
        block.to_string()
    } else {
        format!("{rest}\n\n{block}")
    };
    if new == old {
        return Ok(false);
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    pytext::write_text(path, &new)?;
    Ok(true)
}

/// The text without the marked block(s).
pub fn remove_block_text(text: &str, start: &str, end: &str) -> String {
    let mut text = text.to_string();
    while let Some(a) = text.find(start) {
        let Some(rel) = text[a..].find(end) else {
            break;
        };
        let b = a + rel + end.len();
        let before = text[..a].trim_end_matches(pytext::is_space);
        let after = text[b..].trim_start_matches(pytext::is_space);
        let joined = if !before.is_empty() && !after.is_empty() {
            format!("{before}\n\n{after}")
        } else if !before.is_empty() {
            before.to_string()
        } else {
            after.to_string()
        };
        text = if pytext::strip(&joined).is_empty() {
            String::new()
        } else {
            format!("{}\n", joined.trim_end_matches(pytext::is_space))
        };
    }
    text
}

pub fn remove_block(path: &Path, start: &str, end: &str) -> Result<bool> {
    if !path.exists() {
        return Ok(false);
    }
    let old = pytext::read_text(path)?;
    let new = remove_block_text(&old, start, end);
    if new == old {
        return Ok(false);
    }
    if pytext::strip(&new).is_empty() {
        std::fs::remove_file(path)?;
    } else {
        pytext::write_text(path, &new)?;
    }
    Ok(true)
}

pub fn toml_str(s: &str) -> String {
    if !s.contains('\'') && !s.contains('\n') {
        format!("'{s}'")
    } else {
        pyjson::dumps(&Value::String(s.into()))
    }
}

/// `shutil.which`: the program's full path on PATH (with PATHEXT on Windows), or None.
pub fn which(name: &str) -> Option<String> {
    let path = std::env::var_os("PATH")?;
    let exts: Vec<String> = if cfg!(windows) {
        let pathext = std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into());
        let mut v: Vec<String> = vec![];
        let lower = name.to_lowercase();
        let has_ext = pathext
            .split(';')
            .any(|e| !e.is_empty() && lower.ends_with(&e.to_lowercase()));
        if has_ext {
            v.push(String::new());
        }
        v.extend(
            pathext
                .split(';')
                .filter(|e| !e.is_empty())
                .map(str::to_string),
        );
        v
    } else {
        vec![String::new()]
    };
    for dir in std::env::split_paths(&path) {
        if dir.as_os_str().is_empty() {
            continue;
        }
        for ext in &exts {
            let cand = dir.join(format!("{name}{ext}"));
            if cand.is_file() {
                return Some(pypath::display(&cand));
            }
        }
    }
    None
}

/// Run a command quietly (60 s timeout); its exit code, or 1 when it could not run.
pub fn run_quiet(argv: &[String]) -> i32 {
    let Some((prog, args)) = argv.split_first() else {
        return 1;
    };
    let child = Command::new(prog)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .env(crate::hooks::DISABLE_ENV, "1")
        .spawn();
    let Ok(mut child) = child else {
        return 1;
    };
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status.code().unwrap_or(1),
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return 1;
            }
        }
    }
}

// ---------------------------------------------------------------- setup

pub type WhichFn = Box<dyn Fn(&str) -> Option<String>>;
pub type RunFn = Box<dyn Fn(&[String]) -> i32>;

pub struct Setup {
    pub home: PathBuf,
    /// The torsyn executable hooks and the MCP server run (default: this one).
    pub exe: String,
    pub which: WhichFn,
    pub run_cmd: RunFn,
}

pub const TOOLS: [&str; 5] = ["claude", "codex", "opencode", "cursor", "gemini"];

fn env_dir(var: &str) -> Option<PathBuf> {
    std::env::var(var)
        .ok()
        .filter(|v| !v.is_empty())
        .map(|v| pypath::py_path(&v))
}

impl Setup {
    pub fn new(home: Option<PathBuf>) -> Setup {
        Setup::with(home, None, Box::new(which), Box::new(run_quiet))
    }

    pub fn with(home: Option<PathBuf>, exe: Option<String>, which: WhichFn, run: RunFn) -> Setup {
        Setup {
            home: home.unwrap_or_else(|| pypath::user_home().unwrap_or_default()),
            exe: exe.unwrap_or_else(install::current_exe),
            which,
            run_cmd: run,
        }
    }

    // ---------- shared pieces
    pub fn server_argv(&self) -> Vec<String> {
        vec![self.exe.clone(), "mcp".into()]
    }

    pub fn hook_command(&self, event_arg: &str) -> String {
        install::hook_command(&self.exe, event_arg)
    }

    fn hooks_into(&self, data: &mut Map<String, Value>, codex: bool) -> Result<()> {
        let hooks = obj_entry(data, "hooks")?;
        for (event, arg, claude_matcher, codex_matcher) in HOOK_EVENTS {
            let mut entries = strip_ours(hooks.get(event).unwrap_or(&Value::Null))?;
            if codex && CLAUDE_ONLY.contains(&event) {
                if entries.is_empty() {
                    hooks.shift_remove(event);
                } else {
                    hooks.insert(event.into(), Value::Array(entries));
                }
                continue;
            }
            let mut entry = Map::new();
            entry.insert(
                "hooks".into(),
                json!([{"type": "command", "command": self.hook_command(arg), "timeout": 10}]),
            );
            if let Some(m) = if codex { codex_matcher } else { claude_matcher } {
                entry.insert("matcher".into(), Value::String(m.into()));
            }
            entries.push(Value::Object(entry));
            hooks.insert(event.into(), Value::Array(entries));
        }
        Ok(())
    }

    /// Install (or remove) the crew personas as subagent files in `dir`: `torsyn-<name>.<ext>`. A file of
    /// that name that `torsyn setup` did not write is never touched.
    fn crew_agents(
        &self,
        dir: &Path,
        ext: &str,
        render: fn(&crew::Doc) -> String,
        remove: bool,
        rep: &mut Report,
    ) -> Result<()> {
        let ours =
            |p: &Path| p.extension().and_then(|e| e.to_str()) == Some(ext) && crew::is_managed(p);
        let mut stale: Vec<PathBuf> = Vec::new();
        if dir.is_dir() {
            for entry in std::fs::read_dir(dir)? {
                let p = entry?.path();
                if ours(&p) {
                    stale.push(p);
                }
            }
        }
        if remove {
            for p in &stale {
                std::fs::remove_file(p)?;
            }
            if !stale.is_empty() {
                rep.done.push(format!(
                    "removed {} crew agents from {}",
                    stale.len(),
                    pypath::display(dir)
                ));
            }
            return Ok(());
        }
        std::fs::create_dir_all(dir)?;
        let mut written = 0;
        let librarian_model = hooks::load_config(None)
            .get("librarian_model")
            .and_then(|v| v.as_str())
            .filter(|m| !m.trim().is_empty())
            .map(str::to_string);
        for mut d in crew::installable_personas() {
            if d.name == "librarian" && d.model.is_none() {
                d.model = librarian_model.clone();
            }
            let path = dir.join(format!("{}{}.{ext}", crew::AGENT_PREFIX, d.name));
            stale.retain(|p| p != &path);
            if path.exists() && !crew::is_managed(&path) {
                rep.todo.push(format!(
                    "{} is your own file, so the {} persona was not installed there.",
                    pypath::display(&path),
                    d.name
                ));
                continue;
            }
            pytext::write_text(&path, &render(&d))?;
            written += 1;
        }
        for p in &stale {
            std::fs::remove_file(p)?; // a persona that no longer exists
        }
        rep.done.push(format!(
            "{written} crew agents (torsyn-skeptic, torsyn-security, ...): {}",
            pypath::display(dir)
        ));
        Ok(())
    }

    fn args_value(&self) -> Value {
        Value::Array(
            self.server_argv()[1..]
                .iter()
                .cloned()
                .map(Value::String)
                .collect(),
        )
    }

    // ---------- Claude Code
    pub fn claude(&self, remove: bool) -> Result<Report> {
        let cdir = self.home.join(".claude");
        let exe = (self.which)("claude");
        let mut rep = Report::new("Claude Code", cdir.is_dir() || exe.is_some());
        if !rep.found {
            return Ok(rep);
        }
        let settings = cdir.join("settings.json");
        match read_json(&settings)? {
            None => rep.todo.push(format!(
                "{} isn't plain JSON, so it was left alone. Add Torsyn's hooks by hand (see `torsyn setup --manual`).",
                pypath::display(&settings)
            )),
            Some(mut data) => {
                if remove {
                    install::hooks_out(&mut data)?;
                    if let Some(Value::Object(perms)) = data.get_mut("permissions") {
                        if let Some(Value::Array(allow)) = perms.get_mut("allow") {
                            if let Some(i) = allow.iter().position(|v| v == TOOL_PERMISSION) {
                                allow.remove(i);
                            }
                        }
                    }
                    rep.done.push(format!("removed hooks and tool permission from {}", pypath::display(&settings)));
                } else {
                    self.hooks_into(&mut data, false)?;
                    let perms = obj_entry(&mut data, "permissions")?;
                    let allow = list_entry(perms, "allow")?;
                    if !allow.iter().any(|v| v == TOOL_PERMISSION) {
                        allow.push(Value::String(TOOL_PERMISSION.into()));
                    }
                    rep.done.push(format!(
                        "hooks for every project, and permission for Torsyn's tools: {}",
                        pypath::display(&settings)
                    ));
                }
                write_json(&settings, &data)?;
            }
        }
        // the MCP server, at user scope (all projects)
        if let Some(exe) = exe {
            let s = |x: &str| x.to_string();
            (self.run_cmd)(&[
                exe.clone(),
                s("mcp"),
                s("remove"),
                s("-s"),
                s("user"),
                s(SERVER),
            ]);
            if remove {
                rep.done.push(
                    "removed the torsyn MCP server (claude mcp remove -s user torsyn)".into(),
                );
            } else {
                let mut argv = vec![
                    exe.clone(),
                    s("mcp"),
                    s("add"),
                    s("-s"),
                    s("user"),
                    s(SERVER),
                    s("--"),
                ];
                argv.extend(self.server_argv());
                if (self.run_cmd)(&argv) == 0 {
                    rep.done.push(
                        "MCP server added for all projects (claude mcp add -s user torsyn)".into(),
                    );
                } else {
                    let shown: Vec<String> = self
                        .server_argv()
                        .iter()
                        .map(|a| {
                            if a.contains(' ') {
                                format!("\"{a}\"")
                            } else {
                                a.clone()
                            }
                        })
                        .collect();
                    rep.todo.push(format!(
                        "`claude mcp add` failed; run: claude mcp add -s user torsyn -- {}",
                        shown.join(" ")
                    ));
                }
            }
        } else {
            let cfg = self.home.join(".claude.json");
            match read_json(&cfg)? {
                None => rep.todo.push(format!(
                    "{} isn't plain JSON; add the MCP server by hand (see `torsyn setup --manual`).",
                    pypath::display(&cfg)
                )),
                Some(mut data) => {
                    let args = self.args_value();
                    let servers = obj_entry(&mut data, "mcpServers")?;
                    if remove {
                        servers.shift_remove(SERVER);
                    } else {
                        servers.insert(
                            SERVER.into(),
                            json!({"type": "stdio", "command": self.exe, "args": args, "env": {}}),
                        );
                    }
                    write_json(&cfg, &data)?;
                    rep.done.push(format!(
                        "{}{}",
                        if remove { "removed the MCP server from " } else { "MCP server added for all projects: " },
                        pypath::display(&cfg)
                    ));
                }
            }
        }
        self.crew_agents(
            &cdir.join("agents"),
            "md",
            crew::claude_agent,
            remove,
            &mut rep,
        )?;
        if !remove {
            rep.todo
                .push("Restart Claude Code (or start a new session) so it loads Torsyn.".into());
        }
        Ok(rep)
    }

    fn codex_dir(&self) -> PathBuf {
        env_dir("CODEX_HOME").unwrap_or_else(|| self.home.join(".codex"))
    }

    // ---------- Codex
    pub fn codex(&self, remove: bool) -> Result<Report> {
        let cdir = self.codex_dir();
        let mut rep = Report::new("Codex", cdir.is_dir() || (self.which)("codex").is_some());
        if !rep.found {
            return Ok(rep);
        }
        let hooks_file = cdir.join("hooks.json");
        match read_json(&hooks_file)? {
            None => rep.todo.push(format!(
                "{} isn't plain JSON, so it was left alone.",
                pypath::display(&hooks_file)
            )),
            Some(mut data) => {
                if remove {
                    install::hooks_out(&mut data)?;
                } else {
                    self.hooks_into(&mut data, true)?;
                }
                if !data.is_empty() || hooks_file.exists() {
                    write_json(&hooks_file, &data)?;
                }
                rep.done.push(format!(
                    "{}{}",
                    if remove {
                        "removed hooks from "
                    } else {
                        "hooks (lessons, crew hint, guard, blocking): "
                    },
                    pypath::display(&hooks_file)
                ));
            }
        }
        let config = cdir.join("config.toml");
        let mut text = read_text_or_empty(&config)?;
        if text.contains(TOML_START) {
            text = remove_block_text(&text, TOML_START, TOML_END);
        }
        if !remove {
            if text.contains("[mcp_servers.torsyn]") {
                rep.todo.push(format!(
                    "{} already has its own [mcp_servers.torsyn]; left as is.",
                    pypath::display(&config)
                ));
            } else {
                let block = format!(
                    "{TOML_START}\n[mcp_servers.torsyn]\ncommand = {}\nargs = [\"mcp\"]\n{TOML_END}\n",
                    toml_str(&self.exe)
                );
                text = if pytext::strip(&text).is_empty() {
                    block
                } else {
                    format!("{}\n\n{block}", text.trim_end_matches(pytext::is_space))
                };
                rep.done
                    .push(format!("MCP server: {}", pypath::display(&config)));
            }
        } else {
            rep.done.push(format!(
                "removed the MCP server from {}",
                pypath::display(&config)
            ));
        }
        if !pytext::strip(&text).is_empty() || config.exists() {
            if let Some(parent) = config.parent() {
                std::fs::create_dir_all(parent)?;
            }
            pytext::write_text(&config, &text)?;
        }
        self.crew_agents(
            &cdir.join("agents"),
            "toml",
            crew::codex_agent,
            remove,
            &mut rep,
        )?;
        let agents = cdir.join("AGENTS.md");
        if remove {
            remove_block(&agents, MD_START, MD_END)?;
        } else {
            upsert_block(&agents, INSTRUCTIONS_MD)?;
            rep.done
                .push(format!("note for the agent: {}", pypath::display(&agents)));
            rep.todo.push(
                "In Codex, run /hooks once and trust Torsyn's three hooks (Codex asks before running new hooks). \
                 Then start a new session."
                    .into(),
            );
        }
        Ok(rep)
    }

    // ---------- tools with MCP but no compatible hooks
    #[allow(clippy::too_many_arguments)]
    fn mcp_json_tool(
        &self,
        name: &str,
        cdir: &Path,
        config: &Path,
        entry: Value,
        key: &str,
        instructions: Option<&Path>,
        remove: bool,
        exe: Option<&str>,
    ) -> Result<Report> {
        let found = cdir.is_dir() || exe.is_some_and(|e| (self.which)(e).is_some());
        let mut rep = Report::new(name, found);
        if !rep.found {
            return Ok(rep);
        }
        match read_json(config)? {
            None => rep.todo.push(format!(
                "{} isn't plain JSON (comments?), so it was left alone. Add the MCP server by hand (see `torsyn \
                 setup --manual`).",
                pypath::display(config)
            )),
            Some(mut data) => {
                let servers = obj_entry(&mut data, key)?;
                if remove {
                    servers.shift_remove(SERVER);
                    if servers.is_empty() {
                        data.shift_remove(key);
                    }
                } else {
                    servers.insert(SERVER.into(), entry);
                }
                if !data.is_empty() || config.exists() {
                    write_json(config, &data)?;
                }
                rep.done.push(format!(
                    "{}{}",
                    if remove { "removed the MCP server from " } else { "MCP server: " },
                    pypath::display(config)
                ));
            }
        }
        if let Some(instr) = instructions {
            if remove {
                remove_block(instr, MD_START, MD_END)?;
            } else {
                upsert_block(instr, INSTRUCTIONS_MD)?;
                rep.done
                    .push(format!("note for the agent: {}", pypath::display(instr)));
            }
        }
        if !remove {
            rep.todo.push(format!(
                "Restart {name}. It gets memory and recording; automatic blocking needs hooks {name} doesn't offer yet."
            ));
        }
        Ok(rep)
    }

    pub fn opencode(&self, remove: bool) -> Result<Report> {
        let base = env_dir("XDG_CONFIG_HOME").unwrap_or_else(|| self.home.join(".config"));
        let cdir = base.join("opencode");
        let config = cdir.join("opencode.json");
        let jsonc = cdir.join("opencode.jsonc");
        if !config.exists() && jsonc.exists() {
            let mut rep = Report::new("OpenCode", true);
            rep.todo.push(format!(
                "{} has comments, so it was left alone. Add the MCP server by hand (see `torsyn setup --manual`).",
                pypath::display(&jsonc)
            ));
            if !remove {
                let agents = cdir.join("AGENTS.md");
                upsert_block(&agents, INSTRUCTIONS_MD)?;
                rep.done
                    .push(format!("note for the agent: {}", pypath::display(&agents)));
            }
            return Ok(rep);
        }
        if !config.exists() && !remove && cdir.is_dir() {
            let mut m = Map::new();
            m.insert(
                "$schema".into(),
                Value::String("https://opencode.ai/config.json".into()),
            );
            write_json(&config, &m)?;
        }
        let entry = json!({"type": "local", "command": self.server_argv(), "enabled": true});
        let agents = cdir.join("AGENTS.md");
        self.mcp_json_tool(
            "OpenCode",
            &cdir,
            &config,
            entry,
            "mcp",
            Some(&agents),
            remove,
            Some("opencode"),
        )
    }

    pub fn cursor(&self, remove: bool) -> Result<Report> {
        let cdir = self.home.join(".cursor");
        let entry = json!({"command": self.exe, "args": self.args_value()});
        let mut rep = self.mcp_json_tool(
            "Cursor",
            &cdir,
            &cdir.join("mcp.json"),
            entry,
            "mcpServers",
            None,
            remove,
            None,
        )?;
        if rep.found && !remove {
            rep.todo.push(
                "Cursor has no global instructions file: Torsyn's MCP server tells the agent how to use it. To be \
                 sure, add this to Cursor Settings > Rules: \"Use Torsyn: call torsyn_list at the start of each \
                 task and record lessons with torsyn_record.\""
                    .into(),
            );
        }
        Ok(rep)
    }

    pub fn gemini(&self, remove: bool) -> Result<Report> {
        let cdir = self.home.join(".gemini");
        let entry = json!({"command": self.exe, "args": self.args_value()});
        let instr = cdir.join("GEMINI.md");
        self.mcp_json_tool(
            "Gemini CLI",
            &cdir,
            &cdir.join("settings.json"),
            entry,
            "mcpServers",
            Some(&instr),
            remove,
            Some("gemini"),
        )
    }

    // ---------- all
    pub fn all(&self, remove: bool, only: Option<&[String]>) -> Vec<Report> {
        let mut reports = Vec::new();
        for name in TOOLS {
            if let Some(o) = only {
                if !o.is_empty() && !o.iter().any(|x| x == name) {
                    continue;
                }
            }
            let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match name {
                "claude" => self.claude(remove),
                "codex" => self.codex(remove),
                "opencode" => self.opencode(remove),
                "cursor" => self.cursor(remove),
                _ => self.gemini(remove),
            }));
            match res {
                Ok(Ok(rep)) => reports.push(rep),
                Ok(Err(e)) => {
                    let mut rep = Report::new(name, true);
                    rep.todo.push(format!("setup failed: {}", e.qualified()));
                    reports.push(rep);
                }
                Err(_) => {
                    let mut rep = Report::new(name, true);
                    rep.todo.push("setup failed: internal error".into());
                    reports.push(rep);
                }
            }
        }
        reports
    }

    pub fn manual(&self) -> String {
        let argv = self.server_argv();
        let mut lines: Vec<String> = vec![
            "Set up Torsyn by hand in any coding tool:".into(),
            String::new(),
            "1. Add an MCP server (stdio) named torsyn:".into(),
            format!("   command: {}", argv[0]),
            format!("   args:    {}", argv[1..].join(" ")),
            format!(
                "   JSON form: {}",
                pyjson::dumps(&json!({"torsyn": {"command": argv[0], "args": argv[1..]}}))
            ),
            String::new(),
            "2. If the tool runs hook commands (Claude Code's format: SessionStart, UserPromptSubmit, PreToolUse, PostToolUse),"
                .into(),
            "   point them at:".into(),
        ];
        for (event, arg, _, _) in HOOK_EVENTS {
            lines.push(format!("   {event}: {}", self.hook_command(arg)));
        }
        lines.push(String::new());
        lines.push(
            "3. Add this to the tool's global instructions file (for example AGENTS.md):".into(),
        );
        lines.push(String::new());
        lines.push(INSTRUCTIONS_MD.into());
        lines.join("\n")
    }
}

// ---------------------------------------------------------------- doctor

fn run_with_input(
    exe: &str,
    args: &[&str],
    input: &str,
    cwd: Option<&Path>,
) -> Result<(i32, String)> {
    let mut cmd = Command::new(exe);
    cmd.args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    if let Some(c) = cwd {
        cmd.current_dir(c);
    }
    let mut child = cmd.spawn()?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(input.as_bytes())?;
    }
    let out = child.wait_with_output()?;
    Ok((
        out.status.code().unwrap_or(1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
    ))
}

fn crew_agent_count(dir: &Path, ext: &str) -> usize {
    std::fs::read_dir(dir)
        .map(|rd| {
            rd.filter_map(|e| e.ok().map(|e| e.path()))
                .filter(|p| {
                    p.extension().and_then(|e| e.to_str()) == Some(ext) && crew::is_managed(p)
                })
                .count()
        })
        .unwrap_or(0)
}

/// Plain-words health check: is Torsyn installed, reachable, and switched on in each tool?
/// `exe` is the torsyn program to test (default: this one).
pub fn doctor(
    start: Option<&Path>,
    home: Option<PathBuf>,
    exe: Option<String>,
) -> Result<(bool, Vec<String>)> {
    let exe = exe.unwrap_or_else(install::current_exe);
    let mut lines = vec![format!("Torsyn {} at {exe}", crate::VERSION)];
    let mut ok = true;
    let mut check = |good: bool, text: String, lines: &mut Vec<String>| {
        ok = ok && good;
        lines.push(format!("{}{text}", if good { "[ok] " } else { "[!!] " }));
    };
    let cwd = match start {
        Some(s) => s.to_path_buf(),
        None => std::env::current_dir()
            .map(pypath::strip_verbatim)
            .unwrap_or_default(),
    };
    let msgs = [
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18"}}),
        json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}),
    ];
    let input = msgs
        .iter()
        .map(pyjson::dumps)
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    match run_with_input(&exe, &["mcp"], &input, Some(&cwd)) {
        Ok((_, stdout)) => {
            let mut tools: Vec<String> = Vec::new();
            let mut parse_ok = true;
            for line in stdout.lines() {
                match serde_json::from_str::<Value>(line) {
                    Ok(v) => {
                        if let Some(Value::Array(ts)) = v.get("result").and_then(|r| r.get("tools"))
                        {
                            tools.extend(
                                ts.iter().filter_map(|t| t.get("name")).map(pyjson::py_str),
                            );
                        }
                    }
                    Err(_) => parse_ok = false,
                }
            }
            if parse_ok {
                check(
                    tools.len() == crate::mcp::TOOLS.len(),
                    format!("the MCP server starts and offers {} tools", tools.len()),
                    &mut lines,
                );
            } else {
                check(
                    false,
                    "the MCP server did not start: its output is not JSON".into(),
                    &mut lines,
                );
            }
        }
        Err(e) => check(
            false,
            format!("the MCP server did not start: {}", e.msg),
            &mut lines,
        ),
    }
    let payload = pyjson::dumps(&json!({"cwd": pypath::display(&cwd)}));
    match run_with_input(&exe, &["hook", "session-start"], &payload, None) {
        Ok((code, stdout)) => check(
            code == 0 && stdout.contains("Torsyn is on"),
            "the hooks run".into(),
            &mut lines,
        ),
        Err(e) => check(
            false,
            format!("the hooks did not run: {}", e.msg),
            &mut lines,
        ),
    }

    let s = Setup::new(home);
    let h = s.home.clone();
    let claude_settings = read_json(&h.join(".claude").join("settings.json"))
        .ok()
        .flatten()
        .unwrap_or_default();
    if h.join(".claude").is_dir() || which("claude").is_some() {
        let on = claude_settings.get("hooks").is_some_and(value_has_ours);
        let agents = crew_agent_count(&h.join(".claude").join("agents"), "md");
        let stop = claude_settings
            .get("hooks")
            .and_then(|x| x.get("Stop"))
            .is_some_and(value_has_ours);
        check(
            on && stop,
            format!(
                "Claude Code: {}",
                if on && stop {
                    format!("on for every project, Stop hook on, {agents} crew agents")
                } else if on {
                    "Stop hook missing (run `torsyn setup`)".into()
                } else {
                    "not set up (run `torsyn setup`)".into()
                }
            ),
            &mut lines,
        );
    }
    let codex_dir = env_dir("CODEX_HOME").unwrap_or_else(|| h.join(".codex"));
    if codex_dir.is_dir() {
        let cfg_path = codex_dir.join("config.toml");
        let cfg = if cfg_path.exists() {
            pytext::read_text(&cfg_path).unwrap_or_default()
        } else {
            String::new()
        };
        let hooks = read_json(&codex_dir.join("hooks.json"))
            .ok()
            .flatten()
            .unwrap_or_default();
        let stop = hooks
            .get("hooks")
            .and_then(|x| x.get("Stop"))
            .is_some_and(value_has_ours);
        let on = cfg.contains("[mcp_servers.torsyn]") && value_has_ours(&Value::Object(hooks));
        let agents = crew_agent_count(&codex_dir.join("agents"), "toml");
        check(
            on && stop,
            format!(
                "Codex: {}",
                if on && stop {
                    format!(
                        "on, Stop hook on, {agents} crew agents (trust the hooks once with /hooks)"
                    )
                } else if on {
                    "Stop hook missing (run `torsyn setup`)".into()
                } else {
                    "not set up (run `torsyn setup`)".into()
                }
            ),
            &mut lines,
        );
    }
    let tools = [
        (
            "OpenCode",
            h.join(".config").join("opencode").join("opencode.json"),
            "mcp",
        ),
        ("Cursor", h.join(".cursor").join("mcp.json"), "mcpServers"),
        (
            "Gemini CLI",
            h.join(".gemini").join("settings.json"),
            "mcpServers",
        ),
    ];
    for (name, cfg_path, key) in tools {
        if cfg_path.parent().is_some_and(Path::is_dir) {
            let data = read_json(&cfg_path).ok().flatten().unwrap_or_default();
            let on = match data.get(key) {
                Some(Value::Object(m)) => m.contains_key(SERVER),
                Some(Value::Array(a)) => a.iter().any(|v| v == SERVER),
                Some(Value::String(st)) => st.contains(SERVER),
                _ => false,
            };
            check(
                on,
                format!(
                    "{name}: {}",
                    if on {
                        "on (memory and recording)"
                    } else {
                        "not set up (run `torsyn setup`)"
                    }
                ),
                &mut lines,
            );
        }
    }

    let proj = find_project(Some(&cwd));
    lines.push(format!(
        "Your personal lessons: {} (in {})",
        Library::personal()?.live().len(),
        pypath::display(&home_dir())
    ));
    match proj {
        Some(p) => lines.push(format!(
            "This project's lessons: {} (in {})",
            Library::load(&p)?.live().len(),
            pypath::display(&p)
        )),
        None => lines.push(
            "This folder has no project lessons yet; they start when you teach the agent here."
                .into(),
        ),
    }
    Ok((ok, lines))
}
