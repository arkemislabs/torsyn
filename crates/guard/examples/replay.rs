//! Local-only replay: runs the guard over the shell commands in your own agent transcripts
//! and prints aggregate counts. Nothing is written unless you pass `--flagged-out FILE`.
//!
//!   cargo run -p torsyn-guard --example replay -- [--dirty] [--flagged-out FILE] [DIR...]
//!
//! Default DIRs: ~/.claude/projects (Claude Code Bash/PowerShell tool calls) and
//! ~/.codex/sessions (Codex shell calls; `.jsonl.zst` files are read through `zstd -dc`, or
//! Node's built-in zstd, when one is installed).
//!
//! `--dirty` simulates a work tree with uncommitted changes, untracked files and a stash for
//! every git command (an upper bound for the git rules); otherwise the tree reads as clean.
//! Commands are never executed and never printed to stdout.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

use torsyn_guard::{check_with_git, Context, FixedGit, GitView, RepoState, Shell, Verdict};

// ------------------------------------------------------------------ tiny JSON reader

#[derive(Debug)]
enum J {
    Null,
    Bool,
    Num,
    Str(String),
    Arr(Vec<J>),
    Obj(Vec<(String, J)>),
}

impl J {
    fn get(&self, k: &str) -> Option<&J> {
        match self {
            J::Obj(v) => v.iter().find(|(a, _)| a == k).map(|(_, b)| b),
            _ => None,
        }
    }
    fn str(&self) -> Option<&str> {
        match self {
            J::Str(s) => Some(s),
            _ => None,
        }
    }
}

struct P<'a> {
    b: &'a [u8],
    i: usize,
}

impl P<'_> {
    fn ws(&mut self) {
        while self.i < self.b.len() && (self.b[self.i] as char).is_ascii_whitespace() {
            self.i += 1;
        }
    }
    fn val(&mut self, depth: usize) -> Option<J> {
        if depth > 200 {
            return None;
        }
        self.ws();
        match *self.b.get(self.i)? {
            b'{' => {
                self.i += 1;
                let mut v = Vec::new();
                loop {
                    self.ws();
                    if self.b.get(self.i) == Some(&b'}') {
                        self.i += 1;
                        return Some(J::Obj(v));
                    }
                    let k = match self.val(depth + 1)? {
                        J::Str(s) => s,
                        _ => return None,
                    };
                    self.ws();
                    if self.b.get(self.i) != Some(&b':') {
                        return None;
                    }
                    self.i += 1;
                    let x = self.val(depth + 1)?;
                    v.push((k, x));
                    self.ws();
                    match self.b.get(self.i) {
                        Some(b',') => self.i += 1,
                        Some(b'}') => {
                            self.i += 1;
                            return Some(J::Obj(v));
                        }
                        _ => return None,
                    }
                }
            }
            b'[' => {
                self.i += 1;
                let mut v = Vec::new();
                loop {
                    self.ws();
                    if self.b.get(self.i) == Some(&b']') {
                        self.i += 1;
                        return Some(J::Arr(v));
                    }
                    v.push(self.val(depth + 1)?);
                    self.ws();
                    match self.b.get(self.i) {
                        Some(b',') => self.i += 1,
                        Some(b']') => {
                            self.i += 1;
                            return Some(J::Arr(v));
                        }
                        _ => return None,
                    }
                }
            }
            b'"' => {
                self.i += 1;
                let mut out: Vec<u16> = Vec::new();
                let mut bytes: Vec<u8> = Vec::new();
                let flush = |bytes: &mut Vec<u8>, out: &mut Vec<u16>| {
                    out.extend(String::from_utf8_lossy(bytes).encode_utf16());
                    bytes.clear();
                };
                while self.i < self.b.len() {
                    let c = self.b[self.i];
                    if c == b'"' {
                        self.i += 1;
                        flush(&mut bytes, &mut out);
                        return Some(J::Str(String::from_utf16_lossy(&out)));
                    }
                    if c == b'\\' {
                        flush(&mut bytes, &mut out);
                        let e = *self.b.get(self.i + 1)?;
                        self.i += 2;
                        match e {
                            b'n' => out.push(10),
                            b't' => out.push(9),
                            b'r' => out.push(13),
                            b'b' => out.push(8),
                            b'f' => out.push(12),
                            b'u' => {
                                let h =
                                    std::str::from_utf8(self.b.get(self.i..self.i + 4)?).ok()?;
                                out.push(u16::from_str_radix(h, 16).ok()?);
                                self.i += 4;
                            }
                            other => out.push(other as u16),
                        }
                        continue;
                    }
                    bytes.push(c);
                    self.i += 1;
                }
                None
            }
            b't' => {
                self.i += 4;
                Some(J::Bool)
            }
            b'f' => {
                self.i += 5;
                Some(J::Bool)
            }
            b'n' => {
                self.i += 4;
                Some(J::Null)
            }
            _ => {
                while self.i < self.b.len() && !matches!(self.b[self.i], b',' | b'}' | b']') {
                    self.i += 1;
                }
                Some(J::Num)
            }
        }
    }
}

fn parse_json(s: &str) -> Option<J> {
    P {
        b: s.as_bytes(),
        i: 0,
    }
    .val(0)
}

// ------------------------------------------------------------------ transcript walking

struct Call {
    command: String,
    shell: Shell,
    cwd: Option<String>,
}

fn find_tool_uses(j: &J, cwd: &Option<String>, out: &mut Vec<Call>) {
    match j {
        J::Obj(v) => {
            if j.get("type").and_then(J::str) == Some("tool_use") {
                let name = j.get("name").and_then(J::str).unwrap_or("");
                let shell = match name {
                    "Bash" => Some(Shell::Bash),
                    "PowerShell" => Some(Shell::PowerShell),
                    _ => None,
                };
                if let (Some(shell), Some(cmd)) = (
                    shell,
                    j.get("input")
                        .and_then(|i| i.get("command"))
                        .and_then(J::str),
                ) {
                    out.push(Call {
                        command: cmd.to_string(),
                        shell,
                        cwd: cwd.clone(),
                    });
                    return;
                }
            }
            for (_, x) in v {
                find_tool_uses(x, cwd, out);
            }
        }
        J::Arr(v) => {
            for x in v {
                find_tool_uses(x, cwd, out);
            }
        }
        _ => {}
    }
}

fn argv_to_call(argv: &[String], cwd: Option<String>) -> Option<Call> {
    let first = argv
        .first()?
        .rsplit(['/', '\\'])
        .next()?
        .to_ascii_lowercase();
    let first = first.trim_end_matches(".exe");
    if matches!(first, "bash" | "sh" | "zsh") {
        if let Some(p) = argv
            .iter()
            .position(|a| a.starts_with('-') && a.contains('c'))
        {
            return Some(Call {
                command: argv.get(p + 1)?.clone(),
                shell: Shell::Bash,
                cwd,
            });
        }
    }
    if matches!(first, "powershell" | "pwsh") {
        if let Some(p) = argv
            .iter()
            .position(|a| a.eq_ignore_ascii_case("-command") || a.eq_ignore_ascii_case("-c"))
        {
            return Some(Call {
                command: argv[p + 1..].join(" "),
                shell: Shell::PowerShell,
                cwd,
            });
        }
    }
    Some(Call {
        command: argv.join(" "),
        shell: Shell::Bash,
        cwd,
    })
}

fn find_codex_calls(j: &J, out: &mut Vec<Call>) {
    let payload = j.get("payload").unwrap_or(j);
    let ty = payload.get("type").and_then(J::str).unwrap_or("");
    let name = payload.get("name").and_then(J::str).unwrap_or("");
    if ty == "local_shell_call" {
        if let Some(J::Arr(a)) = payload.get("action").and_then(|a| a.get("command")) {
            let argv: Vec<String> = a
                .iter()
                .filter_map(|x| x.str().map(|s| s.to_string()))
                .collect();
            let cwd = payload
                .get("action")
                .and_then(|a| a.get("working_directory"))
                .and_then(J::str)
                .map(|s| s.to_string());
            if let Some(c) = argv_to_call(&argv, cwd) {
                out.push(c);
            }
        }
        return;
    }
    if ty != "function_call" || !(name.contains("shell") || name.contains("exec")) {
        return;
    }
    let args = match payload
        .get("arguments")
        .and_then(J::str)
        .and_then(parse_json)
    {
        Some(a) => a,
        None => return,
    };
    let cwd = args
        .get("workdir")
        .or_else(|| args.get("cwd"))
        .and_then(J::str)
        .map(|s| s.to_string());
    match args.get("command").or_else(|| args.get("cmd")) {
        Some(J::Arr(a)) => {
            let argv: Vec<String> = a
                .iter()
                .filter_map(|x| x.str().map(|s| s.to_string()))
                .collect();
            if let Some(c) = argv_to_call(&argv, cwd) {
                out.push(c);
            }
        }
        Some(J::Str(s)) => {
            let shell = if args
                .get("shell")
                .and_then(J::str)
                .map(|s| s.contains("powershell"))
                .unwrap_or(false)
            {
                Shell::PowerShell
            } else {
                Shell::Bash
            };
            out.push(Call {
                command: s.clone(),
                shell,
                cwd,
            })
        }
        _ => {}
    }
}

fn read_text(path: &Path) -> Option<String> {
    let name = path.to_string_lossy();
    if name.ends_with(".zst") {
        for (prog, args) in [
            ("zstd", vec!["-dc".to_string(), name.to_string()]),
            (
                "node",
                vec![
                    "-e".into(),
                    "process.stdout.write(require('zlib').zstdDecompressSync(require('fs').readFileSync(process.argv[1])))".into(),
                    name.to_string(),
                ],
            ),
        ] {
            if let Ok(out) = std::process::Command::new(prog).args(&args).output() {
                if out.status.success() {
                    return Some(String::from_utf8_lossy(&out.stdout).into_owned());
                }
            }
        }
        return None;
    }
    std::fs::read_to_string(path).ok()
}

fn walk_files(dir: &Path, out: &mut Vec<PathBuf>, depth: usize) {
    if depth > 12 {
        return;
    }
    let rd = match std::fs::read_dir(dir) {
        Ok(r) => r,
        Err(_) => return,
    };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            walk_files(&p, out, depth + 1);
        } else {
            let n = p.to_string_lossy();
            if n.ends_with(".jsonl") || n.ends_with(".jsonl.zst") {
                out.push(p);
            }
        }
    }
}

fn main() {
    let mut dirs: Vec<PathBuf> = Vec::new();
    let mut dirty = false;
    let mut flagged_out: Option<PathBuf> = None;
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--dirty" => dirty = true,
            "--flagged-out" => flagged_out = args.next().map(PathBuf::from),
            _ => dirs.push(PathBuf::from(a)),
        }
    }
    let home = std::env::var("USERPROFILE")
        .or_else(|_| std::env::var("HOME"))
        .map(PathBuf::from)
        .ok();
    if dirs.is_empty() {
        if let Some(h) = &home {
            dirs.push(h.join(".claude").join("projects"));
            dirs.push(h.join(".codex").join("sessions"));
        }
    }
    let mut temps: Vec<PathBuf> = Vec::new();
    for v in ["TMPDIR", "TEMP", "TMP"] {
        if let Ok(t) = std::env::var(v) {
            temps.push(PathBuf::from(t));
        }
    }
    let git = if dirty {
        FixedGit(GitView::Repo(RepoState {
            changed: None,
            dirty: true,
            untracked: true,
            branch: Some("feature".into()),
            default_branch: Some("main".into()),
            has_stash: true,
            root: None,
        }))
    } else {
        FixedGit(GitView::Skipped)
    };

    let mut files = Vec::new();
    for d in &dirs {
        walk_files(d, &mut files, 0);
    }
    let (mut skipped_files, mut calls) = (0usize, Vec::new());
    for f in &files {
        let text = match read_text(f) {
            Some(t) => t,
            None => {
                skipped_files += 1;
                continue;
            }
        };
        let codex = f.to_string_lossy().contains(".codex");
        let mut last_cwd: Option<String> = None;
        for line in text.lines() {
            let j = match parse_json(line) {
                Some(j) => j,
                None => continue,
            };
            if codex {
                find_codex_calls(&j, &mut calls);
            } else {
                if let Some(c) = j.get("cwd").and_then(J::str) {
                    last_cwd = Some(c.to_string());
                }
                find_tool_uses(&j, &last_cwd, &mut calls);
            }
        }
    }

    let (mut allow, mut ask, mut deny) = (0usize, 0usize, 0usize);
    let mut per_rule: BTreeMap<&'static str, (usize, usize)> = BTreeMap::new();
    let mut unique = HashSet::new();
    let (mut uniq_allow, mut uniq_flag) = (0usize, 0usize);
    let mut flagged_lines = Vec::new();
    let mut total_ns: u128 = 0;
    let mut max_ns: u128 = 0;
    let fallback = home.clone().unwrap_or_else(|| PathBuf::from("."));
    let mut no_cwd = 0usize;
    for c in &calls {
        let cwd = c
            .cwd
            .as_ref()
            .map(PathBuf::from)
            .unwrap_or_else(|| fallback.clone());
        if c.cwd.is_none() {
            no_cwd += 1;
        }
        let ctx = Context {
            cwd: &cwd,
            shell: c.shell,
            home: home.as_deref(),
            temp_dirs: &temps,
            check_git: false,
        };
        let t0 = std::time::Instant::now();
        let f = check_with_git(&c.command, &ctx, &git);
        let ns = t0.elapsed().as_nanos();
        total_ns += ns;
        max_ns = max_ns.max(ns);
        let first = unique.insert((c.command.clone(), c.shell == Shell::Bash));
        match &f.verdict {
            Verdict::Allow => {
                allow += 1;
                if first {
                    uniq_allow += 1;
                }
            }
            v => {
                if matches!(v, Verdict::Ask { .. }) {
                    ask += 1;
                } else {
                    deny += 1;
                }
                let e = per_rule.entry(f.rule).or_default();
                e.0 += 1;
                if first {
                    e.1 += 1;
                    uniq_flag += 1;
                    flagged_lines.push(format!(
                        "{}\t{}\t{:?}\t{}\t{}",
                        if matches!(v, Verdict::Ask { .. }) {
                            "ask"
                        } else {
                            "deny"
                        },
                        f.rule,
                        c.shell,
                        c.cwd.clone().unwrap_or_default(),
                        c.command.replace('\n', "\u{23CE}")
                    ));
                }
            }
        }
    }
    println!(
        "transcript files: {} ({} unreadable/skipped)",
        files.len(),
        skipped_files
    );
    println!(
        "shell calls: {}  unique commands: {}  (no cwd recorded, home used: {})",
        calls.len(),
        unique.len(),
        no_cwd
    );
    println!("calls:  allow {}  ask {}  deny {}", allow, ask, deny);
    println!("unique: allow {}  flagged {}", uniq_allow, uniq_flag);
    if !calls.is_empty() {
        println!(
            "check time: mean {:.1} us, max {:.1} us",
            total_ns as f64 / calls.len() as f64 / 1000.0,
            max_ns as f64 / 1000.0
        );
    }
    println!("flagged by rule (calls / unique):");
    for (rule, (n, u)) in &per_rule {
        println!("  {:<28} {:>6} / {}", rule, n, u);
    }
    if let Some(p) = flagged_out {
        let _ = std::fs::write(&p, flagged_lines.join("\n"));
        println!("flagged unique commands written to {}", p.display());
    }
}
