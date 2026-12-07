//! Shared test helpers (the Python suite's conftest.py). Included by each test file with `#[path]`.
//!
//! Every test runs inside `env()`: a fresh temp folder for the project (`tmp`), for the personal lessons
//! (TORSYN_HOME) and for the user's home (HOME, USERPROFILE), so nothing reads or writes the real
//! ~/.torsyn, ~/.claude, ~/.codex or ~/.config. Environment variables and the working directory are
//! process-wide, so the tests of one binary run one at a time behind a lock.
#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard};

use serde_json::{json, Value};
use torsyn::library::Rule;

static LOCK: Mutex<()> = Mutex::new(());
static COUNTER: AtomicUsize = AtomicUsize::new(0);

fn has_marker_above(dir: &Path) -> bool {
    dir.ancestors()
        .any(|a| a.join(".torsyn").is_dir() || a.join(".git").exists())
}

/// Where test folders go. Project lookup walks up from a folder, so a `.torsyn/` (or `.git`) in any
/// ancestor of the temp folder (for example the real ~/.torsyn, since the tests move HOME away) would be
/// taken for the test's project. Then the tests use `<drive root>/torsyn-tests` instead.
/// TORSYN_TEST_TMP overrides both.
fn base_dir() -> &'static PathBuf {
    static BASE: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    BASE.get_or_init(|| {
        if let Some(t) = std::env::var_os("TORSYN_TEST_TMP") {
            return PathBuf::from(t);
        }
        let tmp = std::env::temp_dir();
        if !has_marker_above(&tmp) {
            return tmp;
        }
        let root = tmp.ancestors().last().unwrap_or(&tmp).join("torsyn-tests");
        std::fs::create_dir_all(&root).expect(
            "an ancestor of the temp folder holds .torsyn/ or .git; set TORSYN_TEST_TMP to a folder outside it",
        );
        assert!(!has_marker_above(&root), "set TORSYN_TEST_TMP to a folder with no .torsyn/ or .git above it");
        root
    })
}

pub fn fresh_dir(tag: &str) -> PathBuf {
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    let p = base_dir().join(format!("torsyn-test-{}-{n}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&p);
    std::fs::create_dir_all(&p).expect("create temp dir");
    torsyn::pypath::strip_verbatim(std::fs::canonicalize(&p).expect("canonicalize temp dir"))
}

pub struct Env {
    _guard: MutexGuard<'static, ()>,
    /// pytest's tmp_path
    pub tmp: PathBuf,
    /// TORSYN_HOME (personal lessons and state)
    pub home: PathBuf,
    /// HOME / USERPROFILE
    pub user: PathBuf,
}

pub fn env() -> Env {
    let guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let tmp = fresh_dir("tmp");
    let home = fresh_dir("torsyn_home");
    let user = fresh_dir("user_home");
    std::env::set_var("TORSYN_HOME", &home);
    std::env::set_var("HOME", &user);
    std::env::set_var("USERPROFILE", &user);
    for var in [
        "CLAUDE_PROJECT_DIR",
        "CODEX_HOME",
        "XDG_CONFIG_HOME",
        "TORSYN_DISABLE",
    ] {
        std::env::remove_var(var);
    }
    Env {
        _guard: guard,
        tmp,
        home,
        user,
    }
}

impl Env {
    /// tmp_path with a .torsyn/ folder (the `project` fixture).
    pub fn project(&self) -> PathBuf {
        std::fs::create_dir_all(self.tmp.join(".torsyn")).expect("mkdir .torsyn");
        self.tmp.clone()
    }

    /// The `rule_file` fixture: FORCE_PUSH_RULE as tmp_path/rule.json.
    pub fn rule_file(&self) -> PathBuf {
        let p = self.tmp.join("rule.json");
        std::fs::write(&p, force_push_rule().to_string()).expect("write rule file");
        p
    }

    pub fn chdir(&self, dir: &Path) {
        std::env::set_current_dir(dir).expect("chdir");
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        let _ = std::env::set_current_dir(std::env::temp_dir());
        for d in [&self.tmp, &self.home, &self.user] {
            let _ = std::fs::remove_dir_all(d);
        }
    }
}

pub fn force_push_rule() -> Value {
    json!({
        "requirement": "Never force-push; use --force-with-lease.",
        "importance": 1.0,
        "check": {
            "tools": ["Bash"],
            "match": [{"field": "command", "regex": r"git\s+push\b.*(\s--force\b|\s-f\b)"}],
            "unless": [{"field": "command", "regex": r"--force-with-lease"}],
            "message": "Use --force-with-lease.",
        },
        "cases": [
            {"tool": "Bash", "input": {"command": "git push --force origin main"}, "expect": "violate"},
            {"tool": "Bash", "input": {"command": "git push -f"}, "expect": "violate"},
            {"tool": "Bash", "input": {"command": "git push origin main"}, "expect": "comply"},
            {"tool": "Bash", "input": {"command": "git push --force-with-lease"}, "expect": "comply"},
            {"tool": "Write", "input": {"file_path": "a.txt", "content": "git push --force"}, "expect": "na"},
        ],
    })
}

pub fn rule(id: &str, requirement: &str) -> Rule {
    Rule::new(id, requirement)
}

pub fn s(p: &Path) -> String {
    torsyn::pypath::display(p)
}

/// `torsyn <args>` in-process: (exit code, stdout, stderr).
pub fn cli(args: &[&str]) -> (i32, String, String) {
    let argv: Vec<String> = args.iter().map(|a| a.to_string()).collect();
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = torsyn::cli::main_with(&argv, &mut out, &mut err);
    (
        code,
        String::from_utf8_lossy(&out).into_owned(),
        String::from_utf8_lossy(&err).into_owned(),
    )
}

/// Run the real binary with stdin; (exit code, stdout, stderr).
pub fn run_bin(args: &[&str], stdin: &str, cwd: Option<&Path>) -> (i32, String, String) {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_torsyn"));
    cmd.args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(c) = cwd {
        cmd.current_dir(c);
    }
    let mut child = cmd.spawn().expect("spawn torsyn");
    {
        use std::io::Write;
        let mut si = child.stdin.take().expect("stdin");
        si.write_all(stdin.as_bytes()).expect("write stdin");
    }
    let out = child.wait_with_output().expect("wait torsyn");
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

/// `torsyn hook <event>` as a subprocess: the parsed output (None when it printed nothing).
pub fn run_hook(event: &str, payload: &Value) -> Option<Value> {
    let (code, out, _) = run_bin(&["hook", event], &payload.to_string(), None);
    assert_eq!(code, 0, "hooks always exit 0");
    if out.trim().is_empty() {
        None
    } else {
        Some(serde_json::from_str(&out).expect("hook output is JSON"))
    }
}

pub fn read_json(path: &Path) -> Value {
    serde_json::from_str(&std::fs::read_to_string(path).expect("read json")).expect("parse json")
}

pub fn write(path: &Path, text: &str) {
    if let Some(p) = path.parent() {
        std::fs::create_dir_all(p).expect("mkdir");
    }
    std::fs::write(path, text).expect("write");
}

pub fn read(path: &Path) -> String {
    std::fs::read_to_string(path)
        .expect("read")
        .replace("\r\n", "\n")
}

pub fn ids(hits: &[torsyn::memory::Hit]) -> Vec<String> {
    hits.iter().map(|h| h.rule.id.clone()).collect()
}
