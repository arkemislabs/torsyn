//! The built-in half of the immune system: the destructive-command guard and the freeze boundary.
//!
//! Recorded lessons block what the user corrected once; this blocks what nobody should have to correct:
//! commands that destroy work (`rm -rf ~`, `git reset --hard` over uncommitted changes, `DROP TABLE`) and
//! edits outside the folder the user froze the session to. Both run inside the PreToolUse hook, before the
//! lessons' checks, with no model and no network (one optional `git status`).

use std::path::{Path, PathBuf};

use serde_json::{Map, Value};
use torsyn_guard::{Context, Finding, Shell, Verdict};

use crate::error::Result;
use crate::hooks::Call;
use crate::library::{ensure_project_dir, home_dir, now_iso};
use crate::pyjson::{self, get};
use crate::pypath;
use crate::pytext;

pub const FREEZE_FILE: &str = "freeze.json";

/// Codex's tool names. Codex has no "ask" decision, so the guard's asks become denies there.
pub fn is_codex_tool(raw_tool: &str) -> bool {
    matches!(
        raw_tool,
        "exec_command" | "shell" | "local_shell" | "shell_command" | "apply_patch"
    )
}

/// The shell a raw harness tool runs commands in, or None if it does not run commands.
pub fn shell_of(raw_tool: &str) -> Option<Shell> {
    match raw_tool {
        "Bash" | "exec_command" | "shell" | "local_shell" | "shell_command" => Some(Shell::Bash),
        "PowerShell" => Some(Shell::PowerShell),
        _ => None,
    }
}

fn temp_dirs() -> Vec<PathBuf> {
    ["TMPDIR", "TEMP", "TMP"]
        .iter()
        .filter_map(|k| std::env::var(k).ok().filter(|v| !v.is_empty()))
        .map(|v| pypath::py_path(&v))
        .collect()
}

/// Run the guard on one command.
pub fn check_command(command: &str, shell: Shell, cwd: &Path) -> Finding {
    let home = pypath::user_home();
    let temps = temp_dirs();
    let ctx = Context {
        cwd,
        shell,
        home: home.as_deref(),
        temp_dirs: &temps,
        check_git: true,
    };
    torsyn_guard::check_detailed(command, &ctx)
}

// ---------------------------------------------------------------- freeze

/// Where the freeze boundary is stored: the project's state folder, else the personal one.
pub fn freeze_path(root: Option<&Path>) -> PathBuf {
    crate::hooks::state_dir(root).join(FREEZE_FILE)
}

/// The folder edits are frozen to, if any.
pub fn frozen_to(root: Option<&Path>) -> Option<PathBuf> {
    let text = pytext::read_text(&freeze_path(root)).ok()?;
    let v: Value = serde_json::from_str(&text).ok()?;
    let dir = get(&v, "dir")?.as_str()?.trim().to_string();
    if dir.is_empty() {
        None
    } else {
        Some(pypath::py_path(&dir))
    }
}

/// Freeze edits to `dir` (absolute). Returns the file written.
pub fn freeze(root: Option<&Path>, dir: &Path) -> Result<PathBuf> {
    let state = match root {
        Some(r) => ensure_project_dir(r)?,
        None => {
            let h = home_dir();
            std::fs::create_dir_all(&h)?;
            h
        }
    };
    let path = state.join(FREEZE_FILE);
    let body = pyjson::obj([
        ("dir", Value::String(pypath::as_posix(dir))),
        ("since", Value::String(now_iso())),
    ]);
    pytext::write_text(
        &path,
        &(pyjson::dumps_opts(&body, Some(2), false, false) + "\n"),
    )?;
    Ok(path)
}

/// Lift the freeze. True if there was one.
pub fn unfreeze(root: Option<&Path>) -> Result<bool> {
    let path = freeze_path(root);
    if path.exists() {
        std::fs::remove_file(&path)?;
        Ok(true)
    } else {
        Ok(false)
    }
}

fn edit_path(tool: &str, ti: &Value) -> Option<String> {
    if !matches!(tool, "Write" | "Edit" | "MultiEdit" | "NotebookEdit") {
        return None;
    }
    ["file_path", "notebook_path", "path"]
        .iter()
        .find_map(|k| get(ti, k).and_then(Value::as_str))
        .filter(|s| !s.trim().is_empty())
        .map(str::to_string)
}

/// The first path a call would write outside the boundary, if any.
pub fn freeze_violation(
    calls: &[Call],
    shell: Option<Shell>,
    cwd: &Path,
    boundary: &Path,
) -> Option<String> {
    for (tool, ti) in calls {
        if let Some(p) = edit_path(tool, ti) {
            if torsyn_guard::outside_boundary(&p, cwd, boundary) {
                return Some(p);
            }
        } else if tool == "Bash" {
            let cmd = pyjson::str_or_empty(get(ti, "command"));
            for p in torsyn_guard::write_targets(&cmd, shell.unwrap_or(Shell::Bash)) {
                if torsyn_guard::outside_boundary(&p, cwd, boundary) {
                    return Some(p);
                }
            }
        }
    }
    None
}

// ---------------------------------------------------------------- hook output

/// A PreToolUse decision object.
pub fn decision(kind: &str, reason: &str) -> Value {
    pyjson::obj([(
        "hookSpecificOutput",
        pyjson::obj([
            ("hookEventName", Value::String("PreToolUse".into())),
            ("permissionDecision", Value::String(kind.into())),
            ("permissionDecisionReason", Value::String(reason.into())),
        ]),
    )])
}

/// What the guard decided for one tool call: deny now, or ask (unless a lesson denies first).
pub enum Gate {
    Deny { reason: String, rule: String },
    Ask { reason: String, rule: String },
}

/// The built-in checks for one PreToolUse call. `cfg` is the merged config (`guard`, `freeze` keys).
pub fn gate(
    raw_tool: &str,
    raw_input: &Value,
    calls: &[Call],
    cwd: &Path,
    root: Option<&Path>,
    cfg: &Map<String, Value>,
) -> Option<Gate> {
    let on = |k: &str| cfg.get(k).map(pyjson::truthy).unwrap_or(true);
    let shell = shell_of(raw_tool);
    let codex = is_codex_tool(raw_tool);

    if let Some(boundary) = frozen_to(root) {
        if let Some(p) = freeze_violation(calls, shell, cwd, &boundary) {
            return Some(Gate::Deny {
                reason: format!(
                    "Torsyn freeze: edits are limited to {} for now, and this writes {p}. Stay inside that folder; \
                     if the task truly needs this file, ask the user to lift the freeze (`torsyn unfreeze`).",
                    pypath::as_posix(&boundary)
                ),
                rule: "freeze".into(),
            });
        }
    }

    if !on("guard") {
        return None;
    }
    let shell = shell?;
    let cmd = match calls.first() {
        Some((t, ti)) if t == "Bash" => pyjson::str_or_empty(get(ti, "command")),
        _ => pyjson::str_or_empty(get(raw_input, "command")),
    };
    if cmd.trim().is_empty() {
        return None;
    }
    let f = check_command(&cmd, shell, cwd);
    match f.verdict {
        Verdict::Allow => None,
        Verdict::Deny { reason } => Some(Gate::Deny {
            reason: format!(
                "Torsyn guard blocked this command: {reason} Find a safer way (a narrower path, a dry run, a \
                 backup first); if the user really wants it, they can run it themselves."
            ),
            rule: f.rule.to_string(),
        }),
        Verdict::Ask { reason } if codex => Some(Gate::Deny {
            reason: format!(
                "Torsyn guard: {reason} This needs the user's OK first: tell them what it would do and let them \
                 run it, or find a safer way."
            ),
            rule: f.rule.to_string(),
        }),
        Verdict::Ask { reason } => Some(Gate::Ask {
            reason: format!("Torsyn guard: {reason}"),
            rule: f.rule.to_string(),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> Map<String, Value> {
        crate::hooks::default_config()
    }

    fn bash(cmd: &str) -> (Value, Vec<Call>) {
        let ti = pyjson::obj([("command", Value::String(cmd.into()))]);
        (ti.clone(), vec![("Bash".into(), ti)])
    }

    #[test]
    fn denies_catastrophic_and_allows_ordinary() {
        let cwd = std::env::temp_dir();
        let (ti, calls) = bash("rm -rf ~");
        assert!(matches!(
            gate("Bash", &ti, &calls, &cwd, None, &cfg()),
            Some(Gate::Deny { .. })
        ));
        let (ti, calls) = bash("ls -la && cargo test");
        assert!(gate("Bash", &ti, &calls, &cwd, None, &cfg()).is_none());
    }

    #[test]
    fn guard_off_in_config() {
        let cwd = std::env::temp_dir();
        let mut c = cfg();
        c.insert("guard".into(), Value::Bool(false));
        let (ti, calls) = bash("rm -rf ~");
        assert!(gate("Bash", &ti, &calls, &cwd, None, &c).is_none());
    }

    #[test]
    fn edits_are_not_commands() {
        let cwd = std::env::temp_dir();
        let ti = pyjson::obj([
            ("file_path", Value::String("notes.md".into())),
            ("content", Value::String("rm -rf ~".into())),
        ]);
        let calls = vec![("Write".to_string(), ti.clone())];
        assert!(gate("Write", &ti, &calls, &cwd, None, &cfg()).is_none());
    }

    #[test]
    fn freeze_catches_edits_and_redirects_outside() {
        let base = std::env::temp_dir().join("torsyn-freeze-unit");
        let inside = base.join("src");
        let calls = vec![(
            "Edit".to_string(),
            pyjson::obj([(
                "file_path",
                Value::String(pypath::as_posix(&base.join("README.md"))),
            )]),
        )];
        assert!(freeze_violation(&calls, None, &inside, &inside).is_some());
        let ok = vec![(
            "Edit".to_string(),
            pyjson::obj([("file_path", Value::String("lib.rs".into()))]),
        )];
        assert!(freeze_violation(&ok, None, &inside, &inside).is_none());
        let (_, sh) = bash("echo hi > ../README.md");
        assert!(freeze_violation(&sh, Some(Shell::Bash), &inside, &inside).is_some());
    }
}
